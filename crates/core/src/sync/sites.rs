//! Translation between the site manager and separate items.
//!
//! Directories and key paths differ between computers. They travel beside the
//! compared value, so a difference in them is never a change to exchange.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{Item, Items, Scope};
use crate::connection::{FTP_ACTIVE, FTP_PROXY, FtpProxy, PROXY, Proxy};
use crate::flow::{HOURS, LIMIT, RETRY};
use crate::i18n::LANGUAGE;
use crate::manner::{EXISTING_DOWNLOAD, EXISTING_UPLOAD, TYPES};
use crate::model::{Auth, Location, Profile, Project};
use crate::store::{Revision, SiteChanges, Store, TrustedHost};
use crate::vault::Vault;
use crate::{Error, Result};

/// Setting with favourite directories.
pub const BOOKMARKS: &str = "bookmarks";
/// Settings that make sense on every computer.
const SETTINGS: [&str; 13] = [
    LANGUAGE,
    "theme",
    "parallel",
    "verify",
    LIMIT,
    HOURS,
    RETRY,
    TYPES,
    EXISTING_UPLOAD,
    EXISTING_DOWNLOAD,
    PROXY,
    FTP_PROXY,
    FTP_ACTIVE,
];
const MAX_KEY: u64 = 256 * 1024;

#[derive(Default, Serialize, Deserialize)]
struct Local {
    #[serde(default)]
    root: String,
    #[serde(default)]
    key: String,
}

fn local(item: &Item) -> Local {
    item.local.clone().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn item(value: Value, local: Option<&Local>) -> Result<Item> {
    Ok(Item { value: Some(value), local: local.map(serde_json::to_value).transpose()?, ..Item::default() })
}

fn bookmark_key(place: &Location) -> Result<String> {
    Ok(format!("bookmark/{}", hex::encode(Sha256::digest(serde_json::to_vec(place)?))))
}

/// Part of a key after its kind, for example an identifier.
fn split(key: &str) -> (&str, &str) {
    key.split_once('/').unwrap_or((key, ""))
}

/// Reads everything that belongs to the scope.
pub fn collect(store: &Store, vault: &Vault, scope: &Scope) -> Result<Items> {
    if vault.is_locked() {
        return Err(Error::VaultLocked);
    }
    let mut items = Items::new();
    let secret = |items: &mut Items, id: &str| -> Result<()> {
        if let Some(s) = vault.get(id)? {
            items.insert(format!("secret/{id}"), item(s.as_str().into(), None)?);
        }
        Ok(())
    };
    let mut profiles = store.profiles()?;
    let chosen = members(profiles.iter().map(|p| (p.id, p.folder.as_str(), p.jump)), scope);
    profiles.retain(|p| chosen.contains(&p.id));
    for mut p in profiles {
        let mut own = Local { root: std::mem::take(&mut p.local_root), key: String::new() };
        if let Auth::Key { path } = &mut p.auth {
            own.key = std::mem::take(path);
            if scope.keys
                && let Some(content) = read_key(Path::new(&own.key))
            {
                items.insert(format!("key/{}", p.id), item(B64.encode(&*content).into(), None)?);
            }
        }
        secret(&mut items, &p.secret_id())?;
        items.insert(format!("profile/{}", p.id), item(serde_json::to_value(&p)?, Some(&own))?);
    }
    for mut p in store.projects()? {
        if p.targets.values().all(|t| chosen.contains(&t.profile)) {
            let own = Local { root: std::mem::take(&mut p.local_root), key: String::new() };
            items.insert(format!("project/{}", p.id), item(serde_json::to_value(&p)?, Some(&own))?);
        }
    }
    let servers: Vec<_> = store.profiles()?.into_iter().filter(|p| chosen.contains(&p.id)).collect();
    for host in store.trusted_hosts()?.into_iter().filter(|h| is_host_of(&h.host, &servers, scope)) {
        let value = json!({"key": host.key, "fingerprint": host.fingerprint});
        items.insert(format!("host/{}", host.host), item(value, None)?);
    }
    let bookmarks: Vec<(String, Location)> = store.setting(BOOKMARKS)?.unwrap_or_default();
    for entry in bookmarks.iter().filter(|(_, place)| place.profile.is_some_and(|p| chosen.contains(&p))) {
        items.insert(bookmark_key(&entry.1)?, item(serde_json::to_value(entry)?, None)?);
    }
    if scope.settings {
        for name in SETTINGS {
            if let Some(value) = store.setting::<Value>(name)? {
                items.insert(format!("setting/{name}"), item(value, None)?);
            }
        }
        for id in [Proxy::SECRET, FtpProxy::SECRET] {
            secret(&mut items, id)?;
        }
    }
    Ok(items)
}

fn read_key(path: &Path) -> Option<Zeroizing<Vec<u8>>> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > MAX_KEY {
        return None;
    }
    std::fs::read(path).ok().map(Zeroizing::new)
}

