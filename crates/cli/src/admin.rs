//! Profiles, projects, exchange with other programs and settings.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use plikret_core::connection::{self, FtpMode, FtpProxy, FtpProxyKind, Proxy, ProxyKind, Reach};
use plikret_core::exchange::{self, Format, Import, ImportItem};
use plikret_core::flow::{self, Hours, Retry};
use plikret_core::i18n::{self, LANGUAGE, Language, Message};
use plikret_core::location::{install_dir, write_atomic};
use plikret_core::manner::{self, Existing, Types};
use plikret_core::model::{
    AgentAccess, Auth, Environment, Event, Profile, Project, Protocol, Target, Transfer, TransferState,
};
use plikret_core::portable;
use plikret_core::rules::{Rule, RuleSet};
use plikret_core::steps::{Check, Stage, Steps};
use plikret_core::store::TrustedHost;
use plikret_core::system::{self, BACKGROUND, UPDATES, Updates};
use plikret_core::templates::{self, Template};
use plikret_core::text::printable;
use plikret_core::{Error, Result, msg, path as paths, t};
use plikret_net::backend::Nobody;
use plikret_net::deploy::BACKUP_DAYS;
use plikret_net::hub::{Access, Hub};
use plikret_net::proxy::Network;
use plikret_net::update::{PROGRAM, Updater};
use serde_json::json;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::args::{AuthArg, Config, FormatArg, Jobs, Projects, RuleKind, SiteFields, Sites, StepFields, Trust, Vault};
use crate::console::{size, table};
use crate::session::Session;

/// Longest password accepted from the standard input.
const SECRET_LIMIT: u64 = 4096;

fn full_name(p: &Profile) -> String {
    if p.folder.is_empty() { p.name.clone() } else { format!("{}/{}", p.folder, p.name) }
}

pub async fn sites(session: &Session, action: Sites) -> Result<i32> {
    let (store, console) = (&session.store, &session.console);
    match action {
        Sites::List { query } => {
            let mut list = store.profiles()?;
            list.retain(|p| p.matches(&query, None));
            list.sort_by_key(|p| full_name(p).to_lowercase());
            let row = |p: &Profile| {
                let flag = if p.read_only { t!("cli.read_only") } else { String::new() };
                vec![
                    full_name(p),
                    p.environment.label(),
                    p.protocol.label(),
                    format!("{}:{}", p.host, p.port),
                    p.user.clone(),
                    flag,
                ]
            };
            console.result(&serde_json::to_value(&list)?, || table(&list.iter().map(row).collect::<Vec<_>>()));
        }
        Sites::Show { site } => {
            let p = store.find_profile(&site)?;
            let (access, saved) = (
                store.agent_access()?.get(&p.id).copied().unwrap_or_default(),
                session.vault().contains(&p.secret_id()),
            );
            let mut json = serde_json::to_value(&p)?;
            json["agentAccess"] = serde_json::to_value(access)?;
            json["passwordSaved"] = saved.into();
            console.result(&json, || format!("{json:#}"));
        }
        Sites::Add { name, fields } => {
            let protocol = fields.protocol.map_or(Protocol::Sftp, Into::into);
            let mut p = Profile::new(name, protocol, fields.host.clone().unwrap_or_default());
            change(session, &mut p, *fields)?;
            save(session, &p)?;
        }
        Sites::Edit { site, name, fields } => {
            let mut p = store.find_profile(&site)?;
            let before = p.clone();
            p.name = name.unwrap_or(p.name);
            change(session, &mut p, *fields)?;
            // Removing a protection is a decision of a person.
            let weaker = (before.read_only && !p.read_only)
                || (before.environment == Environment::Prod && p.environment != Environment::Prod);
            if weaker {
                console.confirm_by_name(&msg!("cli.weaken_question", name = before.name), &before.name)?;
            }
            save(session, &p)?;
        }
        Sites::Remove { site } => {
            let p = store.find_profile(&site)?;
            console.confirm(&msg!("cli.remove_question", name = full_name(&p)))?;
            store.delete_profile(p.id)?;
            session.vault().remove(&p.secret_id())?;
            console.result(&json!({"removed": p.id}), || t!("cli.removed", name = full_name(&p)));
        }
        Sites::Password { site, stdin, forget } => {
            let p = store.find_profile(&site)?;
            session.unlock()?;
            if forget {
                session.vault().remove(&p.secret_id())?;
            } else {
                let secret = if stdin { read_secret()? } else { console.new_password(&msg!("hub.password"))? };
                session.vault().put(&p.secret_id(), &secret)?;
            }
            console.result(&json!({"site": p.id, "passwordSaved": !forget}), || t!("cli.saved", name = full_name(&p)));
        }
        Sites::Agent { site, access } => {
            let p = store.find_profile(&site)?;
            let access = AgentAccess::from(access);
            if access > store.agent_access()?.get(&p.id).copied().unwrap_or_default() {
                console.confirm_by_name(&msg!("cli.agent_question", name = p.name), &p.name)?;
            }
            store.set_agent_access(p.id, access)?;
            console.result(&json!({"site": p.id, "agentAccess": access}), || t!("cli.saved", name = full_name(&p)));
        }
        Sites::Test { site } => {
            let p = store.find_profile(&site)?;
            session.connect(&p).await?;
            console.result(&json!({"site": p.id, "connected": true}), || t!("cli.connected", name = full_name(&p)));
        }
    }
    Ok(0)
}

