//! Encrypted secret store kept inside the data directory.
//!
//! A random data key encrypts every secret with XChaCha20-Poly1305. The key is
//! wrapped in up to two slots: DPAPI, which opens the vault without a prompt
//! for the current Windows account, and a master password processed with
//! Argon2id, which also works on another computer.
//!
//! The window and the command line may use the same file at the same time, so
//! every change is applied to the current content of the file under a lock.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::location::{exclusive, write_atomic};
use crate::{Error, Result};

const VERSION: u32 = 1;
const KEY_CONTEXT: &[u8] = b"plikret-vault-key";
const MIN_PASSWORD: usize = 8;
/// Four times the memory used by files of this program.
const MAX_MEMORY_KIB: u32 = 256 * 1024;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Sealed {
    nonce: String,
    data: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct PasswordSlot {
    salt: String,
    memory_kib: u32,
    iterations: u32,
    lanes: u32,
    key: Sealed,
}

#[derive(Clone, Serialize, Deserialize)]
struct VaultFile {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<PasswordSlot>,
    items: BTreeMap<String, Sealed>,
}

#[derive(Zeroize, ZeroizeOnDrop)]
pub(crate) struct Key(pub(crate) [u8; 32]);

pub struct Vault {
    path: PathBuf,
    file: VaultFile,
    key: Option<Key>,
}

impl VaultFile {
    fn parse(text: &str, path: &Path) -> Result<Self> {
        let file: Self = serde_json::from_str(text)
            .map_err(|e| Error::Integrity(msg!("vault.damaged", path = path.display(), error = e)))?;
        if file.version != VERSION {
            return Err(Error::invalid(msg!("vault.version", version = file.version)));
        }
        Ok(file)
    }

    fn account_key(&self) -> Option<Key> {
        let raw = Zeroizing::new(platform::unprotect(&B64.decode(self.account.as_deref()?).ok()?)?);
        Some(Key(raw.as_slice().try_into().ok()?))
    }

    /// Whether `key`, which opens this content, opens `other` as well.
    fn shares_key(&self, other: &Self, key: &Key) -> bool {
        let same_slot = (self.account.is_some() && self.account == other.account)
            || (self.password.is_some() && self.password == other.password);
        same_slot
            || match other.items.first_key_value() {
                Some((id, sealed)) => open(key, id.as_bytes(), sealed).is_ok(),
                None => other.account_key().is_some_and(|k| k.0 == key.0),
            }
    }
}

impl Vault {
    /// Opens an existing vault, unlocking it through DPAPI when possible, or
    /// creates a new one bound to the current account.
    pub fn open(path: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::create(path),
            Err(e) => return Err(e.into()),
        };
        let file = VaultFile::parse(&text, path)?;
        let key = file.account_key();
        Ok(Self { path: path.to_path_buf(), file, key })
    }

    fn create(path: &Path) -> Result<Self> {
        let _held = exclusive(&path.with_extension("lock"))?;
        if path.exists() {
            // Another program created it in the meantime.
            return Self::open(path);
        }
        let key = Key(random()?);
        let account = platform::protect(&key.0).map(|b| B64.encode(b));
        let file = VaultFile { version: VERSION, account, password: None, items: BTreeMap::new() };
        let vault = Self { path: path.to_path_buf(), file, key: Some(key) };
        // Without any slot the key could never be recovered, so nothing is
        // written until a master password is set.
        if vault.file.account.is_some() {
            vault.save()?;
        }
        Ok(vault)
    }

    /// Reads changes saved by another program.
    ///
    /// A vault replaced by a different one gets locked, because the known key
    /// does not open it.
    pub fn refresh(&mut self) -> Result<()> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            // Not written yet: there is no way to open it later.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let file = VaultFile::parse(&text, &self.path)?;
        if self.key.as_ref().is_some_and(|key| !self.file.shares_key(&file, key)) {
            self.key = file.account_key();
        }
        self.file = file;
        Ok(())
    }

    /// Takes the vault for a change and reads its current content.
    fn hold(&mut self) -> Result<std::fs::File> {
        let held = exclusive(&self.path.with_extension("lock"))?;
        self.refresh()?;
        Ok(held)
    }

    pub fn is_locked(&self) -> bool {
        self.key.is_none()
    }
    pub fn has_password(&self) -> bool {
        self.file.password.is_some()
    }
    /// Whether the vault opens without a prompt on this Windows account.
    pub fn opens_with_account(&self) -> bool {
        self.file.account.is_some()
    }

    /// Whether secrets can be persisted at all.
    pub fn can_store(&self) -> bool {
        self.key.is_some() && (self.file.account.is_some() || self.file.password.is_some())
    }

    pub fn lock(&mut self) {
        self.key = None;
    }

    pub fn unlock(&mut self, password: &str) -> Result<()> {
        self.refresh()?;
        let slot = self.file.password.as_ref().ok_or_else(|| Error::invalid(msg!("vault.no_password")))?;
        let kek = derive(password, &decode(&slot.salt)?, slot.memory_kib, slot.iterations, slot.lanes)?;
        let raw =
            Zeroizing::new(open(&kek, KEY_CONTEXT, &slot.key).map_err(|_| Error::Auth(msg!("vault.wrong_password")))?);
        self.key = Some(Key(raw.as_slice().try_into().map_err(|_| Error::Integrity(msg!("vault.key")))?));
        Ok(())
    }

    pub fn set_password(&mut self, password: &str) -> Result<()> {
        if password.chars().count() < MIN_PASSWORD {
            return Err(Error::invalid(msg!("vault.short_password", count = MIN_PASSWORD)));
        }
        let _held = self.hold()?;
        let key = self.key.as_ref().ok_or(Error::VaultLocked)?;
        let salt: [u8; 16] = random()?;
        let (memory_kib, iterations, lanes) = (64 * 1024, 3, 1);
        let kek = derive(password, &salt, memory_kib, iterations, lanes)?;
        let slot = PasswordSlot {
            salt: B64.encode(salt),
            memory_kib,
            iterations,
            lanes,
            key: seal(&kek, KEY_CONTEXT, &key.0)?,
        };
        self.commit(|file| file.password = Some(slot))
    }

    /// Enables or disables opening the vault with the Windows account.
    pub fn set_account_unlock(&mut self, enabled: bool) -> Result<()> {
        let _held = self.hold()?;
        let account = if enabled {
            let key = self.key.as_ref().ok_or(Error::VaultLocked)?;
            let wrapped = platform::protect(&key.0).ok_or_else(|| Error::Unsupported(msg!("vault.account")))?;
            Some(B64.encode(wrapped))
        } else if self.has_password() {
            None
        } else {
            return Err(Error::invalid(msg!("vault.password_first")));
        };
        self.commit(|file| file.account = account)
    }

    pub fn put(&mut self, id: &str, secret: &str) -> Result<()> {
        self.put_all(&[(id.to_owned(), Zeroizing::new(secret.to_owned()))])
    }

    /// Stores all secrets with a single write of the file.
    pub fn put_all(&mut self, secrets: &[(String, Zeroizing<String>)]) -> Result<()> {
        let _held = self.hold()?;
        let key = self.key.as_ref().ok_or(Error::VaultLocked)?;
        if !self.can_store() {
            return Err(Error::invalid(msg!("vault.password_needed")));
        }
        let sealed = secrets
            .iter()
            .map(|(id, secret)| Ok((id.clone(), seal(key, id.as_bytes(), secret.as_bytes())?)))
            .collect::<Result<Vec<_>>>()?;
        self.commit(|file| file.items.extend(sealed))
    }

    pub fn get(&self, id: &str) -> Result<Option<Zeroizing<String>>> {
        let key = self.key.as_ref().ok_or(Error::VaultLocked)?;
        let Some(sealed) = self.file.items.get(id) else { return Ok(None) };
        let raw = open(key, id.as_bytes(), sealed)?;
        String::from_utf8(raw).map(|s| Some(Zeroizing::new(s))).map_err(|_| Error::Integrity(msg!("vault.secret")))
    }

    /// Stores and removes secrets with a single write of the file.
    pub fn change(&mut self, stored: &[(String, Zeroizing<String>)], removed: &[String]) -> Result<()> {
        let _held = self.hold()?;
        let key = self.key.as_ref().ok_or(Error::VaultLocked)?;
        if !stored.is_empty() && !self.can_store() {
            return Err(Error::invalid(msg!("vault.password_needed")));
        }
        let sealed = stored
            .iter()
            .map(|(id, secret)| Ok((id.clone(), seal(key, id.as_bytes(), secret.as_bytes())?)))
            .collect::<Result<Vec<_>>>()?;
        if sealed.is_empty() && !removed.iter().any(|id| self.contains(id)) {
            return Ok(());
        }
        self.commit(|file| {
            file.items.retain(|id, _| !removed.contains(id));
            file.items.extend(sealed);
        })
    }

    pub fn contains(&self, id: &str) -> bool {
        self.file.items.contains_key(id)
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        let _held = self.hold()?;
        if !self.contains(id) {
            return Ok(());
        }
        self.commit(|file| {
            file.items.remove(id);
        })
    }

    /// Applies a change in memory only after it has been persisted. The caller
    /// holds the vault.
    fn commit(&mut self, change: impl FnOnce(&mut VaultFile)) -> Result<()> {
        let mut next = self.file.clone();
        change(&mut next);
        let previous = std::mem::replace(&mut self.file, next);
        self.save().inspect_err(|_| self.file = previous)
    }

    fn save(&self) -> Result<()> {
        write_atomic(&self.path, &serde_json::to_vec_pretty(&self.file)?)
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| Error::invalid(msg!("vault.random", error = e)))?;
    Ok(bytes)
}

