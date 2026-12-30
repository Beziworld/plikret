//! Import and export of connection profiles.
//!
//! Parsers never open connections and never execute anything found in a file.
//! Stored passwords are decoded only when the caller has explicit consent.

mod cyberduck;
mod filezilla;
mod native;
mod openssh;
mod winscp;

use std::collections::{BTreeMap, HashSet};

use uuid::Uuid;
use zeroize::Zeroizing;

use crate::i18n::Message;
use crate::model::Profile;
use crate::store::Store;
use crate::vault::Vault;
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    FileZilla,
    WinScp,
    OpenSsh,
    Cyberduck,
    Plikret,
}

impl Format {
    pub const EXPORTS: [Self; 4] = [Self::FileZilla, Self::WinScp, Self::OpenSsh, Self::Plikret];

    pub fn label(self) -> &'static str {
        match self {
            Self::FileZilla => "FileZilla (XML)",
            Self::WinScp => "WinSCP (INI)",
            Self::OpenSsh => "OpenSSH (config)",
            Self::Cyberduck => "Cyberduck (.duck)",
            Self::Plikret => "Plikret (JSON)",
        }
    }

    pub fn default_file(self) -> &'static str {
        match self {
            Self::FileZilla => "sitemanager.xml",
            Self::WinScp => "WinSCP.ini",
            Self::OpenSsh => "config",
            Self::Cyberduck => "profil.duck",
            Self::Plikret => "plikret-profile.json",
        }
    }

    pub fn can_hold_passwords(self) -> bool {
        matches!(self, Self::FileZilla | Self::WinScp)
    }

    /// Recognises the format by content, because names are unreliable.
    pub fn detect(data: &[u8]) -> Option<Self> {
        let text = decode_text(data);
        let head = text.trim_start();
        if head.starts_with('{') {
            Some(Self::Plikret)
        } else if text.contains("<FileZilla3") {
            Some(Self::FileZilla)
        } else if text.contains("<plist") {
            Some(Self::Cyberduck)
        } else if text.lines().any(|l| l.trim_start().starts_with("[Sessions\\")) {
            Some(Self::WinScp)
        } else if text.lines().any(|l| l.trim().to_ascii_lowercase().starts_with("host ")) {
            Some(Self::OpenSsh)
        } else {
            None
        }
    }
}

pub struct ImportItem {
    pub profile: Profile,
    pub has_password: bool,
    pub password: Option<Zeroizing<String>>,
    /// Fields that were changed or could not be represented.
    pub notes: Vec<Message>,
    pub duplicate: bool,
}

#[derive(Default)]
pub struct Import {
    pub items: Vec<ImportItem>,
    /// Entries that were not imported, with the reason.
    pub skipped: Vec<(String, Message)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub added: usize,
    pub duplicates: usize,
    pub passwords: usize,
}

pub struct Export {
    pub content: Zeroizing<Vec<u8>>,
    pub report: Vec<(String, Message)>,
}

impl Import {
    /// Parses a file. With `passwords` unset their presence is only reported.
    pub fn parse(format: Format, data: &[u8], passwords: bool) -> Result<Self> {
        let mut import = match format {
            Format::FileZilla => filezilla::import(data, passwords),
            Format::WinScp => winscp::import(&decode_text(data), passwords),
            Format::OpenSsh => openssh::import(&decode_text(data)),
            Format::Cyberduck => cyberduck::import(data),
            Format::Plikret => native::import(data),
        }?;
        let mut valid = Vec::new();
        for item in import.items.drain(..) {
            match item.profile.validate() {
                Ok(()) => valid.push(item),
                Err(e) => import.skipped.push((item.profile.name.clone(), e.message())),
            }
        }
        import.items = valid;
        Ok(import)
    }

    pub fn mark_duplicates(&mut self, existing: &[Profile]) {
        let mut seen: HashSet<_> = existing.iter().map(Profile::identity).collect();
        for item in &mut self.items {
            item.duplicate = !seen.insert(item.profile.identity());
        }
    }

    /// Stores new profiles and their passwords; on failure nothing is kept.
    pub fn apply(mut self, store: &Store, vault: &mut Vault) -> Result<Outcome> {
        self.mark_duplicates(&store.profiles()?);
        let mut outcome = Outcome::default();
        let (mut profiles, mut secrets) = (Vec::new(), Vec::new());
        let kept: HashSet<Uuid> = self.items.iter().filter(|i| !i.duplicate).map(|i| i.profile.id).collect();
        for mut item in self.items {
            if item.duplicate {
                outcome.duplicates += 1;
                continue;
            }
            // A jump host skipped as a duplicate would leave a broken reference.
            item.profile.jump = item.profile.jump.filter(|j| kept.contains(j) || store.profile(*j).is_ok());
            if let Some(password) = item.password {
                secrets.push((item.profile.secret_id(), password));
            }
            profiles.push(item.profile);
        }
        outcome.added = profiles.len();
        outcome.passwords = secrets.len();
        store.save_profiles(&profiles, || if secrets.is_empty() { Ok(()) } else { vault.put_all(&secrets) })?;
        Ok(outcome)
    }
}

