//! FileZilla `sitemanager.xml`.

use std::collections::BTreeMap;
use std::fmt::Write;

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{Export, Import, ImportItem};
use crate::connection::FtpMode;
use crate::model::{Auth, Profile, Protocol};
use crate::xml::{Node, escape};
use crate::{Error, Result};

/// Elements that are either mapped or carry no connection information.
const KNOWN: &[&str] = &[
    "PasvMode",
    "BypassProxy",
    "Host",
    "Port",
    "Protocol",
    "Type",
    "User",
    "Pass",
    "Keyfile",
    "Logontype",
    "EncodingType",
    "CustomEncoding",
    "Name",
    "Comments",
    "Colour",
    "LocalDir",
    "RemoteDir",
    "MaximumMultipleConnections",
    "TimezoneOffset",
    "SyncBrowsing",
    "DirectoryComparison",
    "Parameter",
];

pub fn import(data: &[u8], passwords: bool) -> Result<Import> {
    let root = Node::parse(data)?;
    let servers = root
        .child("Servers")
        .filter(|_| root.name == "FileZilla3")
        .ok_or_else(|| Error::invalid(msg!("import.not_filezilla")))?;
    let mut out = Import::default();
    walk(servers, "", passwords, &mut out);
    Ok(out)
}

fn walk(node: &Node, folder: &str, passwords: bool, out: &mut Import) {
    for child in &node.children {
        match child.name.as_str() {
            "Folder" => {
                let name = child.text.trim().replace('/', "-");
                let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                walk(child, &path, passwords, out);
            }
            "Server" => match server(child, folder, passwords) {
                Ok(item) => out.items.push(item),
                Err(e) => out.skipped.push((title(child), e.message())),
            },
            _ => {}
        }
    }
}

fn title(node: &Node) -> String {
    let own = node.text.trim();
    node.value("Name")
        .or((!own.is_empty()).then_some(own))
        .or(node.value("Host"))
        .map_or_else(|| t!("import.no_name"), str::to_owned)
}

fn server(node: &Node, folder: &str, passwords: bool) -> Result<ImportItem> {
    let number = |name: &str| node.value(name).and_then(|v| v.parse::<u32>().ok());
    let mut notes = Vec::new();
    let protocol = match number("Protocol").unwrap_or(0) {
        0 => {
            notes.push(msg!("import.ftp_to_ftps"));
            Protocol::Ftps
        }
        1 => Protocol::Sftp,
        3 => Protocol::FtpsImplicit,
        4 => Protocol::Ftps,
        6 => {
            notes.push(msg!("import.unencrypted"));
            Protocol::Ftp
        }
        7 => Protocol::S3,
        9 => Protocol::WebDav,
        other => return Err(Error::Unsupported(msg!("import.filezilla_protocol", number = other))),
    };
    let mut p = Profile::new(title(node), protocol, node.value("Host").unwrap_or_default());
    folder.clone_into(&mut p.folder);
    if let Some(port) = number("Port").and_then(|v| u16::try_from(v).ok()).filter(|v| *v > 0) {
        p.port = port;
    }
    node.value("User").unwrap_or_default().clone_into(&mut p.user);
    node.value("Comments").unwrap_or_default().clone_into(&mut p.notes);
    node.value("LocalDir").unwrap_or_default().clone_into(&mut p.local_root);
    p.ftp_mode = match node.value("PasvMode") {
        Some("MODE_ACTIVE") => FtpMode::Active,
        Some("MODE_PASSIVE") => FtpMode::Passive,
        _ => FtpMode::Default,
    };
    p.bypass_proxy = number("BypassProxy") == Some(1);
    p.max_connections = number("MaximumMultipleConnections").and_then(|v| u8::try_from(v).ok()).filter(|v| *v > 0);
    if let Some(dir) = node.value("RemoteDir") {
        match parse_path(dir) {
            Some(path) => p.remote_root = path,
            None => notes.push(msg!("import.bad_directory")),
        }
    }
    if node.value("EncodingType") == Some("Custom") {
        p.encoding = node.value("CustomEncoding").map(str::to_owned);
    }
    for parameter in node.all("Parameter") {
        match parameter.attribute("Name") {
            Some("region") if protocol == Protocol::S3 => parameter.text.trim().clone_into(&mut p.s3.region),
            Some(name) => notes.push(msg!("import.skipped_parameter", name)),
            None => {}
        }
    }
    if protocol == Protocol::S3 {
        // FileZilla lists buckets as top-level directories.
        let path = p.remote_root.trim_matches('/').to_owned();
        let (bucket, rest) = path.split_once('/').unwrap_or((&path, ""));
        if bucket.is_empty() {
            return Err(Error::invalid(msg!("import.no_bucket")));
        }
        bucket.clone_into(&mut p.s3.bucket);
        p.remote_root = format!("/{rest}");
    }
    p.auth = match number("Logontype").unwrap_or(1) {
        0 => Auth::Anonymous,
        1 => Auth::Password,
        2 => Auth::Ask,
        3 => Auth::Interactive,
        5 => Auth::Key { path: node.value("Keyfile").unwrap_or_default().to_owned() },
        other => {
            notes.push(msg!("import.logon_changed", number = other));
            Auth::Ask
        }
    };
    for child in &node.children {
        if !KNOWN.contains(&child.name.as_str()) && !(child.text.trim().is_empty() && child.children.is_empty()) {
            notes.push(msg!("import.skipped_field", name = child.name));
        }
    }

    let mut item = ImportItem::new(p);
    if let Some(pass) = node.child("Pass").filter(|n| !n.text.trim().is_empty()) {
        match pass.attribute("encoding") {
            Some("base64") | None => {
                item.has_password = true;
                if passwords {
                    match decode_password(pass) {
                        Some(password) => item.password = Some(password),
                        None => notes.push(msg!("import.unreadable_password")),
                    }
                }
            }
            Some(_) => notes.push(msg!("import.filezilla_master")),
        }
    }
    item.notes = notes;
    Ok(item)
}