fn save(session: &Session, p: &Profile) -> Result<()> {
    p.validate()?;
    if session.store.profiles()?.iter().any(|o| o.id != p.id && o.name == p.name && o.folder == p.folder) {
        return Err(Error::Conflict(msg!("cli.name_taken", name = full_name(p))));
    }
    session.store.save_profile(p)?;
    session.console.result(&serde_json::to_value(p)?, || t!("cli.saved", name = full_name(p)));
    Ok(())
}

pub fn read_secret() -> Result<Zeroizing<String>> {
    let mut text = Zeroizing::new(String::new());
    std::io::stdin().lock().take(SECRET_LIMIT).read_to_string(&mut text)?;
    Ok(Zeroizing::new(text.trim_end_matches(['\r', '\n']).to_owned()))
}

fn change(session: &Session, p: &mut Profile, f: SiteFields) -> Result<()> {
    if let Some(protocol) = f.protocol.map(Protocol::from) {
        if p.port == p.protocol.default_port() {
            p.port = protocol.default_port();
        }
        p.protocol = protocol;
    }
    let set = |field: &mut String, value: Option<String>| {
        if let Some(value) = value {
            *field = value;
        }
    };
    set(&mut p.host, f.host);
    set(&mut p.user, f.user);
    set(&mut p.folder, f.folder.map(|f| f.trim_matches('/').to_owned()));
    set(&mut p.local_root, f.local_root);
    set(&mut p.s3.region, f.region);
    set(&mut p.s3.bucket, f.bucket);
    if let Some(root) = f.root {
        p.remote_root = if root.is_empty() { root } else { paths::normalize(&root)? };
    }
    p.port = f.port.unwrap_or(p.port);
    p.environment = f.env.map_or(p.environment, Into::into);
    p.read_only = f.read_only.unwrap_or(p.read_only);
    p.ftp_mode = f.ftp_mode.map_or(p.ftp_mode, Into::into);
    p.bypass_proxy = f.bypass_proxy.unwrap_or(p.bypass_proxy);
    p.s3.path_style = f.path_style.unwrap_or(p.s3.path_style);
    p.limit_kib = f.limit.unwrap_or(p.limit_kib);
    p.max_connections = f.connections.or(p.max_connections);
    if let Some(encoding) = f.encoding {
        p.encoding = Some(encoding).filter(|e| !e.is_empty());
    }
    if let Some(jump) = f.jump {
        p.jump = if jump.is_empty() { None } else { Some(session.store.find_profile(&jump)?.id) };
    }
    match (f.auth, f.key) {
        (None | Some(AuthArg::Key), Some(path)) => p.auth = Auth::Key { path },
        (Some(AuthArg::Key), None) => return Err(Error::invalid(msg!("cli.key_needed"))),
        (Some(_), Some(_)) => return Err(Error::invalid(msg!("cli.key_only"))),
        (Some(AuthArg::Anonymous), None) => p.auth = Auth::Anonymous,
        (Some(AuthArg::Password), None) => p.auth = Auth::Password,
        (Some(AuthArg::Ask), None) => p.auth = Auth::Ask,
        (Some(AuthArg::Interactive), None) => p.auth = Auth::Interactive,
        (Some(AuthArg::Agent), None) => p.auth = Auth::Agent,
        (None, None) => {}
    }
    Ok(())
}