/// Serialises profiles; `passwords` maps profile identifiers to secrets the
/// user agreed to include.
pub fn export(format: Format, profiles: &[Profile], passwords: &BTreeMap<Uuid, Zeroizing<String>>) -> Result<Export> {
    if !passwords.is_empty() && !format.can_hold_passwords() {
        return Err(Error::invalid(msg!("export.no_passwords", format = format.label())));
    }
    match format {
        Format::FileZilla => Ok(filezilla::export(profiles, passwords)),
        Format::WinScp => winscp::export(profiles, passwords),
        Format::OpenSsh => Ok(openssh::export(profiles)),
        Format::Plikret => native::export(profiles),
        Format::Cyberduck => Err(Error::Unsupported(msg!("export.to_cyberduck"))),
    }
}

impl ImportItem {
    fn new(profile: Profile) -> Self {
        Self { profile, has_password: false, password: None, notes: Vec::new(), duplicate: false }
    }
}

fn decode_text(data: &[u8]) -> String {
    crate::text::Document::decode(data).map(|d| d.text).unwrap_or_default()
}

/// Keeps user-provided values on a single line of a text format.
fn single_line(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Auth, Protocol};

    pub fn sample() -> Vec<Profile> {
        let mut a = Profile::new("Sklep <główny> & \"test\"", Protocol::Sftp, "sklep.example");
        a.folder = "Klient Żółty/Produkcja".into();
        a.port = 2222;
        a.user = "deploy".into();
        a.remote_root = "/srv/www/zażółć gęślą".into();
        a.local_root = "C:\\Projekty\\sklep".into();
        let mut b = Profile::new("ftp", Protocol::Ftps, "ftp.example");
        b.folder = "Klient Żółty".into();
        b.user = "jan@example".into();
        b.remote_root = "/".into();
        b.max_connections = Some(3);
        let mut c = Profile::new("klucz", Protocol::Sftp, "10.0.0.5");
        c.user = "root".into();
        c.auth = Auth::Key { path: "C:\\Klucze\\id ed25519".into() };
        vec![a, b, c]
    }

    fn passwords(list: &[Profile]) -> BTreeMap<Uuid, Zeroizing<String>> {
        list.iter()
            .filter(|p| p.auth == Auth::Password)
            .map(|p| (p.id, Zeroizing::new(format!("h@sło „{}” %&<\\", p.port))))
            .collect()
    }

    #[test]
    fn round_trip_keeps_supported_fields() {
        let list = sample();
        for format in [Format::FileZilla, Format::WinScp] {
            let secrets = passwords(&list);
            let out = export(format, &list, &secrets).unwrap();
            assert_eq!(Format::detect(&out.content), Some(format));
            let back = Import::parse(format, &out.content, true).unwrap();
            assert!(back.skipped.is_empty(), "{:?}", back.skipped);
            for original in &list {
                let item = back.items.iter().find(|i| i.profile.name == original.name).unwrap();
                assert_eq!(item.profile.identity(), original.identity(), "{format:?}");
                assert_eq!(item.profile.auth, original.auth, "{format:?}");
                assert_eq!(item.profile.local_root, original.local_root);
                assert_eq!(item.password.as_ref(), secrets.get(&original.id), "{format:?}");
            }
        }
    }

    #[test]
    fn passwords_need_consent_in_both_directions() {
        let list = sample();
        for format in [Format::FileZilla, Format::WinScp] {
            let out = export(format, &list, &passwords(&list)).unwrap();
            let back = Import::parse(format, &out.content, false).unwrap();
            assert!(back.items.iter().all(|i| i.password.is_none()));
            assert_eq!(back.items.iter().filter(|i| i.has_password).count(), 2);
            let clean = export(format, &list, &BTreeMap::new()).unwrap();
            let back = Import::parse(format, &clean.content, true).unwrap();
            assert!(back.items.iter().all(|i| !i.has_password));
        }
        assert!(export(Format::Plikret, &list, &passwords(&list)).is_err());
    }

    #[test]
    fn repeated_import_adds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::in_memory().unwrap();
        let mut vault = Vault::open(&dir.path().join("v")).unwrap();
        let out = export(Format::FileZilla, &sample(), &BTreeMap::new()).unwrap();
        let first = Import::parse(Format::FileZilla, &out.content, false).unwrap().apply(&store, &mut vault).unwrap();
        let second = Import::parse(Format::FileZilla, &out.content, false).unwrap().apply(&store, &mut vault).unwrap();
        assert_eq!((first.added, second.added, second.duplicates), (3, 0, 3));
        assert_eq!(store.profiles().unwrap().len(), 3);
    }

    #[test]
    fn native_format_restores_profiles() {
        let list = sample();
        let out = export(Format::Plikret, &list, &BTreeMap::new()).unwrap();
        let back = Import::parse(Format::Plikret, &out.content, false).unwrap();
        assert_eq!(back.items.into_iter().map(|i| i.profile).collect::<Vec<_>>(), list);
    }

    #[test]
    fn openssh_export_can_be_read_back() {
        let out = export(Format::OpenSsh, &sample(), &BTreeMap::new()).unwrap();
        let back = Import::parse(Format::OpenSsh, &out.content, false).unwrap();
        assert_eq!(back.items.len(), 2, "FTPS has no equivalent");
        assert_eq!(out.report.iter().filter(|(n, _)| n == "ftp").count(), 1);
        let key = back.items.iter().find(|i| i.profile.host == "10.0.0.5").unwrap();
        assert_eq!(key.profile.auth, Auth::Key { path: "C:\\Klucze\\id ed25519".into() });
    }
}