fn decode(text: &str) -> Result<Vec<u8>> {
    B64.decode(text).map_err(|_| Error::Integrity(msg!("vault.bad_entry")))
}

pub(crate) fn derive(password: &str, salt: &[u8], memory: u32, iterations: u32, lanes: u32) -> Result<Key> {
    let broken = |e: argon2::Error| Error::Integrity(msg!("vault.parameters", error = e));
    // An edited file must not be able to exhaust memory.
    if memory > MAX_MEMORY_KIB || iterations > 20 {
        return Err(Error::Integrity(msg!("vault.parameter_range")));
    }
    let params = Params::new(memory, iterations, lanes, Some(32)).map_err(broken)?;
    let mut key = Key([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut key.0)
        .map_err(broken)?;
    Ok(key)
}

pub(crate) fn seal(key: &Key, context: &[u8], data: &[u8]) -> Result<Sealed> {
    let nonce: [u8; 24] = random()?;
    let data = XChaCha20Poly1305::new((&key.0).into())
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: data, aad: context })
        .map_err(|_| Error::Integrity(msg!("vault.encryption")))?;
    Ok(Sealed { nonce: B64.encode(nonce), data: B64.encode(data) })
}

pub(crate) fn open(key: &Key, context: &[u8], sealed: &Sealed) -> Result<Vec<u8>> {
    let nonce = decode(&sealed.nonce)?;
    if nonce.len() != 24 {
        return Err(Error::Integrity(msg!("vault.bad_entry")));
    }
    XChaCha20Poly1305::new((&key.0).into())
        .decrypt(XNonce::from_slice(&nonce), Payload { msg: &decode(&sealed.data)?, aad: context })
        .map_err(|_| Error::Integrity(msg!("vault.altered")))
}

