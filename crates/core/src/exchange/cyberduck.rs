//! Cyberduck `.duck` bookmarks (XML property lists).

use super::{Import, ImportItem};
use crate::model::{Auth, Profile, Protocol};
use crate::xml::Node;
use crate::{Error, Result};

const KNOWN: &[&str] = &[
    "Protocol",
    "Provider",
    "Nickname",
    "UUID",
    "Hostname",
    "Port",
    "Username",
    "Path",
    "Comment",
    "Labels",
    "Private Key File",
    "Private Key File Dictionary",
    "Local Folder",
    "Access Timestamp",
];

pub fn import(data: &[u8]) -> Result<Import> {
    let root = Node::parse(data)?;
    let dict = root.child("dict").ok_or_else(|| Error::invalid(msg!("import.not_cyberduck")))?;
    let entry = |key: &str| pairs(dict).find(|(k, _)| *k == key).map(|(_, v)| v);
    let text = |key: &str| entry(key).map(|v| v.text.trim().to_owned()).unwrap_or_default();
    let mut out = Import::default();
    let mut notes = Vec::new();
    let kind = text("Protocol");
    let protocol = match kind.as_str() {
        "sftp" => Protocol::Sftp,
        "ftp" => {
            notes.push(msg!("import.ftp_to_ftps"));
            Protocol::Ftps
        }
        "ftps" => Protocol::Ftps,
        "davs" => Protocol::WebDav,
        "s3" => Protocol::S3,
        other => {
            out.skipped.push((text("Nickname"), msg!("import.unknown_protocol", name = other)));
            return Ok(out);
        }
    };
    let host = text("Hostname");
    let name = Some(text("Nickname")).filter(|n| !n.is_empty()).unwrap_or_else(|| host.clone());
    let mut p = Profile::new(name, protocol, host);
    if let Ok(port) = text("Port").parse() {
        p.port = port;
    }
    p.user = text("Username");
    p.remote_root = text("Path");
    p.notes = text("Comment");
    p.tags = entry("Labels").map(|l| l.all("string").map(|s| s.text.trim().to_owned()).collect()).unwrap_or_default();
    if protocol == Protocol::S3 {
        let path = p.remote_root.trim_matches('/').to_owned();
        let (bucket, rest) = path.split_once('/').unwrap_or((&path, ""));
        bucket.clone_into(&mut p.s3.bucket);
        p.remote_root = format!("/{rest}");
    }
    let key = entry("Private Key File Dictionary")
        .and_then(|d| pairs(d).find(|(k, _)| *k == "Path").map(|(_, v)| v.text.trim().to_owned()))
        .or_else(|| Some(text("Private Key File")).filter(|k| !k.is_empty()));
    if let Some(path) = key {
        p.auth = Auth::Key { path };
    }
    notes.extend(pairs(dict).filter(|(k, _)| !KNOWN.contains(k)).map(|(k, _)| msg!("import.skipped_field", name = k)));
    let mut item = ImportItem::new(p);
    item.notes = notes;
    out.items.push(item);
    Ok(out)
}

/// Iterates over alternating `key` and value elements.
fn pairs(dict: &Node) -> impl Iterator<Item = (&str, &Node)> {
    dict.children.windows(2).filter(|w| w[0].name == "key").map(|w| (w[0].text.trim(), &w[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_bookmark() {
        let duck = r#"<?xml version="1.0"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://x"><plist version="1.0"><dict>
<key>Protocol</key><string>sftp</string><key>Nickname</key><string>Sklep</string><key>Hostname</key><string>s.example</string>
<key>Port</key><string>2222</string><key>Path</key><string>/srv</string><key>Labels</key><array><string>klient</string></array>
<key>Private Key File Dictionary</key><dict><key>Path</key><string>~/.ssh/id</string></dict><key>FTP Connect Mode</key><string>x</string>
</dict></plist>"#;
        let out = import(duck.as_bytes()).unwrap();
        let i = &out.items[0];
        assert_eq!((i.profile.port, i.profile.remote_root.as_str(), i.profile.tags.len()), (2222, "/srv", 1));
        assert_eq!(i.profile.auth, Auth::Key { path: "~/.ssh/id".into() });
        assert_eq!(i.notes, [msg!("import.skipped_field", name = "FTP Connect Mode")]);
    }
}
