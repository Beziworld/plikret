//! Command line syntax. Descriptions come from the `help` section of the
//! translation files, keyed by command and argument.

use std::path::PathBuf;

use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use plikret_core::connection::{FtpMode, FtpProxyKind, ProxyKind};
use plikret_core::i18n::Message;
use plikret_core::manner::{Existing, TransferType};
use plikret_core::model::{AgentAccess, Environment, Protocol};
use plikret_core::plan::Mode;
use plikret_core::t;
use uuid::Uuid;

#[derive(Parser)]
#[command(name = "plikret", version, disable_help_subcommand = true)]
pub struct Cli {
    #[arg(long, global = true)]
    pub json: bool,
    #[arg(long, global = true)]
    pub non_interactive: bool,
    #[arg(long, global = true, value_name = "PL|EN")]
    pub lang: Option<String>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    Sites {
        #[command(subcommand)]
        action: Option<Sites>,
    },
    Projects {
        #[command(subcommand)]
        action: Option<Projects>,
    },
    Ls {
        place: String,
    },
    Get(Transfer),
    Put(Transfer),
    Copy(Transfer),
    Diff {
        left: String,
        right: String,
    },
    Plan {
        #[command(flatten)]
        of: Of,
        #[arg(long, value_enum, default_value_t = ModeArg::Update)]
        mode: ModeArg,
        #[arg(long)]
        max_deletes: Option<usize>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    Show {
        #[command(flatten)]
        plan: PlanRef,
    },
    Apply {
        #[command(flatten)]
        plan: PlanRef,
        #[arg(long)]
        replace: bool,
        #[arg(long)]
        verify: bool,
    },
    Report {
        #[command(flatten)]
        of: Of,
        #[arg(long)]
        last: bool,
    },
    Restore {
        deployment: Uuid,
        #[arg(long = "file", value_name = "FILE")]
        files: Vec<String>,
        #[arg(long)]
        withdraw_new: bool,
        #[arg(long)]
        replace: bool,
    },
    Consent {
        #[command(subcommand)]
        action: Option<Consent>,
    },
    Jobs {
        #[command(subcommand)]
        action: Option<Jobs>,
    },
    History {
        #[arg(default_value = "")]
        query: String,
        #[arg(long = "limit", default_value_t = 50)]
        count: usize,
    },
    Import {
        file: PathBuf,
        #[arg(long, value_enum)]
        format: Option<FormatArg>,
        #[arg(long)]
        passwords: bool,
        #[arg(long)]
        dry_run: bool,
    },
    Export {
        #[arg(value_enum)]
        format: FormatArg,
        file: PathBuf,
        #[arg(long)]
        site: Vec<String>,
        #[arg(long)]
        passwords: bool,
    },
    Trust {
        #[command(subcommand)]
        action: Option<Trust>,
    },
    Vault {
        #[command(subcommand)]
        action: Option<Vault>,
    },
    Config {
        #[command(subcommand)]
        action: Option<Config>,
    },
    Update {
        #[arg(long)]
        install: bool,
    },
    Mcp,
}

#[derive(Args)]
pub struct Transfer {
    #[arg(required = true)]
    pub sources: Vec<String>,
    pub destination: String,
    #[arg(long)]
    pub replace: bool,
    #[arg(long, conflicts_with = "replace")]
    pub skip_existing: bool,
    #[arg(long, value_enum, conflicts_with_all = ["replace", "skip_existing"])]
    pub existing: Option<ExistingArg>,
    #[arg(long)]
    pub verify: bool,
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args)]
pub struct Of {
    #[arg(long)]
    pub project: String,
    #[arg(long)]
    pub target: String,
}

#[derive(Args)]
#[group(required = true, multiple = false)]
pub struct PlanRef {
    #[arg(long)]
    pub plan: Option<PathBuf>,
    #[arg(long)]
    pub id: Option<Uuid>,
}