#[cfg(windows)]
mod platform {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr().cast_mut() }
    }

    /// Copies and releases a buffer allocated by DPAPI.
    ///
    /// # Safety
    /// `out` must come from a successful DPAPI call.
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        // SAFETY: DPAPI returned a valid allocation of `cbData` bytes owned by the caller.
        unsafe {
            let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
            let copy = bytes.to_vec();
            bytes.fill(0);
            LocalFree(Some(HLOCAL(out.pbData.cast())));
            copy
        }
    }

    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: the input blob outlives the call and `out` is writable.
        unsafe {
            CryptProtectData(&blob(data), None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
            Some(take(out))
        }
    }

    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: the input blob outlives the call and `out` is writable.
        unsafe {
            CryptUnprotectData(&blob(data), None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
            Some(take(out))
        }
    }
}

#[cfg(not(windows))]
mod platform {
    pub fn protect(_: &[u8]) -> Option<Vec<u8>> {
        None
    }
    pub fn unprotect(_: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "Zażółć-gęślą-S3kret";

    fn vault() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.json");
        (dir, path)
    }

    #[test]
    #[cfg(windows)]
    fn reopens_with_the_account_and_never_stores_plain_text() {
        let (_dir, path) = vault();
        Vault::open(&path).unwrap().put("a", SECRET).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains(SECRET) && !raw.contains(&B64.encode(SECRET)));
        assert_eq!(Vault::open(&path).unwrap().get("a").unwrap().unwrap().as_str(), SECRET);
    }

    #[test]
    #[cfg(windows)]
    fn master_password_opens_the_vault_without_the_account() {
        let (_dir, path) = vault();
        let mut v = Vault::open(&path).unwrap();
        v.put("a", SECRET).unwrap();
        assert!(v.set_account_unlock(false).is_err(), "the last slot must stay");
        v.set_password("dobre hasło").unwrap();
        v.set_account_unlock(false).unwrap();

        let mut v = Vault::open(&path).unwrap();
        assert!(v.is_locked());
        assert!(matches!(v.get("a"), Err(Error::VaultLocked)));
        assert!(matches!(v.unlock("złe hasło"), Err(Error::Auth(_))));
        v.unlock("dobre hasło").unwrap();
        assert_eq!(v.get("a").unwrap().unwrap().as_str(), SECRET);
    }

    #[test]
    #[cfg(windows)]
    fn swapped_entries_are_rejected() {
        let (_dir, path) = vault();
        let mut v = Vault::open(&path).unwrap();
        v.put("a", SECRET).unwrap();
        let entry = v.file.items["a"].clone();
        v.file.items.insert("b".into(), entry);
        assert!(matches!(v.get("b"), Err(Error::Integrity(_))));
    }

    #[test]
    fn two_programs_do_not_undo_changes_of_each_other() {
        let (_dir, path) = vault();
        let mut window = Vault::open(&path).unwrap();
        window.set_password("dobre hasło").unwrap();
        window.put("a", "1").unwrap();
        let mut console = Vault::open(&path).unwrap();
        if console.is_locked() {
            console.unlock("dobre hasło").unwrap();
        }
        console.put("a", "2").unwrap();
        console.put("b", "3").unwrap();
        window.put("c", "4").unwrap();
        for v in [&mut window, &mut console] {
            v.refresh().unwrap();
            let read = |id| v.get(id).unwrap().map(|s| s.to_string());
            assert_eq!(["a", "b", "c"].map(read), ["2", "3", "4"].map(|s| Some(s.to_owned())));
        }
        console.remove("c").unwrap();
        window.change(&[], &["b".into()]).unwrap();
        assert!(!window.contains("c") && !window.contains("b") && window.contains("a"));
    }

    #[test]
    fn a_replaced_vault_is_never_written_with_the_old_key() {
        let (_dir, path) = vault();
        let mut old = Vault::open(&path).unwrap();
        old.set_password("dobre hasło").unwrap();
        let (_other_dir, other) = vault();
        let mut new = Vault::open(&other).unwrap();
        new.set_password("inne hasło").unwrap();
        new.put("a", SECRET).unwrap();
        std::fs::copy(&other, &path).unwrap();
        if old.put("b", "1").is_err() {
            old.unlock("inne hasło").unwrap();
            old.put("b", "1").unwrap();
        }
        let mut read = Vault::open(&path).unwrap();
        if read.is_locked() {
            read.unlock("inne hasło").unwrap();
        }
        assert_eq!(read.get("a").unwrap().unwrap().as_str(), SECRET);
        assert_eq!(read.get("b").unwrap().unwrap().as_str(), "1");
    }

    #[test]
    fn damaged_file_is_reported_and_not_replaced() {
        let (_dir, path) = vault();
        std::fs::write(&path, "{").unwrap();
        assert!(matches!(Vault::open(&path), Err(Error::Integrity(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{");
    }
}
