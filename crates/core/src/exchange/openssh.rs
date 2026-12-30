//! Selected fields of the OpenSSH client configuration.

use std::collections::BTreeMap;
use std::fmt::Write;

use zeroize::Zeroizing;

use super::{Export, Import, ImportItem, single_line};
use crate::model::{Auth, Profile, Protocol};
use crate::{Error, Result};

pub fn import(text: &str) -> Result<Import> {
    let mut out = Import::default();
    let mut hosts: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    // `None` marks the global part before the first section.
    let mut section: Option<bool> = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (key, value) = line.split_once(|c: char| c.is_whitespace() || c == '=').unwrap_or((line, ""));
        let value = value.trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim();
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                let aliases = words(value);
                let alias = aliases.iter().find(|a| !a.contains(['*', '?', '!']));
                section = Some(alias.is_some());
                match alias {
                    Some(alias) => hosts.push((alias.clone(), BTreeMap::new())),
                    None => out.skipped.push((value.to_owned(), msg!("import.host_pattern"))),
                }
            }
            "match" | "include" => {
                if key.eq_ignore_ascii_case("match") {
                    section = Some(false);
                }
                out.skipped.push((line.to_owned(), msg!("import.directive")));
            }
            key if section == Some(true) => {
                if let Some((_, values)) = hosts.last_mut() {
                    // OpenSSH uses the first value of a repeated option.
                    values.entry(key.to_owned()).or_insert_with(|| value.to_owned());
                }
            }
            _ if section.is_none() => out.skipped.push((key.to_owned(), msg!("import.global"))),
            _ => {}
        }
    }
    if hosts.is_empty() {
        return Err(Error::invalid(msg!("import.not_openssh")));
    }
    let mut jumps = Vec::new();
    for (alias, values) in hosts {
        let get = |key: &str| values.get(key).and_then(|v| words(v).into_iter().next());
        let mut p = Profile::new(&alias, Protocol::Sftp, get("hostname").unwrap_or_else(|| alias.clone()));
        p.user = get("user").unwrap_or_default();
        p.port = get("port").and_then(|v| v.parse().ok()).unwrap_or(22);
        p.auth = match get("identityfile") {
            Some(path) => Auth::Key { path: expand_home(&path) },
            None => Auth::Agent,
        };
        let mut item = ImportItem::new(p);
        for key in values.keys() {
            match key.as_str() {
                "hostname" | "user" | "port" | "identityfile" => {}
                "proxyjump" => jumps.push((out.items.len(), values[key].clone())),
                "proxycommand" | "localcommand" | "remotecommand" | "knownhostscommand" => {
                    item.notes.push(msg!("import.skipped_command", name = key));
                }
                other => item.notes.push(msg!("import.skipped_field", name = other)),
            }
        }
        out.items.push(item);
    }
    for (index, jump) in jumps {
        let id = out.items.iter().find(|i| i.profile.name == jump).map(|i| i.profile.id);
        match id {
            Some(id) => out.items[index].profile.jump = Some(id),
            None if jump.eq_ignore_ascii_case("none") => {}
            None => out.items[index].notes.push(msg!("import.missing_jump", name = jump)),
        }
    }
    Ok(out)
}

fn words(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = value.trim();
    while !rest.is_empty() {
        let (word, tail) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
        };
        out.push(word.to_owned());
        rest = tail.trim_start();
    }
    out
}

fn expand_home(path: &str) -> String {
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"));
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Ok(home)) => format!("{home}/{rest}"),
        _ => path.to_owned(),
    }
}

pub fn export(profiles: &[Profile]) -> Export {
    let mut report = Vec::new();
    let mut aliases: BTreeMap<_, String> = BTreeMap::new();
    for p in profiles {
        if p.protocol != Protocol::Sftp {
            report.push((p.name.clone(), msg!("export.openssh_protocol", name = p.protocol.label())));
            continue;
        }
        let base: String =
            p.name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '-' }).collect();
        let mut alias = base.clone();
        let mut n = 2;
        while aliases.values().any(|a| *a == alias) {
            alias = format!("{base}-{n}");
            n += 1;
        }
        aliases.insert(p.id, alias);
    }
    let mut out = String::new();
    for p in profiles {
        let Some(alias) = aliases.get(&p.id) else { continue };
        let _ = writeln!(out, "Host {alias}\n    HostName {}\n    Port {}", single_line(&p.host), p.port);
        if !p.user.is_empty() {
            let _ = writeln!(out, "    User \"{}\"", single_line(&p.user).replace('"', ""));
        }
        if let Auth::Key { path } = &p.auth {
            let _ = writeln!(out, "    IdentityFile \"{}\"", single_line(path).replace('"', ""));
        }
        match p.jump.map(|j| aliases.get(&j)) {
            Some(Some(jump)) => {
                let _ = writeln!(out, "    ProxyJump {jump}");
            }
            Some(None) => report.push((p.name.clone(), msg!("export.jump_missing"))),
            None => {}
        }
        if !p.remote_root.is_empty() {
            report.push((p.name.clone(), msg!("export.openssh_directory")));
        }
        out.push('\n');
    }
    Export { content: Zeroizing::new(out.into_bytes()), report }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executable_directives_are_dropped() {
        let text = "Compression yes\nHost *\n  User x\nHost bastion\n  HostName b.example\nHost sklep alias\n  HostName=s.example\n\
                    Port 2222\n  ProxyJump bastion\n  ProxyCommand calc.exe\nMatch exec \"calc.exe\"\n  User zly\n";
        let out = import(text).unwrap();
        assert_eq!(out.items.len(), 2);
        let s = &out.items[1];
        assert_eq!((s.profile.host.as_str(), s.profile.port, s.profile.user.as_str()), ("s.example", 2222, ""));
        assert_eq!(s.profile.jump, Some(out.items[0].profile.id));
        assert!(s.notes.iter().any(|n| n.to_string().contains("proxycommand")));
        assert_eq!(out.skipped.len(), 3);
    }
}
