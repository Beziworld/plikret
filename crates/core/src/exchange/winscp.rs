//! WinSCP INI configuration.

use std::collections::BTreeMap;
use std::fmt::Write;

use uuid::Uuid;
use zeroize::Zeroizing;

use super::{Export, Import, ImportItem};
use crate::connection::FtpMode;
use crate::model::{Auth, Profile, Protocol};
use crate::{Error, Result};

const MAGIC: u8 = 0xA3;
const FLAG: u8 = 0xFF;
const PADDED_LENGTH: usize = 50;

pub fn import(text: &str, passwords: bool) -> Result<Import> {
    let mut sections: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    let mut master = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            sections.push((name.to_owned(), BTreeMap::new()));
        } else if let (Some((key, value)), Some((section, values))) = (line.split_once('='), sections.last_mut()) {
            master |= section == "Configuration\\Security" && key == "UseMasterPassword" && value == "1";
            values.insert(key.to_owned(), value.to_owned());
        }
    }
    let mut out = Import::default();
    for (section, values) in &sections {
        let Some(name) = section.strip_prefix("Sessions\\") else { continue };
        let name = unescape(name);
        if name == "Default Settings" {
            continue;
        }
        match session(&name, values, passwords, master) {
            Ok(item) => out.items.push(item),
            Err(e) => out.skipped.push((name, e.message())),
        }
    }
    if out.items.is_empty() && out.skipped.is_empty() {
        return Err(Error::invalid(msg!("import.not_winscp")));
    }
    Ok(out)
}

fn session(name: &str, values: &BTreeMap<String, String>, passwords: bool, master: bool) -> Result<ImportItem> {
    let get = |key: &str| values.get(key).map(|v| unescape(v)).filter(|v| !v.is_empty());
    let number = |key: &str| values.get(key).and_then(|v| v.parse::<u32>().ok());
    let mut notes = Vec::new();
    let protocol = match (number("FSProtocol").unwrap_or(1), number("Ftps").unwrap_or(0)) {
        (0, _) => {
            notes.push(msg!("import.scp_to_sftp"));
            Protocol::Sftp
        }
        (1 | 2, _) => Protocol::Sftp,
        (5, 1) => Protocol::FtpsImplicit,
        (5, 0) => {
            notes.push(msg!("import.ftp_to_ftps"));
            Protocol::Ftps
        }
        (5, _) => Protocol::Ftps,
        (6, _) => Protocol::WebDav,
        (7, _) => Protocol::S3,
        (other, _) => return Err(Error::Unsupported(msg!("import.winscp_protocol", number = other))),
    };
    let (folder, title) = name.rsplit_once('/').unwrap_or(("", name));
    let mut p = Profile::new(title, protocol, get("HostName").unwrap_or_default());
    folder.clone_into(&mut p.folder);
    p.port = number("PortNumber").and_then(|v| u16::try_from(v).ok()).filter(|v| *v > 0).unwrap_or(match protocol {
        // The port is omitted when it equals the WinSCP default of 22.
        Protocol::Sftp => 22,
        other => other.default_port(),
    });
    p.user = get("UserName").unwrap_or_default();
    p.local_root = get("LocalDirectory").unwrap_or_default();
    p.remote_root = get("RemoteDirectory").unwrap_or_default();
    if protocol == Protocol::S3 {
        let path = p.remote_root.trim_matches('/').to_owned();
        let (bucket, rest) = path.split_once('/').unwrap_or((&path, ""));
        bucket.clone_into(&mut p.s3.bucket);
        p.remote_root = format!("/{rest}");
        if let Some(region) = get("S3DefaultRegion") {
            p.s3.region = region;
        }
    }
    if let Some(path) = get("PublicKeyFile") {
        p.auth = Auth::Key { path };
    }
    p.ftp_mode = match number("FtpPasvMode") {
        Some(0) => FtpMode::Active,
        Some(1) => FtpMode::Passive,
        _ => FtpMode::Default,
    };
    if number("ProxyMethod").is_some_and(|m| m > 0) {
        notes.push(msg!("import.skipped_field", name = "ProxyMethod"));
    }
    if number("Tunnel") == Some(1) {
        notes.push(msg!("import.tunnel"));
    }
    for key in ["PostLoginCommands", "ProxyTelnetCommand", "Shell"] {
        if get(key).is_some() {
            notes.push(msg!("import.skipped_command", name = key));
        }
    }
    let encrypted = get("Password").or_else(|| get("PasswordPlain"));
    let mut item = ImportItem::new(p);
    if let Some(text) = encrypted {
        if master {
            notes.push(msg!("import.winscp_master"));
        } else {
            item.has_password = true;
            if passwords {
                let key = format!("{}{}", item.profile.user, item.profile.host);
                match reveal(&text, &key) {
                    Some(password) => item.password = Some(password),
                    None => notes.push(msg!("import.unreadable_password")),
                }
            }
        }
    }
    item.notes = notes;
    Ok(item)
}