pub fn projects(session: &Session, action: Projects) -> Result<i32> {
    let (store, console) = (&session.store, &session.console);
    let saved = |p: &Project| -> Result<()> {
        store.save_project(p)?;
        console.result(&serde_json::to_value(p)?, || t!("cli.saved", name = p.name));
        Ok(())
    };
    match action {
        Projects::List => {
            let list = store.projects()?;
            let row = |p: &Project| {
                vec![p.name.clone(), p.targets.keys().cloned().collect::<Vec<_>>().join(", "), p.local_root.clone()]
            };
            console.result(&serde_json::to_value(&list)?, || table(&list.iter().map(row).collect::<Vec<_>>()));
        }
        Projects::Show { project } => {
            let p = store.find_project(&project)?;
            console.result(&serde_json::to_value(&p)?, || project_text(&p));
        }
        Projects::Add { name, directory, template } => {
            let root = std::path::absolute(directory)?;
            if !root.is_dir() {
                return Err(Error::NotFound(root.display().to_string().into()));
            }
            if store.projects()?.iter().any(|p| p.name == name) {
                return Err(Error::Conflict(msg!("cli.name_taken", name)));
            }
            let template = match template {
                Some(id) => {
                    Template::by_id(&id).ok_or_else(|| Error::invalid(msg!("cli.unknown_template", name = id)))?
                }
                None => templates::detect(&root)
                    .or(Template::by_id("custom"))
                    .ok_or_else(|| Error::invalid(msg!("cli.unknown_template", name = "custom")))?,
            };
            console.note(format!("{}. {}", template.name(), template.hint()));
            saved(&Project {
                id: Uuid::new_v4(),
                name,
                local_root: root.to_string_lossy().into_owned(),
                template: Some(template.id.into()),
                targets: BTreeMap::new(),
            })?;
        }
        Projects::Target { project, target, site, root } => {
            let mut p = store.find_project(&project)?;
            let template = p.template.as_deref().and_then(Template::by_id);
            let rules =
                p.targets.get(&target).map(|t| t.rules.clone()).or(template.map(Template::rules)).unwrap_or_default();
            let steps = p.targets.get(&target).map(|t| t.steps.clone()).unwrap_or_default();
            p.targets.insert(
                target,
                Target { profile: store.find_profile(&site)?.id, root: paths::normalize(&root)?, rules, steps },
            );
            saved(&p)?;
        }
        Projects::Rule { project, target, kind, pattern, reason, remove } => {
            let mut p = store.find_project(&project)?;
            let missing = || Error::NotFound(msg!("deploy.target_gone", target));
            let rules = &mut p.targets.get_mut(&target).ok_or_else(missing)?.rules;
            if remove && matches!(kind, RuleKind::Protect) {
                console.confirm(&msg!("cli.unprotect_question", pattern))?;
            }
            let list = if matches!(kind, RuleKind::Protect) { &mut rules.protect } else { &mut rules.exclude };
            list.retain(|r| r.pattern != pattern);
            if !remove {
                list.push(Rule::new(&pattern, reason.unwrap_or_default()));
            }
            RuleSet::compile(rules)?;
            saved(&p)?;
        }
        Projects::Steps { project, target, fields } => {
            let mut p = store.find_project(&project)?;
            let missing = || Error::NotFound(msg!("deploy.target_gone", target));
            let steps = &mut p.targets.get_mut(&target).ok_or_else(missing)?.steps;
            apply_steps(steps, *fields);
            steps.validate()?;
            saved(&p)?;
        }
        Projects::Save { project, out } => {
            let p = store.find_project(&project)?;
            let file = out.unwrap_or_else(|| Path::new(&p.local_root).join(portable::FILE));
            portable::save(&p, &store.profiles()?, &file)?;
            console.result(&json!({"file": file}), || t!("cli.saved", name = file.display()));
        }
        Projects::Load { directory, file } => {
            let root = std::path::absolute(directory)?;
            let loaded = portable::load(&file.unwrap_or_else(|| root.join(portable::FILE)), &root, &store.profiles()?)?;
            if store.projects()?.iter().any(|p| p.name == loaded.project.name) {
                return Err(Error::Conflict(msg!("cli.name_taken", name = loaded.project.name)));
            }
            store.save_project(&loaded.project)?;
            console.result(&json!({"project": loaded.project, "missing": loaded.missing}), || {
                let text = project_text(&loaded.project);
                if loaded.missing.is_empty() {
                    return text;
                }
                format!("{text}\n{}", t!("portable.missing", names = loaded.missing.join(", ")))
            });
        }
        Projects::Remove { project } => {
            let p = store.find_project(&project)?;
            console.confirm(&msg!("cli.remove_question", name = p.name))?;
            store.delete_project(p.id)?;
            console.result(&json!({"removed": p.id}), || t!("cli.removed", name = p.name));
        }
    }
    Ok(0)
}