fn decode_password(node: &Node) -> Option<Zeroizing<String>> {
    if node.attribute("encoding").is_none() {
        return Some(Zeroizing::new(node.text.clone()));
    }
    String::from_utf8(B64.decode(node.text.trim()).ok()?).ok().map(Zeroizing::new)
}

/// Decodes a path stored as `type prefix-length [length name]...`.
///
/// Lengths count UTF-16 units, as written on Windows.
fn parse_path(text: &str) -> Option<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut position = 0;
    let number = |position: &mut usize| -> Option<usize> {
        let start = *position;
        while units.get(*position).is_some_and(|u| (48..58).contains(u)) {
            *position += 1;
        }
        let value = String::from_utf16(units.get(start..*position)?).ok()?.parse().ok();
        *position += 1;
        value
    };
    let _kind = number(&mut position)?;
    if number(&mut position)? != 0 {
        return None;
    }
    let mut path = String::new();
    while position < units.len() {
        let length = number(&mut position)?;
        let end = position.checked_add(length)?;
        path.push('/');
        path.push_str(&String::from_utf16(units.get(position..end)?).ok()?);
        position = end + 1;
    }
    crate::path::normalize(&path).ok()
}

fn format_path(path: &str) -> String {
    let mut out = String::from("1 0");
    for part in path.split('/').filter(|p| !p.is_empty()) {
        let _ = write!(out, " {} {part}", part.encode_utf16().count());
    }
    out
}

#[derive(Default)]
struct Folder<'a> {
    folders: BTreeMap<&'a str, Folder<'a>>,
    profiles: Vec<&'a Profile>,
}

pub fn export(profiles: &[Profile], passwords: &BTreeMap<Uuid, Zeroizing<String>>) -> Export {
    let mut root = Folder::default();
    let mut report = Vec::new();
    for p in profiles {
        let mut folder = &mut root;
        for part in p.folder.split('/').filter(|s| !s.is_empty()) {
            folder = folder.folders.entry(part).or_default();
        }
        folder.profiles.push(p);
        if p.jump.is_some() {
            report.push((p.name.clone(), msg!("export.filezilla_jump")));
        }
        if p.auth == Auth::Agent {
            report.push((p.name.clone(), msg!("export.agent")));
        }
    }
    // Pre-allocation avoids leaving copies of passwords in freed buffers.
    let mut out = Zeroizing::new(String::with_capacity(4096 + profiles.len() * 4096));
    out.push_str(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<FileZilla3 version=\"3.66.0\" platform=\"windows\">\n<Servers>\n",
    );
    write_folder(&mut out, &root, passwords);
    out.push_str("</Servers>\n</FileZilla3>\n");
    Export { content: Zeroizing::new(out.as_bytes().to_vec()), report }
}

fn write_folder(out: &mut String, folder: &Folder<'_>, passwords: &BTreeMap<Uuid, Zeroizing<String>>) {
    for (name, child) in &folder.folders {
        let _ = writeln!(out, "<Folder expanded=\"1\">{}", escape(name));
        write_folder(out, child, passwords);
        out.push_str("</Folder>\n");
    }
    for p in &folder.profiles {
        write_server(out, p, passwords.get(&p.id));
    }
}