pub fn export(profiles: &[Profile], passwords: &BTreeMap<Uuid, Zeroizing<String>>) -> Result<Export> {
    let mut out = Zeroizing::new(String::with_capacity(4096 + profiles.len() * 4096));
    let mut report = Vec::new();
    for p in profiles {
        let (fs, ftps) = match p.protocol {
            Protocol::Sftp => (2, 0),
            Protocol::Ftp => (5, 0),
            Protocol::FtpsImplicit => (5, 1),
            Protocol::Ftps => (5, 3),
            Protocol::WebDav => (6, 1),
            Protocol::S3 => (7, 1),
        };
        let name = if p.folder.is_empty() { p.name.clone() } else { format!("{}/{}", p.folder, p.name) };
        let _ = writeln!(out, "[Sessions\\{}]\r", escape(&name));
        let mut line = |key: &str, value: &str| {
            if !value.is_empty() {
                let _ = writeln!(out, "{key}={}\r", escape(value));
            }
        };
        line("HostName", &p.host);
        line("PortNumber", &p.port.to_string());
        line("UserName", &p.user);
        line("FSProtocol", &fs.to_string());
        line("Ftps", &ftps.to_string());
        match p.ftp_mode {
            FtpMode::Default => {}
            FtpMode::Active => line("FtpPasvMode", "0"),
            FtpMode::Passive => line("FtpPasvMode", "1"),
        }
        line("LocalDirectory", &p.local_root);
        if p.protocol == Protocol::S3 {
            line("RemoteDirectory", &format!("/{}/{}", p.s3.bucket, p.remote_root.trim_matches('/')));
            line("S3DefaultRegion", &p.s3.region);
        } else {
            line("RemoteDirectory", &p.remote_root);
        }
        if let Auth::Key { path } = &p.auth {
            line("PublicKeyFile", path);
            if !path.to_lowercase().ends_with(".ppk") {
                report.push((p.name.clone(), msg!("export.ppk")));
            }
        }
        if let Some(password) = passwords.get(&p.id) {
            line("Password", &conceal(password, &format!("{}{}", p.user, p.host))?);
        }
        out.push_str("\r\n");
        if p.jump.is_some() {
            report.push((p.name.clone(), msg!("export.winscp_jump")));
        }
    }
    Ok(Export { content: Zeroizing::new(out.as_bytes().to_vec()), report })
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    if !text.is_ascii() {
        // This prefix tells WinSCP that the value is UTF-8.
        out.push_str("%EF%BB%BF");
    }
    for byte in text.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' | b'@' => out.push(char::from(byte)),
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let code = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(code.unwrap_or(bytes[i]));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).trim_start_matches('\u{feff}').to_owned()
}

/// Reverses the obfuscation WinSCP applies to stored passwords.
fn reveal(text: &str, key: &str) -> Option<Zeroizing<String>> {
    let raw = Zeroizing::new(hex::decode(text).ok()?);
    let mut bytes = raw.iter().map(|b| !(b ^ MAGIC));
    let flag = bytes.next()?;
    let length = if flag == FLAG {
        match bytes.next()? {
            0 => usize::from(bytes.next()?),
            2 => usize::from(bytes.next()?) << 8 | usize::from(bytes.next()?),
            _ => return None,
        }
    } else {
        usize::from(flag)
    };
    let shift = usize::from(bytes.next()?);
    let clear = Zeroizing::new(bytes.skip(shift).take(length).collect::<Vec<u8>>());
    if clear.len() != length {
        return None;
    }
    let clear = std::str::from_utf8(&clear).ok()?;
    let password = if flag == FLAG { clear.strip_prefix(key)? } else { clear };
    Some(Zeroizing::new(password.to_owned()))
}

/// Obfuscation compatible with WinSCP; it offers no confidentiality.
fn conceal(password: &str, key: &str) -> Result<String> {
    let clear = Zeroizing::new([key.as_bytes(), password.as_bytes()].concat());
    let mut noise = [0u8; PADDED_LENGTH + 1];
    getrandom::fill(&mut noise).map_err(|e| Error::invalid(e.to_string()))?;
    let room = PADDED_LENGTH.saturating_sub(clear.len());
    let shift = if room > 0 { usize::from(noise[PADDED_LENGTH]) % room } else { 0 };
    let mut plain = Zeroizing::new(Vec::with_capacity(clear.len() + PADDED_LENGTH + 8));
    plain.push(FLAG);
    match u8::try_from(clear.len()) {
        Ok(length) => plain.extend([0, length]),
        Err(_) => {
            let length = u16::try_from(clear.len()).map_err(|_| Error::invalid(msg!("export.long_password")))?;
            plain.push(2);
            plain.extend(length.to_be_bytes());
        }
    }
    plain.push(shift as u8);
    plain.extend(&noise[..shift]);
    plain.extend(clear.iter());
    plain.extend(&noise[shift..room]);
    Ok(plain.iter().map(|b| format!("{:02X}", !b ^ MAGIC)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_of_any_length_round_trip() {
        for password in ["", "a", "zażółć gęślą jaźń", &"x".repeat(49), &"y".repeat(400)] {
            let text = conceal(password, "userhost").unwrap();
            assert_eq!(reveal(&text, "userhost").unwrap().as_str(), password);
            assert!(reveal(&text, "inny").is_none());
        }
        assert!(reveal("A35C", "k").is_none());
        assert!(reveal("zz", "k").is_none());
    }

    #[test]
    fn commands_and_master_password_are_reported() {
        let ini = "[Configuration\\Security]\r\nUseMasterPassword=1\r\n[Sessions\\Default%20Settings]\r\nHostName=x\r\n\
                   [Sessions\\Klient/Mój%20serwer]\r\nHostName=h\r\nFSProtocol=5\r\nPassword=AA\r\nPostLoginCommands=rm%20-rf\r\n";
        let out = import(ini, true).unwrap();
        assert_eq!(out.items.len(), 1);
        let item = &out.items[0];
        assert_eq!(
            (item.profile.folder.as_str(), item.profile.name.as_str(), item.profile.port),
            ("Klient", "Mój serwer", 21)
        );
        assert!(item.password.is_none() && item.notes.len() == 3, "{:?}", item.notes);
    }
}