/// Changes only the given settings.
fn apply_steps(steps: &mut Steps, f: StepFields) {
    if f.clear {
        *steps = Steps::default();
    }
    if !f.before.is_empty() {
        steps.before = f.before;
    }
    if !f.after.is_empty() {
        steps.after = f.after;
    }
    if let Some(url) = f.check {
        steps.check = if url.is_empty() { None } else { Some(Check { url, ..steps.check.take().unwrap_or_default() }) };
    }
    if let Some(check) = &mut steps.check {
        check.status = f.check_status.or(check.status);
        check.contains = f.check_text.unwrap_or(std::mem::take(&mut check.contains));
    }
    match f.releases {
        Some(true) => drop(steps.releases.get_or_insert_default()),
        Some(false) => steps.releases = None,
        None => {}
    }
    if let Some(releases) = &mut steps.releases {
        releases.keep = f.keep_releases.unwrap_or(releases.keep);
        if !f.shared.is_empty() {
            releases.shared = f.shared;
        }
        if !f.live.is_empty() {
            releases.live = f.live;
        }
    }
}

fn project_text(p: &Project) -> String {
    let mut rows = vec![vec![p.name.clone(), p.local_root.clone()]];
    for (name, target) in &p.targets {
        rows.push(vec![name.clone(), target.root.clone()]);
        for (label, rules) in
            [(t!("cli.protected"), &target.rules.protect), (t!("cli.excluded"), &target.rules.exclude)]
        {
            rows.extend(rules.iter().map(|r| vec![format!("  {label}"), r.pattern.clone(), r.reason.to_string()]));
        }
        let steps = &target.steps;
        rows.extend(steps.commands().map(|(stage, command)| vec![format!("  {}", stage.label()), command.to_owned()]));
        rows.extend(steps.check.iter().map(|c| vec![format!("  {}", Stage::Check.label()), c.url.clone()]));
        if let Some(r) = &steps.releases {
            let text = t!("steps.kept", count = r.keep);
            rows.push(vec![format!("  {}", Stage::Release.label()), text, r.shared.join(", ")]);
        }
    }
    table(&rows)
}

impl From<FormatArg> for Format {
    fn from(f: FormatArg) -> Self {
        match f {
            FormatArg::FileZilla => Self::FileZilla,
            FormatArg::WinScp => Self::WinScp,
            FormatArg::OpenSsh => Self::OpenSsh,
            FormatArg::Cyberduck => Self::Cyberduck,
            FormatArg::Plikret => Self::Plikret,
        }
    }
}

pub fn import(
    session: &Session,
    file: &Path,
    format: Option<FormatArg>,
    passwords: bool,
    dry_run: bool,
) -> Result<i32> {
    let data = Zeroizing::new(std::fs::read(file)?);
    let format = format
        .map(Format::from)
        .or_else(|| Format::detect(&data))
        .ok_or_else(|| Error::invalid(msg!("cli.unknown_format")))?;
    let mut import = Import::parse(format, &data, passwords && !dry_run)?;
    import.mark_duplicates(&session.store.profiles()?);
    let rows = |items: &[ImportItem], skipped: &[(String, Message)]| -> Vec<Vec<String>> {
        let item = |i: &ImportItem| {
            let mut notes: Vec<_> = i.notes.iter().map(ToString::to_string).collect();
            if i.duplicate {
                notes.insert(0, t!("cli.duplicate"));
            }
            vec![full_name(&i.profile), i.profile.protocol.label(), i.profile.host.clone(), notes.join("; ")]
        };
        let left_out = |(name, reason): &(String, Message)| {
            vec![name.clone(), t!("state.skipped"), String::new(), reason.to_string()]
        };
        items.iter().map(item).chain(skipped.iter().map(left_out)).collect()
    };
    let text = table(&rows(&import.items, &import.skipped));
    let list: Vec<_> = import
        .items
        .iter()
        .map(|i| {
            json!({"name": full_name(&i.profile), "protocol": i.profile.protocol, "host": i.profile.host, "duplicate": i.duplicate,
                "hasPassword": i.has_password, "notes": i.notes.iter().map(ToString::to_string).collect::<Vec<_>>()})
        })
        .collect();
    let skipped: Vec<_> =
        import.skipped.iter().map(|(name, reason)| json!({"name": name, "reason": reason.to_string()})).collect();
    let mut json = json!({"format": format.label(), "items": list, "skipped": skipped, "saved": false});
    if dry_run {
        session.console.result(&json, || text.clone());
        return Ok(0);
    }
    if passwords {
        session.unlock()?;
    }
    let outcome = import.apply(&session.store, &mut session.vault())?;
    json["saved"] = true.into();
    json["added"] = outcome.added.into();
    json["passwords"] = outcome.passwords.into();
    let summary =
        t!("cli.imported", added = outcome.added, duplicates = outcome.duplicates, passwords = outcome.passwords);
    session.console.result(&json, || format!("{text}\n{summary}"));
    Ok(0)
}

