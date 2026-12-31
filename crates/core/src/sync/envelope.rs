//! Encrypted file with the content of the site manager.
//!
//! The key comes only from the password of the copy, so the file opens on any
//! computer and does not depend on the vault or the Windows account.

use std::io::Read;
use std::path::Path;

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::Content;
use crate::location::write_atomic;
use crate::vault::{Sealed, derive, open, random, seal};
use crate::{Error, Result};

const NAME: &str = "plikret-sites";
const VERSION: u32 = 1;
const CONTEXT: &[u8] = b"plikret-sites-1";
/// Far above any real site manager; protects memory against a wrong file.
const MAX_SIZE: u64 = 64 * 1024 * 1024;
pub const MIN_PASSWORD: usize = 10;

#[derive(Serialize, Deserialize)]
struct File {
    format: String,
    version: u32,
    salt: String,
    memory_kib: u32,
    iterations: u32,
    lanes: u32,
    content: Sealed,
}

pub fn check_password(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(Error::invalid(msg!("sync.short_password", count = MIN_PASSWORD)));
    }
    Ok(())
}

pub fn encode(content: &Content, password: &str) -> Result<Vec<u8>> {
    check_password(password)?;
    let salt: [u8; 16] = random()?;
    let (memory_kib, iterations, lanes) = (64 * 1024, 3, 1);
    let key = derive(password, &salt, memory_kib, iterations, lanes)?;
    let plain = Zeroizing::new(serde_json::to_vec(content)?);
    let file = File {
        format: NAME.into(),
        version: VERSION,
        salt: B64.encode(salt),
        memory_kib,
        iterations,
        lanes,
        content: seal(&key, CONTEXT, &plain)?,
    };
    Ok(serde_json::to_vec(&file)?)
}

/// Opens a file. An unfinished download is reported as a conflict, which
/// distinguishes it from a wrong password.
pub fn decode(data: &[u8], password: &str) -> Result<Content> {
    let file: File = serde_json::from_slice(data).map_err(|_| Error::Conflict(msg!("sync.unfinished")))?;
    if file.format != NAME {
        return Err(Error::invalid(msg!("sync.not_a_copy")));
    }
    if file.version != VERSION {
        return Err(Error::invalid(msg!("sync.newer", version = file.version)));
    }
    let salt = B64.decode(&file.salt).map_err(|_| Error::Integrity(msg!("sync.damaged")))?;
    let key = derive(password, &salt, file.memory_kib, file.iterations, file.lanes)?;
    let plain =
        Zeroizing::new(open(&key, CONTEXT, &file.content).map_err(|_| Error::Auth(msg!("sync.wrong_password")))?);
    serde_json::from_slice(&plain).map_err(|_| Error::Integrity(msg!("sync.damaged")))
}

pub fn read(path: &Path) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    std::fs::File::open(path)?.take(MAX_SIZE + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_SIZE {
        return Err(Error::invalid(msg!("sync.not_a_copy")));
    }
    Ok(data)
}

pub fn write(path: &Path, content: &Content, password: &str) -> Result<()> {
    write_atomic(path, &encode(content, password)?)
}
