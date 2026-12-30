//! Versioned Plikret format; it never contains secrets.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::{Export, Import, ImportItem};
use crate::model::Profile;
use crate::{Error, Result};

const NAME: &str = "plikret-profiles";
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct File {
    format: String,
    version: u32,
    profiles: Vec<Profile>,
}

pub fn import(data: &[u8]) -> Result<Import> {
    let file: File = serde_json::from_slice(data)?;
    if file.format != NAME || file.version != VERSION {
        return Err(Error::invalid(msg!("import.unknown_format", format = file.format, version = file.version)));
    }
    Ok(Import { items: file.profiles.into_iter().map(ImportItem::new).collect(), skipped: Vec::new() })
}

pub fn export(profiles: &[Profile]) -> Result<Export> {
    let file = File { format: NAME.into(), version: VERSION, profiles: profiles.to_vec() };
    Ok(Export { content: Zeroizing::new(serde_json::to_vec_pretty(&file)?), report: Vec::new() })
}