pub fn export(session: &Session, format: FormatArg, file: &Path, sites: &[String], passwords: bool) -> Result<i32> {
    let format = Format::from(format);
    let profiles = if sites.is_empty() {
        session.store.profiles()?
    } else {
        sites.iter().map(|s| session.store.find_profile(s)).collect::<Result<_>>()?
    };
    let mut secrets = BTreeMap::new();
    if passwords {
        // The file will hold passwords that anybody can read.
        session.console.confirm(&msg!("cli.export_question", format = format.label()))?;
        session.unlock()?;
        for p in &profiles {
            if let Some(secret) = session.vault().get(&p.secret_id())? {
                secrets.insert(p.id, secret);
            }
        }
    }
    if file.exists() {
        return Err(Error::Conflict(msg!("transfer.exists", path = file.display())));
    }
    let export = exchange::export(format, &profiles, &secrets)?;
    write_atomic(file, &export.content)?;
    let report: Vec<_> = export.report.iter().map(|(name, note)| vec![name.clone(), note.to_string()]).collect();
    let json = json!({"file": file, "exported": profiles.len(), "passwords": secrets.len(), "notes": report});
    session.console.result(&json, || {
        let summary = t!("cli.exported", count = profiles.len(), passwords = secrets.len(), file = file.display());
        if report.is_empty() { summary } else { format!("{}\n{summary}", table(&report)) }
    });
    Ok(0)
}

pub async fn trust(session: &Session, action: Trust) -> Result<i32> {
    let (store, console) = (&session.store, &session.console);
    match action {
        Trust::List => {
            let list = store.trusted_hosts()?;
            let json: Vec<_> = list.iter().map(|h| json!({"host": h.host, "fingerprint": h.fingerprint})).collect();
            console.result(&json.into(), || {
                table(&list.iter().map(|h| vec![h.host.clone(), h.fingerprint.clone()]).collect::<Vec<_>>())
            });
        }
        Trust::Add { site, fingerprint } => {
            let p = store.find_profile(&site)?;
            // Nobody answers questions here, so no secret can leave the program.
            let probe = Hub::new(store.clone(), session.hub.vault.clone(), std::sync::Arc::new(Nobody));
            match probe.open_profile(&p, Access::Read).await {
                Err(Error::UnknownHost { host, fingerprint: seen, key }) => {
                    match fingerprint {
                        Some(expected) if expected == seen => {}
                        Some(expected) => return Err(Error::HostChanged { host, known: expected, presented: seen }),
                        None => console.confirm(&msg!("cli.trust_question", host, fingerprint = seen))?,
                    }
                    store.trust_host(&TrustedHost { host: host.clone(), key, fingerprint: seen.clone() })?;
                    console.result(&json!({"host": host, "fingerprint": seen}), || t!("cli.trusted", host));
                }
                Err(e @ (Error::HostChanged { .. } | Error::Connection(_))) => return Err(e),
                _ => console.result(&json!({"trusted": true}), || t!("cli.trusted", host = p.host)),
            }
        }
        Trust::Forget { identity: host } => {
            if store.trusted_host(&host)?.is_none() {
                return Err(Error::NotFound(host.into()));
            }
            console.confirm(&msg!("cli.forget_question", host))?;
            store.forget_host(&host)?;
            console.result(&json!({"forgotten": host}), || t!("cli.removed", name = host));
        }
    }
    Ok(0)
}

pub fn vault(session: &Session, action: Vault) -> Result<i32> {
    match action {
        Vault::Status => {}
        Vault::Password => {
            session.unlock()?;
            let password = session.console.new_password(&msg!("cli.new_master_password"))?;
            session.vault().set_password(&password)?;
        }
        Vault::Account { enabled } => {
            session.unlock()?;
            session.vault().set_account_unlock(enabled)?;
        }
    }
    let vault = session.vault();
    let (locked, password, account) = (vault.is_locked(), vault.has_password(), vault.opens_with_account());
    let answer = |v: bool| if v { t!("cli.yes") } else { t!("cli.no") };
    session.console.result(&json!({"locked": locked, "masterPassword": password, "opensWithAccount": account}), || {
        table(&[
            vec![t!("cli.vault_locked"), answer(locked)],
            vec![t!("cli.vault_password"), answer(password)],
            vec![t!("cli.vault_account"), answer(account)],
        ])
    });
    Ok(0)
}