#[derive(Subcommand)]
pub enum Sites {
    List {
        #[arg(default_value = "")]
        query: String,
    },
    Show {
        site: String,
    },
    Add {
        name: String,
        #[command(flatten)]
        fields: Box<SiteFields>,
    },
    Edit {
        site: String,
        #[arg(long)]
        name: Option<String>,
        #[command(flatten)]
        fields: Box<SiteFields>,
    },
    Remove {
        site: String,
    },
    Password {
        site: String,
        #[arg(long)]
        stdin: bool,
        #[arg(long, conflicts_with = "stdin")]
        forget: bool,
    },
    Agent {
        site: String,
        #[arg(value_enum)]
        access: AccessArg,
    },
    Test {
        site: String,
    },
}

#[derive(Args)]
pub struct SiteFields {
    #[arg(long, value_enum)]
    pub protocol: Option<ProtocolArg>,
    #[arg(long)]
    pub host: Option<String>,
    #[arg(long)]
    pub port: Option<u16>,
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long, value_enum)]
    pub auth: Option<AuthArg>,
    #[arg(long)]
    pub key: Option<String>,
    #[arg(long, value_enum)]
    pub env: Option<EnvironmentArg>,
    #[arg(long)]
    pub folder: Option<String>,
    #[arg(long)]
    pub root: Option<String>,
    #[arg(long)]
    pub local_root: Option<String>,
    #[arg(long)]
    pub read_only: Option<bool>,
    #[arg(long)]
    pub encoding: Option<String>,
    #[arg(long)]
    pub connections: Option<u8>,
    #[arg(long)]
    pub limit: Option<u32>,
    #[arg(long)]
    pub jump: Option<String>,
    #[arg(long)]
    pub region: Option<String>,
    #[arg(long)]
    pub bucket: Option<String>,
    #[arg(long)]
    pub path_style: Option<bool>,
    #[arg(long, value_enum)]
    pub ftp_mode: Option<FtpModeArg>,
    #[arg(long)]
    pub bypass_proxy: Option<bool>,
}

#[derive(Subcommand)]
pub enum Projects {
    List,
    Show {
        project: String,
    },
    Add {
        name: String,
        directory: PathBuf,
        #[arg(long)]
        template: Option<String>,
    },
    Target {
        project: String,
        target: String,
        site: String,
        root: String,
    },
    Rule {
        project: String,
        target: String,
        #[arg(value_enum)]
        kind: RuleKind,
        pattern: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        remove: bool,
    },
    Remove {
        project: String,
    },
}

#[derive(Subcommand)]
pub enum Consent {
    List,
    Approve { id: Uuid },
    Reject { id: Uuid },
}

#[derive(Subcommand)]
pub enum Jobs {
    List,
    Discard { job: Uuid },
}

#[derive(Subcommand)]
pub enum Trust {
    List,
    Add {
        site: String,
        #[arg(long)]
        fingerprint: Option<String>,
    },
    Forget {
        identity: String,
    },
}

#[derive(Subcommand)]
pub enum Vault {
    Status,
    Password,
    Account {
        #[arg(action = clap::ArgAction::Set)]
        enabled: bool,
    },
}

#[derive(Subcommand)]
pub enum Config {
    Show,
    Language {
        language: String,
    },
    Set {
        #[arg(long, action = clap::ArgAction::Set)]
        background: Option<bool>,
        #[arg(long, action = clap::ArgAction::Set)]
        autostart: Option<bool>,
        #[arg(long, value_enum)]
        updates: Option<UpdatesArg>,
        #[arg(long, action = clap::ArgAction::Set)]
        ftp_active: Option<bool>,
        #[arg(long, value_enum)]
        transfer_type: Option<TypeArg>,
        #[arg(long, value_enum)]
        existing_upload: Option<ExistingArg>,
        #[arg(long, value_enum)]
        existing_download: Option<ExistingArg>,
    },
    Proxy {
        #[arg(value_enum)]
        proxy_kind: ProxyArg,
        #[command(flatten)]
        server: ProxyServer,
    },
    FtpProxy {
        #[arg(value_enum)]
        proxy_kind: FtpProxyArg,
        #[command(flatten)]
        server: ProxyServer,
        /// Repeated for every command of the custom kind.
        #[arg(long = "command")]
        proxy_command: Vec<String>,
    },
    Data {
        directory: PathBuf,
    },
}