/// Profiles of the selected folders together with their jump hosts.
fn members<'a>(list: impl Iterator<Item = (Uuid, &'a str, Option<Uuid>)>, scope: &Scope) -> HashSet<Uuid> {
    let list: Vec<_> = list.collect();
    let mut chosen: HashSet<_> = list.iter().filter(|(_, f, _)| scope.includes(f)).map(|(id, ..)| *id).collect();
    loop {
        let needed: Vec<_> =
            list.iter().filter(|(id, ..)| chosen.contains(id)).filter_map(|(.., jump)| *jump).collect();
        let before = chosen.len();
        chosen.extend(needed);
        if chosen.len() == before {
            return chosen;
        }
    }
}

/// With chosen folders only identities of their servers are exchanged.
fn is_host_of(host: &str, profiles: &[Profile], scope: &Scope) -> bool {
    let is_of = |p: &Profile| host.ends_with(&format!("[{}]:{}", p.host.to_lowercase(), p.port));
    scope.folders.is_empty() || profiles.iter().any(is_of)
}

/// Value of an item as this version of the program writes it.
///
/// Properties unknown here disappear when an item is saved, which must not
/// look like a change made on this computer.
pub fn normal(key: &str, value: &Value) -> Value {
    let read = || -> Option<Value> {
        match split(key).0 {
            "profile" => {
                let mut p: Profile = serde_json::from_value(value.clone()).ok()?;
                p.local_root.clear();
                if let Auth::Key { path } = &mut p.auth {
                    path.clear();
                }
                serde_json::to_value(p).ok()
            }
            "project" => {
                let mut p: Project = serde_json::from_value(value.clone()).ok()?;
                p.local_root.clear();
                serde_json::to_value(p).ok()
            }
            _ => None,
        }
    };
    read().unwrap_or_else(|| value.clone())
}

/// Profiles needed by an item.
pub fn references(key: &str, item: &Item) -> Vec<String> {
    let Some(value) = &item.value else { return Vec::new() };
    let id = |v: &Value| v.as_str().map(str::to_owned);
    match split(key).0 {
        "profile" => value.get("jump").and_then(id).into_iter().collect(),
        "project" => {
            let targets = value.get("targets").and_then(Value::as_object);
            targets.into_iter().flat_map(|t| t.values()).filter_map(|t| t.get("profile").and_then(id)).collect()
        }
        _ => Vec::new(),
    }
}

fn is_usable(key: &str, value: &Value) -> bool {
    let (kind, id) = split(key);
    match kind {
        "profile" => serde_json::from_value::<Profile>(value.clone())
            .is_ok_and(|p| p.id.to_string() == id && p.validate().is_ok()),
        "project" => serde_json::from_value::<Project>(value.clone())
            .is_ok_and(|p| p.id.to_string() == id && p.targets.values().all(|t| t.rules.compile().is_ok())),
        "secret" => value.is_string(),
        "key" => value.as_str().is_some_and(|v| B64.decode(v).is_ok()),
        "bookmark" => serde_json::from_value::<(String, Location)>(value.clone()).is_ok(),
        "host" => ["key", "fingerprint"].iter().all(|f| value.get(f).is_some_and(Value::is_string)),
        _ => true,
    }
}