/// Saves the password of a proxy, or removes one that is no longer needed.
fn proxy_secret(session: &Session, id: &str, needed: bool, stdin: bool) -> Result<()> {
    if !needed {
        return if session.vault().contains(id) { session.vault().remove(id) } else { Ok(()) };
    }
    session.unlock()?;
    let secret = if stdin { read_secret()? } else { session.console.new_password(&msg!("hub.password"))? };
    session.vault().put(id, &secret)
}

pub fn config(session: &Session, action: Config) -> Result<i32> {
    let console = &session.console;
    match action {
        Config::Show => {
            let (language, data) = (i18n::current(), session.data.root().display().to_string());
            let background = session.store.setting(BACKGROUND)?.unwrap_or(false);
            let autostart = system::starts_with_system(&install_dir()?.join(PROGRAM))?;
            let updates: Updates = session.store.setting(UPDATES)?.unwrap_or_default();
            let ftp_active = session.store.setting(connection::FTP_ACTIVE)?.unwrap_or(false);
            let proxy: Proxy = session.store.setting(connection::PROXY)?.unwrap_or_default();
            let ftp_proxy: FtpProxy = session.store.setting(connection::FTP_PROXY)?.unwrap_or_default();
            let types: Types = session.store.setting(manner::TYPES)?.unwrap_or_default();
            let upload: Existing = session.store.setting(manner::EXISTING_UPLOAD)?.unwrap_or_default();
            let download: Existing = session.store.setting(manner::EXISTING_DOWNLOAD)?.unwrap_or_default();
            let (store, reach) =
                (&session.store, session.store.setting::<Reach>(connection::FTP_REACH)?.unwrap_or_default());
            let retry: Retry = store.setting(flow::RETRY)?.unwrap_or_default();
            let hours: Hours = store.setting(flow::HOURS)?.unwrap_or_default();
            let limit: u32 = store.setting(flow::LIMIT)?.unwrap_or(0);
            let backup_days: u32 = store.setting(BACKUP_DAYS)?.unwrap_or(0);
            let times = format!("{}-{}", flow::format_time(hours.from), flow::format_time(hours.to));
            let json = json!({
                "retry": retry, "limitKib": limit, "backupDays": backup_days,
                "limitHours": {"enabled": hours.enabled, "hours": times, "kib": hours.kib},
                "ftpActiveAddress": reach.address, "ftpActivePorts": reach.ports_text(),
                "language": language.code(), "data": data,
                "background": background, "autostart": autostart, "updates": updates,
                "ftpActive": ftp_active, "proxy": proxy, "ftpProxy": ftp_proxy, "transferType": types.mode,
                "existingUpload": upload, "existingDownload": download,
            });
            let place = |kind: String, host: &str, port: u16| {
                if host.is_empty() { kind } else { format!("{kind} {host}:{port}") }
            };
            let answer = |on| if on { t!("cli.yes") } else { t!("cli.no") };
            let mode = match updates {
                Updates::Auto => t!("app.updates_auto"),
                Updates::Notify => t!("app.updates_notify"),
                Updates::Off => t!("app.updates_off"),
            };
            console.result(&json, || {
                table(&[
                    vec![t!("cli.language"), language.name().into()],
                    vec![t!("cli.data"), data.clone()],
                    vec![t!("app.background"), answer(background)],
                    vec![t!("tasks.clean_days"), backup_days.to_string()],
                    vec![t!("app.autostart"), answer(autostart)],
                    vec![t!("app.updates"), mode],
                    vec![t!("app.ftp_mode"), if ftp_active { FtpMode::Active } else { FtpMode::Passive }.label()],
                    vec![t!("app.proxy"), place(proxy.kind.label(), &proxy.host, proxy.port)],
                    vec![t!("app.ftp_proxy"), place(ftp_proxy.kind.label(), &ftp_proxy.host, ftp_proxy.port)],
                    vec![t!("app.transfer_type"), types.mode.label()],
                    vec![t!("app.existing_upload"), upload.label()],
                    vec![t!("app.existing_download"), download.label()],
                    vec![t!("flow.attempts"), retry.attempts.to_string()],
                    vec![t!("flow.delay"), t!("flow.seconds", count = retry.delay)],
                    vec![t!("flow.wait"), t!("app.minutes", count = retry.wait)],
                    vec![t!("app.total_limit"), limit.to_string()],
                    vec![
                        t!("flow.hours"),
                        if hours.enabled { format!("{times}: {}", hours.kib) } else { answer(false) },
                    ],
                    vec![t!("proxy.reach_address"), reach.address.map(|a| a.to_string()).unwrap_or_default()],
                    vec![t!("proxy.reach_ports"), reach.ports_text()],
                ])
            });
        }
        Config::Language { language } => {
            let language = Language::by_code(&language)
                .ok_or_else(|| Error::invalid(msg!("cli.unknown_language", name = language)))?;
            session.store.set_setting(LANGUAGE, &language)?;
            i18n::set(language);
            console.result(&json!({"language": language.code()}), || t!("cli.saved", name = language.name()));
        }
        Config::Set {
            background,
            autostart,
            updates,
            ftp_active,
            transfer_type,
            existing_upload,
            existing_download,
            retries,
            retry_delay,
            wait_minutes,
            limit_kib,
            hours,
            hours_kib,
            ftp_active_address,
            ftp_active_ports,
            backup_days,
        } => {
            let store = &session.store;
            if background.is_some() || autostart.is_some() {
                system::configure(store, &install_dir()?.join(PROGRAM), background, autostart)?;
            }
            if let Some(active) = ftp_active {
                store.set_setting(connection::FTP_ACTIVE, &active)?;
            }
            if let Some(mode) = transfer_type {
                let types: Types = store.setting(manner::TYPES)?.unwrap_or_default();
                store.set_setting(manner::TYPES, &Types { mode: mode.into(), ..types })?;
            }
            for (key, existing) in
                [(manner::EXISTING_UPLOAD, existing_upload), (manner::EXISTING_DOWNLOAD, existing_download)]
            {
                if let Some(existing) = existing {
                    store.set_setting(key, &Existing::from(existing))?;
                }
            }
            if retries.is_some() || retry_delay.is_some() || wait_minutes.is_some() {
                let old: Retry = store.setting(flow::RETRY)?.unwrap_or_default();
                let new = Retry {
                    attempts: retries.unwrap_or(old.attempts),
                    delay: retry_delay.unwrap_or(old.delay),
                    wait: wait_minutes.unwrap_or(old.wait),
                };
                new.validate()?;
                store.set_setting(flow::RETRY, &new)?;
            }
            if let Some(kib) = limit_kib {
                store.set_setting(flow::LIMIT, &kib)?;
            }
            if hours.is_some() || hours_kib.is_some() {
                let mut new: Hours = store.setting(flow::HOURS)?.unwrap_or_default();
                match hours.as_deref() {
                    Some("off") => new.enabled = false,
                    Some(text) => {
                        let (from, to) =
                            text.split_once('-').ok_or_else(|| Error::invalid(msg!("flow.bad_time", text)))?;
                        (new.enabled, new.from, new.to) = (true, flow::parse_time(from)?, flow::parse_time(to)?);
                    }
                    None => {}
                }
                new.kib = hours_kib.unwrap_or(new.kib);
                store.set_setting(flow::HOURS, &new)?;
            }
            if ftp_active_address.is_some() || ftp_active_ports.is_some() {
                let old: Reach = store.setting(connection::FTP_REACH)?.unwrap_or_default();
                let address = ftp_active_address.or_else(|| old.address.map(|a| a.to_string())).unwrap_or_default();
                let ports = ftp_active_ports.unwrap_or_else(|| old.ports_text());
                store.set_setting(connection::FTP_REACH, &Reach::parse(&address, &ports)?)?;
            }
            if let Some(days) = backup_days {
                store.set_setting(BACKUP_DAYS, &days)?;
            }
            if let Some(mode) = updates {
                session.store.set_setting(UPDATES, &Updates::from(mode))?;
            }
            return config(session, Config::Show);
        }
        Config::Proxy { proxy_kind, server } => {
            let kind = ProxyKind::from(proxy_kind);
            let port = server.port.unwrap_or_else(|| kind.default_port());
            let proxy = if kind == ProxyKind::None {
                Proxy::default()
            } else {
                Proxy { kind, host: server.host, port, user: server.user }
            };
            proxy.validate()?;
            // SOCKS 4 knows only a user name.
            let login = !proxy.user.is_empty() && kind != ProxyKind::Socks4;
            proxy_secret(session, Proxy::SECRET, login, server.stdin)?;
            session.store.set_setting(connection::PROXY, &proxy)?;
            return config(session, Config::Show);
        }
        Config::FtpProxy { proxy_kind, server, proxy_command } => {
            let kind = FtpProxyKind::from(proxy_kind);
            let mut proxy = FtpProxy::default();
            if kind != FtpProxyKind::None {
                proxy =
                    FtpProxy { kind, host: server.host, port: server.port.unwrap_or(21), user: server.user, ..proxy };
            }
            if !proxy_command.is_empty() {
                proxy.commands = proxy_command.join("\n");
            }
            proxy.validate()?;
            proxy_secret(session, FtpProxy::SECRET, !proxy.user.is_empty(), server.stdin)?;
            session.store.set_setting(connection::FTP_PROXY, &proxy)?;
            return config(session, Config::Show);
        }
        Config::Data { directory } => {
            // The copy must not miss changes that are still in the journal file.
            session.store.checkpoint()?;
            let moved = session.data.relocate(&install_dir()?, &std::path::absolute(directory)?)?;
            let (old, new) = (session.data.root().display(), moved.root().display());
            console.result(&json!({"data": new.to_string(), "previous": old.to_string()}), || {
                t!("cli.data_moved", new, old)
            });
        }
    }
    Ok(0)
}