fn write_server(out: &mut String, p: &Profile, password: Option<&Zeroizing<String>>) {
    let protocol = match p.protocol {
        Protocol::Sftp => 1,
        Protocol::FtpsImplicit => 3,
        Protocol::Ftps => 4,
        Protocol::Ftp => 6,
        Protocol::S3 => 7,
        Protocol::WebDav => 9,
    };
    let logon = match &p.auth {
        Auth::Anonymous => 0,
        Auth::Password if password.is_some() => 1,
        Auth::Password | Auth::Ask => 2,
        Auth::Interactive | Auth::Agent => 3,
        Auth::Key { .. } => 5,
    };
    out.push_str("<Server>\n");
    let mut tag = |name: &str, value: &str| {
        let _ = writeln!(out, "<{name}>{}</{name}>", escape(value));
    };
    tag("Host", &p.host);
    tag("Port", &p.port.to_string());
    tag("Protocol", &protocol.to_string());
    tag("Type", "0");
    if !p.user.is_empty() {
        tag("User", &p.user);
    }
    if let Auth::Key { path } = &p.auth {
        tag("Keyfile", path);
    }
    tag("Logontype", &logon.to_string());
    let mode = match p.ftp_mode {
        FtpMode::Default => "MODE_DEFAULT",
        FtpMode::Active => "MODE_ACTIVE",
        FtpMode::Passive => "MODE_PASSIVE",
    };
    tag("PasvMode", mode);
    tag("MaximumMultipleConnections", &p.max_connections.unwrap_or(0).to_string());
    match &p.encoding {
        Some(encoding) => {
            tag("EncodingType", "Custom");
            tag("CustomEncoding", encoding);
        }
        None => tag("EncodingType", "Auto"),
    }
    tag("BypassProxy", if p.bypass_proxy { "1" } else { "0" });
    tag("Name", &p.name);
    tag("Comments", &p.notes);
    tag("LocalDir", &p.local_root);
    let remote = match p.protocol {
        Protocol::S3 => format!("/{}/{}", p.s3.bucket, p.remote_root.trim_matches('/')),
        _ => p.remote_root.clone(),
    };
    if !remote.is_empty() {
        tag("RemoteDir", &format_path(&remote));
    }
    tag("SyncBrowsing", "0");
    tag("DirectoryComparison", "0");
    if p.protocol == Protocol::S3 {
        let _ = writeln!(out, "<Parameter Name=\"region\">{}</Parameter>", escape(&p.s3.region));
    }
    if let (Some(password), 1) = (password, logon) {
        let encoded = Zeroizing::new(B64.encode(password.as_bytes()));
        let _ = writeln!(out, "<Pass encoding=\"base64\">{}</Pass>", encoded.as_str());
    }
    out.push_str("</Server>\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    const SITES: &str = r#"<?xml version="1.0"?><FileZilla3 version="3.72.1" platform="windows"><Servers>
<Folder expanded="1">Klient A&#x0A;<Folder expanded="0">WWW<Server><Host>a.example</Host><Port>21</Port><Protocol>0</Protocol>
<Type>0</Type><User>u</User><Pass encoding="base64">aGFzxYJv</Pass><Logontype>1</Logontype><PasvMode>MODE_PASSIVE</PasvMode>
<EncodingType>Auto</EncodingType><BypassProxy>0</BypassProxy><Name>Strona</Name><RemoteDir>1 0 3 var 7 www a b</RemoteDir>
<Bookmark><Name>x</Name></Bookmark></Server></Folder></Folder>
<Server><Host>b.example</Host><Port>22</Port><Protocol>1</Protocol><User>u</User><Pass encoding="crypt" pubkey="zz">AAAA</Pass><Logontype>1</Logontype><Name>Chroniona</Name></Server>
<Server><Host>c.example</Host><Port>443</Port><Protocol>14</Protocol><Name>Dysk</Name></Server>
</Servers></FileZilla3>"#;

    #[test]
    fn maps_folders_and_reports_what_is_lost() {
        let out = import(SITES.as_bytes(), true).unwrap();
        let a = &out.items[0];
        assert_eq!((a.profile.folder.as_str(), a.profile.protocol), ("Klient A/WWW", Protocol::Ftps));
        assert_eq!(a.profile.remote_root, "/var/www a b");
        assert_eq!(a.password.as_ref().unwrap().as_str(), "hasło");
        assert_eq!((a.profile.ftp_mode, a.profile.bypass_proxy), (FtpMode::Passive, false));
        assert!(a.notes.iter().any(|n| n.to_string().contains("Bookmark")));
        let b = &out.items[1];
        assert!(b.password.is_none() && !b.has_password && b.notes.iter().any(|n| n.to_string().contains("główne")));
        assert_eq!(out.skipped[0].0, "Dysk");
    }

    #[test]
    fn path_encoding_counts_utf16_units() {
        for path in ["/", "/srv/www", "/a b/zażółć/😀 x"] {
            assert_eq!(parse_path(&format_path(path)).as_deref(), Some(path));
        }
        assert_eq!(format_path("/😀"), "1 0 2 😀");
        for bad in ["", "1", "1 0 99 a", "1 0 -1 a", "1 3 C:\\ 1 a"] {
            assert_eq!(parse_path(bad), None, "{bad}");
        }
    }
}