/// Leaves only items of a file that may be used with this scope. Returns the
/// number of items this version of the program cannot use.
pub fn restrict(items: &mut Items, scope: &Scope) -> usize {
    let bad: Vec<_> = items
        .iter()
        .filter(|(key, i)| i.value.as_ref().is_some_and(|v| !is_usable(key, v)))
        .map(|(key, _)| key.clone())
        .collect();
    items.retain(|key, _| !bad.contains(key));
    let unusable: Vec<_> = bad.iter().filter_map(|k| k.strip_prefix("profile/")).collect();
    let read = |key: &str, item: &Item| -> Option<Profile> {
        key.strip_prefix("profile/").and(item.value.clone()).and_then(|v| serde_json::from_value(v).ok())
    };
    let profiles: Vec<Profile> = items.iter().filter_map(|(k, i)| read(k, i)).collect();
    let chosen = members(profiles.iter().map(|p| (p.id, p.folder.as_str(), p.jump)), scope);
    let mut outside: HashSet<_> = profiles.iter().map(|p| p.id).filter(|id| !chosen.contains(id)).collect();
    // Without its profile a password or a project would be of no use.
    outside.extend(unusable.iter().filter_map(|id| id.parse::<Uuid>().ok()));
    let servers: Vec<_> = profiles.into_iter().filter(|p| chosen.contains(&p.id)).collect();
    let usable = |id: &str| id.parse().is_ok_and(|id: Uuid| !outside.contains(&id));
    items.retain(|key, item| match split(key) {
        ("profile", id) => usable(id),
        ("key", id) => scope.keys && usable(id),
        ("secret", id) => match id.strip_prefix("profile/") {
            Some(id) => usable(id),
            None => scope.settings && [Proxy::SECRET, FtpProxy::SECRET].contains(&id),
        },
        ("setting", name) => scope.settings && SETTINGS.contains(&name),
        ("project", _) => item.value.clone().is_none_or(|v| {
            serde_json::from_value::<Project>(v)
                .is_ok_and(|p| p.targets.values().all(|t| !outside.contains(&t.profile)))
        }),
        ("bookmark", _) => item.value.clone().is_none_or(|v| {
            serde_json::from_value::<(String, Location)>(v)
                .is_ok_and(|(_, place)| place.profile.is_some_and(|p| !outside.contains(&p)))
        }),
        ("host", host) => is_host_of(host, &servers, scope),
        _ => false,
    });
    bad.len()
}

/// Name of an item shown to the user; it never contains a secret.
pub fn title(key: &str, item: &Item, items: &Items) -> String {
    let text = |v: &Value, field: &str| v.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
    let profile = |id: &str| {
        items
            .get(&format!("profile/{id}"))
            .and_then(|i| i.value.as_ref())
            .map_or_else(|| id.to_owned(), |v| text(v, "name"))
    };
    let own = |fallback: &str| item.value.as_ref().map_or_else(|| fallback.to_owned(), |v| text(v, "name"));
    match split(key) {
        ("profile", id) => t!("sync.item_profile", name = own(id)),
        ("project", id) => t!("sync.item_project", name = own(id)),
        ("key", id) => t!("sync.item_key", name = profile(id)),
        ("secret", id) => {
            t!("sync.item_password", name = id.strip_prefix("profile/").map_or_else(|| id.into(), profile))
        }
        ("host", name) => t!("sync.item_host", name),
        ("bookmark", _) => {
            let name = item.value.as_ref().and_then(|v| v.get(0)).and_then(Value::as_str).unwrap_or_default();
            t!("sync.item_bookmark", name)
        }
        (_, name) => t!("sync.item_setting", name),
    }
}

/// Short description of a version, without secrets.
pub fn summary(key: &str, item: &Item) -> String {
    let Some(value) = &item.value else { return t!("sync.version_removed") };
    let text = |field: &str| value.get(field).and_then(Value::as_str).unwrap_or_default();
    match split(key).0 {
        "profile" => {
            let port = value.get("port").and_then(Value::as_u64).unwrap_or_default();
            format!("{}, {}@{}:{port}", text("name"), text("user"), text("host"))
        }
        "project" => text("name").to_owned(),
        "host" => text("fingerprint").to_owned(),
        "setting" => value.to_string(),
        _ => t!("sync.version_changed"),
    }
}

/// Writes a new state of the site manager.
pub struct Writer<'a> {
    pub store: &'a Store,
    pub vault: &'a mut Vault,
    /// Directory for received key files.
    pub keys: PathBuf,
}