pub async fn update(session: &Session, install: bool) -> Result<i32> {
    let console = &session.console;
    let network = Network::load(&session.store, &session.vault())?;
    let updater = Updater::of_this_program()?.through(network);
    let current = updater.current().clone();
    let progress = |done: u64, total: u64| console.progress(&format!("{} / {}", size(done), size(total)));
    let found = if install { updater.download(&session.cancel, progress).await? } else { updater.check().await? };
    let installed = install && found.is_some();
    if installed {
        console.progress("");
        updater.install()?;
    }
    let version = found.as_ref().map(|r| r.version.to_string());
    let notes = found.as_ref().map(|r| r.notes());
    let json = json!({"current": current.to_string(), "newer": version, "notes": notes, "installed": installed});
    console.result(&json, || match &version {
        None => t!("app.update_current"),
        Some(version) if installed => t!("cli.update_installed", version),
        Some(version) => format!("{}\n{}", t!("app.update_found", version), printable(notes.unwrap_or_default())),
    });
    Ok(0)
}

pub async fn jobs(session: &Session, action: Jobs) -> Result<i32> {
    let mut all: Vec<(String, Transfer)> = Vec::new();
    for owner in session.store.transfer_owners()? {
        all.extend(
            session.store.transfers(&owner)?.into_iter().filter(|t| !t.state.is_finished()).map(|t| (owner.clone(), t)),
        );
    }
    match action {
        Jobs::List => {
            let json: Vec<_> = all
                .iter()
                .map(|(owner, t)| {
                    json!({"job": t.job, "queue": owner, "source": t.source, "target": t.target, "state": t.state, "size": t.size,
                        "offset": t.offset, "error": t.error.as_ref().map(ToString::to_string)})
                })
                .collect();
            let row = |(_, t): &(String, Transfer)| {
                let error = t.error.as_ref().map(ToString::to_string).unwrap_or_default();
                vec![
                    t.job.to_string(),
                    t.state.label(),
                    t.target.path.clone(),
                    format!("{} / {}", size(t.offset), size(t.size)),
                    error,
                ]
            };
            session.console.result(&json.into(), || table(&all.iter().map(row).collect::<Vec<_>>()));
        }
        Jobs::Discard { job } => {
            all.retain(|(_, t)| t.job == job);
            let owner =
                all.first().map(|(owner, _)| owner.clone()).ok_or_else(|| Error::NotFound(job.to_string().into()))?;
            for id in all.iter().filter_map(|(_, t)| t.target.profile).collect::<std::collections::BTreeSet<_>>() {
                session.connect(&session.store.profile(id)?).await?;
            }
            let own = session.queue_named(&owner)?;
            let mut count = 0;
            for (_, mut t) in all {
                // The part file goes first, so a failure keeps the entry.
                plikret_net::engine::discard(&session.hub, &mut t).await?;
                t.state = TransferState::Cancelled;
                own.queue.cancel(&[t.id])?;
                count += 1;
            }
            own.queue.clear_finished()?;
            session.console.result(&json!({"job": job, "discarded": count}), || t!("cli.discarded", count));
        }
    }
    Ok(0)
}

pub fn history(session: &Session, query: &str, limit: usize) -> Result<i32> {
    let events = session.store.events(query, limit)?;
    let row = |e: &Event| {
        let time = e.time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M:%S").to_string();
        vec![time, e.operation.label(), e.outcome.label(), size(e.size), e.path.clone(), e.detail.to_string()]
    };
    session.console.result(&serde_json::to_value(&events)?, || table(&events.iter().map(row).collect::<Vec<_>>()));
    Ok(0)
}