#[derive(Args)]
pub struct ProxyServer {
    #[arg(long, default_value = "")]
    pub host: String,
    #[arg(long)]
    pub port: Option<u16>,
    #[arg(long, default_value = "")]
    pub user: String,
    #[arg(long)]
    pub stdin: bool,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ProxyArg {
    None,
    Http,
    Socks4,
    Socks5,
}

impl From<ProxyArg> for ProxyKind {
    fn from(k: ProxyArg) -> Self {
        match k {
            ProxyArg::None => Self::None,
            ProxyArg::Http => Self::Http,
            ProxyArg::Socks4 => Self::Socks4,
            ProxyArg::Socks5 => Self::Socks5,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum FtpProxyArg {
    None,
    User,
    Site,
    Open,
    Custom,
}

impl From<FtpProxyArg> for FtpProxyKind {
    fn from(k: FtpProxyArg) -> Self {
        match k {
            FtpProxyArg::None => Self::None,
            FtpProxyArg::User => Self::User,
            FtpProxyArg::Site => Self::Site,
            FtpProxyArg::Open => Self::Open,
            FtpProxyArg::Custom => Self::Custom,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum FtpModeArg {
    Default,
    Active,
    Passive,
}

impl From<FtpModeArg> for FtpMode {
    fn from(m: FtpModeArg) -> Self {
        match m {
            FtpModeArg::Default => Self::Default,
            FtpModeArg::Active => Self::Active,
            FtpModeArg::Passive => Self::Passive,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum TypeArg {
    Auto,
    Ascii,
    Binary,
}

impl From<TypeArg> for TransferType {
    fn from(t: TypeArg) -> Self {
        match t {
            TypeArg::Auto => Self::Auto,
            TypeArg::Ascii => Self::Ascii,
            TypeArg::Binary => Self::Binary,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ExistingArg {
    Ask,
    Replace,
    Newer,
    Size,
    SizeOrNewer,
    Resume,
    Rename,
    Skip,
}

impl From<ExistingArg> for Existing {
    fn from(e: ExistingArg) -> Self {
        match e {
            ExistingArg::Ask => Self::Ask,
            ExistingArg::Replace => Self::Replace,
            ExistingArg::Newer => Self::Newer,
            ExistingArg::Size => Self::DifferentSize,
            ExistingArg::SizeOrNewer => Self::DifferentSizeOrNewer,
            ExistingArg::Resume => Self::Resume,
            ExistingArg::Rename => Self::Rename,
            ExistingArg::Skip => Self::Skip,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum UpdatesArg {
    Auto,
    Notify,
    Off,
}

impl From<UpdatesArg> for plikret_core::system::Updates {
    fn from(u: UpdatesArg) -> Self {
        match u {
            UpdatesArg::Auto => Self::Auto,
            UpdatesArg::Notify => Self::Notify,
            UpdatesArg::Off => Self::Off,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ModeArg {
    Update,
    Mirror,
    TwoWay,
}

impl From<ModeArg> for Mode {
    fn from(m: ModeArg) -> Self {
        match m {
            ModeArg::Update => Self::Update,
            ModeArg::Mirror => Self::Mirror,
            ModeArg::TwoWay => Self::TwoWay,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "lower")]
pub enum FormatArg {
    FileZilla,
    WinScp,
    OpenSsh,
    Cyberduck,
    Plikret,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum RuleKind {
    Protect,
    Exclude,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum AccessArg {
    None,
    Read,
    Plan,
}

impl From<AccessArg> for AgentAccess {
    fn from(a: AccessArg) -> Self {
        match a {
            AccessArg::None => Self::None,
            AccessArg::Read => Self::Read,
            AccessArg::Plan => Self::Plan,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
#[value(rename_all = "lower")]
pub enum ProtocolArg {
    Sftp,
    Ftps,
    #[value(name = "ftps-implicit")]
    FtpsImplicit,
    Ftp,
    WebDav,
    S3,
}

impl From<ProtocolArg> for Protocol {
    fn from(p: ProtocolArg) -> Self {
        match p {
            ProtocolArg::Sftp => Self::Sftp,
            ProtocolArg::Ftps => Self::Ftps,
            ProtocolArg::FtpsImplicit => Self::FtpsImplicit,
            ProtocolArg::Ftp => Self::Ftp,
            ProtocolArg::WebDav => Self::WebDav,
            ProtocolArg::S3 => Self::S3,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum AuthArg {
    Anonymous,
    Password,
    Ask,
    Interactive,
    Key,
    Agent,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum EnvironmentArg {
    Dev,
    Test,
    Prod,
    Private,
}

impl From<EnvironmentArg> for Environment {
    fn from(e: EnvironmentArg) -> Self {
        match e {
            EnvironmentArg::Dev => Self::Dev,
            EnvironmentArg::Test => Self::Test,
            EnvironmentArg::Prod => Self::Prod,
            EnvironmentArg::Private => Self::Private,
        }
    }
}

/// Parser with translated descriptions.
pub fn command() -> clap::Command {
    describe(Cli::command(), "plikret")
}

fn help(key: &str) -> String {
    let key = format!("help.{}", key.replace('-', "_"));
    Message::new(key).to_string()
}

fn describe(command: clap::Command, key: &str) -> clap::Command {
    let names: Vec<String> = command.get_subcommands().map(|s| s.get_name().to_owned()).collect();
    let mut command = command
        .about(help(key))
        .help_template(format!("{{about}}\n\n{}: {{usage}}\n\n{{all-args}}", t!("cli.usage")))
        .subcommand_help_heading(t!("cli.commands"))
        .subcommand_value_name(t!("cli.command"))
        .disable_help_flag(true)
        .arg(clap::Arg::new("help").short('h').long("help").action(clap::ArgAction::Help));
    if key == "plikret" {
        command = command
            .disable_version_flag(true)
            .arg(clap::Arg::new("version").short('V').long("version").action(clap::ArgAction::Version));
    }
    let mut position = 0;
    command = command.mut_args(|a| {
        position += 1;
        let a = a.display_order(position);
        let heading = if a.is_positional() { t!("cli.arguments") } else { t!("cli.options") };
        let text = help(&format!("arg_{}", a.get_id()));
        // Values are listed by the program itself, in the selected language.
        if !a.get_action().takes_values() {
            return a.help(text).help_heading(heading);
        }
        let values: Vec<_> = a.get_possible_values().iter().map(|v| v.get_name().to_owned()).collect();
        let text = if values.is_empty() { text } else { format!("{text} [{}]", values.join(", ")) };
        a.help(text).help_heading(heading).hide_possible_values(true).hide_default_value(true)
    });
    for name in names {
        let below = if key == "plikret" { name.clone() } else { format!("{key}_{name}") };
        command = command.mut_subcommand(name, |s| describe(s, &below));
    }
    command
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn keys(command: &clap::Command, key: &str, out: &mut BTreeSet<String>) {
        out.insert(key.replace('-', "_"));
        out.extend(command.get_arguments().map(|a| format!("arg_{}", a.get_id())));
        for s in command.get_subcommands() {
            let below = if key == "plikret" { s.get_name().to_owned() } else { format!("{key}_{}", s.get_name()) };
            keys(s, &below, out);
        }
    }

    #[test]
    fn descriptions_match_commands_and_arguments() {
        let command = command();
        command.clone().debug_assert();
        let mut used = BTreeSet::new();
        keys(&command, "plikret", &mut used);
        let texts: toml::Table = include_str!("../../core/locales/pl.toml").parse().unwrap();
        let known: BTreeSet<_> = texts["help"].as_table().unwrap().keys().cloned().collect();
        let differences: Vec<_> = used.symmetric_difference(&known).collect();
        assert!(differences.is_empty(), "{differences:#?}");
    }
}