impl Writer<'_> {
    /// Changes only items that differ between `before` and `after`. `extra`
    /// settings are stored in the same transaction. Returns `false` when the
    /// database changed since `at`.
    pub fn write(
        &mut self,
        before: &Items,
        after: &Items,
        extra: BTreeMap<String, Value>,
        at: Revision,
    ) -> Result<bool> {
        let mut changes = SiteChanges { settings: extra, ..SiteChanges::default() };
        let (mut stored, mut removed) = (Vec::new(), Vec::new());
        let mut bookmarks: Vec<(String, Location)> = self.store.setting(BOOKMARKS)?.unwrap_or_default();
        let current: BTreeMap<Uuid, Profile> = self.store.profiles()?.into_iter().map(|p| (p.id, p)).collect();
        let mut touched = false;
        let bad = |_| Error::Integrity(msg!("sync.damaged"));
        let differs = |key: &str| {
            let value = |items: &Items| items.get(key).and_then(|i| i.value.clone());
            value(before) != value(after)
        };
        for (key, next) in after {
            if !differs(key) {
                continue;
            }
            let (kind, id) = split(key);
            let uuid = || id.parse::<Uuid>().map_err(|_| Error::Integrity(msg!("sync.damaged")));
            match (kind, &next.value) {
                ("profile", Some(value)) => {
                    let mut p: Profile = serde_json::from_value(value.clone()).map_err(bad)?;
                    if p.id != uuid()? {
                        return Err(Error::Integrity(msg!("sync.damaged")));
                    }
                    let known = current.get(&p.id);
                    let arrived = differs(&format!("key/{id}"));
                    self.localize(&mut p, known, &local(next), after, arrived)?;
                    changes.profiles.push(p);
                }
                ("profile", None) => changes.removed_profiles.push(uuid()?),
                ("project", Some(value)) => {
                    let mut p: Project = serde_json::from_value(value.clone()).map_err(bad)?;
                    let known = self.store.projects()?.into_iter().find(|o| o.id == p.id).map(|o| o.local_root);
                    p.local_root = known.unwrap_or_else(|| local(next).root);
                    changes.projects.push(p);
                }
                ("project", None) => changes.removed_projects.push(uuid()?),
                ("host", Some(value)) => {
                    let text = |f: &str| value.get(f).and_then(Value::as_str).unwrap_or_default().to_owned();
                    changes.hosts.push(TrustedHost {
                        host: id.into(),
                        key: text("key"),
                        fingerprint: text("fingerprint"),
                    });
                }
                ("host", None) => changes.removed_hosts.push(id.into()),
                ("secret", Some(value)) => {
                    let text = value.as_str().ok_or_else(|| Error::Integrity(msg!("sync.damaged")))?;
                    stored.push((id.to_owned(), Zeroizing::new(text.to_owned())));
                }
                ("secret", None) => removed.push(id.to_owned()),
                ("bookmark", value) => {
                    touched = true;
                    let mut kept = Vec::new();
                    for entry in bookmarks {
                        if bookmark_key(&entry.1)? != *key {
                            kept.push(entry);
                        }
                    }
                    if let Some(value) = value {
                        kept.push(serde_json::from_value(value.clone()).map_err(bad)?);
                    }
                    bookmarks = kept;
                }
                ("setting", Some(value)) => {
                    changes.settings.insert(id.into(), value.clone());
                }
                ("key", Some(_)) => {
                    // A changed profile receives its key together with it.
                    let known = uuid().ok().and_then(|id| current.get(&id));
                    if let Some(known) = known.filter(|_| !differs(&format!("profile/{id}"))) {
                        let mut p = known.clone();
                        self.localize(&mut p, Some(known), &Local::default(), after, true)?;
                        if p != *known {
                            changes.profiles.push(p);
                        }
                    }
                }
                // Key files stay, because another program may use them.
                _ => {}
            }
        }
        if touched {
            bookmarks.sort_by_cached_key(|(name, _)| name.to_lowercase());
            changes.settings.insert(BOOKMARKS.into(), serde_json::to_value(bookmarks)?);
        }
        let vault = &mut *self.vault;
        self.store.change_sites(&changes, at, || vault.change(&stored, &removed))
    }

    /// Fills in properties that belong to this computer. A key that has just
    /// `arrived` is used instead of a different file under the same path.
    fn localize(
        &self,
        p: &mut Profile,
        known: Option<&Profile>,
        sent: &Local,
        items: &Items,
        arrived: bool,
    ) -> Result<()> {
        p.local_root = match known {
            Some(k) => k.local_root.clone(),
            // A directory of another computer is useful only if it exists here.
            None if Path::new(&sent.root).is_dir() => sent.root.clone(),
            None => String::new(),
        };
        let id = p.id;
        if let Auth::Key { path } = &mut p.auth {
            *path = match known.map(|k| &k.auth) {
                Some(Auth::Key { path }) => path.clone(),
                _ => sent.key.clone(),
            };
            let content = items.get(&format!("key/{id}")).and_then(|i| i.value.as_ref()).and_then(Value::as_str);
            if let Some(content) = content {
                let content = B64.decode(content).map_err(|_| Error::Integrity(msg!("sync.damaged")))?;
                let file = Path::new(&*path);
                if file.is_file() && (!arrived || read_key(file).is_some_and(|k| *k == content)) {
                    return Ok(());
                }
                std::fs::create_dir_all(&self.keys)?;
                let file = self.keys.join(id.to_string());
                crate::location::write_atomic(&file, &content)?;
                *path = file.display().to_string();
            }
        }
        Ok(())
    }
}
