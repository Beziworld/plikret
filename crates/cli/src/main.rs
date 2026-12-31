//! Command line interface of Plikret.

mod admin;
mod args;
mod console;
mod explore;
mod files;
mod mcp;
mod plans;
mod session;
mod sync;
mod tasks;

use std::process::ExitCode;
use std::sync::Arc;

use clap::FromArgMatches;
use clap::error::{ContextKind, ErrorKind};
use plikret_core::i18n::{self, LANGUAGE, Language};
use plikret_core::location::DataDir;
use plikret_core::store::Store;
use plikret_core::{Error, Result, msg, t};
use serde_json::json;

use crate::args::{Backup, Cli, Command, Config, Consent, Jobs, Projects, Sites, SyncAction, Tasks, Trust, Vault};
use crate::console::Console;
use crate::files::Direction;
use crate::session::Session;

/// Stack for commands. The main thread on Windows has only 1 MiB, which is
/// too little for nested network operations.
const STACK: usize = 8 * 1024 * 1024;

fn main() -> ExitCode {
    let command = std::thread::Builder::new().stack_size(STACK).spawn(start);
    command.ok().and_then(|thread| thread.join().ok()).unwrap_or(ExitCode::FAILURE)
}

fn start() -> ExitCode {
    let arguments: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    let opened = DataDir::resolve().and_then(|data| Ok((Arc::new(Store::open(&data.database())?), data)));
    let saved = opened.as_ref().ok().and_then(|(store, _)| store.setting::<Language>(LANGUAGE).ok().flatten());
    i18n::set(chosen_language(&arguments).or(saved).unwrap_or_default());

    let cli = match args::command().try_get_matches().and_then(|m| Cli::from_arg_matches(&m)) {
        Ok(cli) => cli,
        Err(e) => return explain(&e, arguments.iter().any(|a| a == "--json")),
    };
    // The standard streams of the MCP server carry the protocol.
    let console = Console::new(cli.json, cli.non_interactive || matches!(cli.command, Command::Mcp));
    let result = opened.and_then(|(store, data)| {
        let session = Arc::new(Session::new(data, store, console)?);
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
        let result = runtime.block_on(async {
            let cancel = session.cancel.clone();
            tokio::spawn(async move {
                // The first signal finishes safely, the second one immediately.
                interruption().await;
                cancel.cancel();
                interruption().await;
                std::process::exit(8);
            });
            run(&session, cli.command).await
        });
        // A question waiting for an answer must not delay the end.
        runtime.shutdown_background();
        result
    });
    let code = result.unwrap_or_else(|e| fail(&console, &e));
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Waits for Ctrl+C, or for Ctrl+Break used by supervising programs.
async fn interruption() {
    #[cfg(windows)]
    if let Ok(mut supervised) = tokio::signal::windows::ctrl_break() {
        tokio::select! {
            result = tokio::signal::ctrl_c() => if result.is_ok() { return },
            _ = supervised.recv() => return,
        }
    }
    if tokio::signal::ctrl_c().await.is_err() {
        std::future::pending::<()>().await;
    }
}

fn fail(console: &Console, e: &Error) -> i32 {
    console.progress("");
    if console.json {
        console.result(&json!({"error": e.to_string(), "code": e.exit_code()}), String::new);
    } else {
        console.note(e);
    }
    e.exit_code()
}

/// Language given in the arguments, needed before they are interpreted.
fn chosen_language(arguments: &[String]) -> Option<Language> {
    let i = arguments.iter().position(|a| a == "--lang" || a.starts_with("--lang="))?;
    let code = arguments[i].strip_prefix("--lang=").or(arguments.get(i + 1).map(String::as_str))?;
    Language::by_code(code)
}

fn explain(e: &clap::Error, json: bool) -> ExitCode {
    if matches!(
        e.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    ) {
        let _ = e.print();
        return ExitCode::from(if e.use_stderr() { 2 } else { 0 });
    }
    let detail = [ContextKind::InvalidArg, ContextKind::InvalidSubcommand, ContextKind::InvalidValue]
        .iter()
        .filter_map(|k| e.get(*k))
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let error = Error::invalid(match e.kind() {
        ErrorKind::MissingRequiredArgument | ErrorKind::MissingSubcommand => {
            msg!("cli.missing_argument", name = detail)
        }
        ErrorKind::UnknownArgument | ErrorKind::InvalidSubcommand => msg!("cli.unknown_argument", name = detail),
        ErrorKind::ArgumentConflict => msg!("cli.argument_conflict", name = detail),
        _ => msg!("cli.bad_argument", name = detail),
    });
    let console = Console { json, interactive: false };
    let code = fail(&console, &error);
    console.note(t!("cli.see_help"));
    ExitCode::from(u8::try_from(code).unwrap_or(2))
}

async fn run(session: &Arc<Session>, command: Command) -> Result<i32> {
    match command {
        Command::Sites { action } => {
            admin::sites(session, action.unwrap_or(Sites::List { query: String::new() })).await
        }
        Command::Projects { action } => admin::projects(session, action.unwrap_or(Projects::List)),
        Command::Ls { place } => files::list(session, &place).await,
        Command::Find { place, conditions } => explore::find(session, &place, conditions).await,
        Command::Size { sources } => explore::sizes(session, &sources).await,
        Command::Chmod { sources, files, dirs } => {
            explore::modes(session, &sources, files.as_deref(), dirs.as_deref()).await
        }
        Command::Rename { place, fields } => explore::rename(session, &place, fields).await,
        Command::Pack { archive_name, sources } => explore::pack(session, &sources, &archive_name).await,
        Command::Unpack { remote_file, into } => explore::unpack(session, &remote_file, into).await,
        Command::Link { remote_file, hours } => explore::link(session, &remote_file, hours).await,
        Command::Tunnel { site, address } => explore::tunnel(session, &site, &address).await,
        Command::Get(args) => files::transfer(session, &args, Direction::Get).await,
        Command::Put(args) => files::transfer(session, &args, Direction::Put).await,
        Command::Copy(args) => files::transfer(session, &args, Direction::Copy).await,
        Command::Diff { left, right } => files::diff(session, &left, &right).await,
        Command::Plan { of, mode, max_deletes, commits, out } => {
            plans::plan(session, &of, mode, max_deletes, commits.as_deref(), out.as_deref()).await
        }
        Command::Releases { action } => plans::releases(session, action).await,
        Command::Show { plan } => plans::show(session, &plan),
        Command::Apply { plan, replace, verify } => plans::apply(session, &plan, replace, verify).await,
        Command::Report { of, last } => plans::report(session, &of, last),
        Command::Restore { deployment, files, withdraw_new, replace } => {
            plans::restore(session, deployment, &files, withdraw_new, replace).await
        }
        Command::Consent { action } => plans::consents(session, action.unwrap_or(Consent::List)),
        Command::Jobs { action } => admin::jobs(session, action.unwrap_or(Jobs::List)).await,
        Command::History { query, count } => admin::history(session, &query, count),
        Command::Import { file, format, passwords, dry_run } => {
            admin::import(session, &file, format, passwords, dry_run)
        }
        Command::Export { format, file, site, passwords } => admin::export(session, format, &file, &site, passwords),
        Command::Trust { action } => admin::trust(session, action.unwrap_or(Trust::List)).await,
        Command::Vault { action } => admin::vault(session, action.unwrap_or(Vault::Status)),
        Command::Config { action } => admin::config(session, action.unwrap_or(Config::Show)),
        Command::Backup { action } => sync::backup(session, action.unwrap_or(Backup::List)),
        Command::Sync { action } => sync::sync(session, action.unwrap_or(SyncAction::Status)),
        Command::Tasks { action } => tasks::tasks(session, action.unwrap_or(Tasks::List)).await,
        Command::Copies { action } => tasks::copies(session, action).await,
        Command::Update { install } => admin::update(session, install).await,
        Command::Mcp => mcp::serve(session.clone()).await,
    }
}
