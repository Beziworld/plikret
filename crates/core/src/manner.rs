//! Way of copying files: what happens to existing ones and whether line
//! endings are converted.

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::plan::{Action, ActionKind};
use crate::store::Store;

/// Settings under which the values below are stored.
pub const EXISTING_UPLOAD: &str = "existing-upload";
pub const EXISTING_DOWNLOAD: &str = "existing-download";
pub const TYPES: &str = "transfer-type";

/// Tolerated difference of modification times in seconds.
const TOLERANCE: i64 = 2;

/// What to do with a file that already exists in the target.
///
/// Identical files are never sent, whichever option is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Existing {
    #[default]
    Ask,
    Replace,
    Newer,
    DifferentSize,
    DifferentSizeOrNewer,
    Resume,
    Rename,
    Skip,
}

impl Existing {
    pub const ALL: [Self; 8] = [
        Self::Ask,
        Self::Replace,
        Self::Newer,
        Self::DifferentSize,
        Self::DifferentSizeOrNewer,
        Self::Resume,
        Self::Rename,
        Self::Skip,
    ];

    pub fn label(self) -> String {
        match self {
            Self::Ask => t!("existing.ask"),
            Self::Replace => t!("existing.replace"),
            Self::Newer => t!("existing.newer"),
            Self::DifferentSize => t!("existing.size"),
            Self::DifferentSizeOrNewer => t!("existing.size_or_newer"),
            Self::Resume => t!("existing.resume"),
            Self::Rename => t!("existing.rename"),
            Self::Skip => t!("existing.skip"),
        }
    }

    /// Decision about one file, or `None` when it has to be made by a person.
    pub fn decide(self, action: &Action) -> Option<ActionKind> {
        let (Some(a), Some(b)) = (&action.source, &action.target) else { return None };
        let open = matches!(action.kind, ActionKind::Replace | ActionKind::Conflict);
        if !open || action.reason.is("reason.case") {
            return None;
        }
        let choose = |replace: bool| Some(if replace { ActionKind::Replace } else { ActionKind::Skip });
        let newer = a.modified.zip(b.modified).map(|(a, b)| a > b + TOLERANCE);
        match self {
            Self::Ask => None,
            Self::Replace => choose(true),
            Self::Skip => choose(false),
            Self::Rename => Some(ActionKind::Rename),
            Self::Newer => choose(newer?),
            Self::DifferentSize => choose(a.size != b.size),
            Self::DifferentSizeOrNewer if a.size != b.size => choose(true),
            Self::DifferentSizeOrNewer => choose(newer?),
            Self::Resume if b.size < a.size && action.resumable => Some(ActionKind::Resume),
            Self::Resume if b.size == a.size => choose(false),
            // A longer file is not the beginning of the source, and some
            // servers cannot add anything to a file.
            Self::Resume => None,
        }
    }
}

/// Everything that decides how chosen files are copied.
#[derive(Clone, Debug, Default)]
pub struct Manner {
    pub existing: Existing,
    pub types: Types,
}

impl Manner {
    /// Settings of the program for copies to a server or to this computer.
    pub fn load(store: &Store, upload: bool) -> Result<Self> {
        let existing = if upload { EXISTING_UPLOAD } else { EXISTING_DOWNLOAD };
        Ok(Self {
            existing: store.setting(existing)?.unwrap_or_default(),
            types: store.setting(TYPES)?.unwrap_or_default(),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransferType {
    Auto,
    Ascii,
    /// Keeps every byte, so content can be verified after a transfer.
    #[default]
    Binary,
}

impl TransferType {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Ascii, Self::Binary];

    pub fn label(self) -> String {
        match self {
            Self::Auto => t!("existing.type_auto"),
            Self::Ascii => t!("existing.type_ascii"),
            Self::Binary => t!("existing.type_binary"),
        }
    }
}

/// Rules that tell text files from other ones. They concern only FTP.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Types {
    pub mode: TransferType,
    /// Extensions of text files, without the dot.
    pub extensions: Vec<String>,
    pub without_extension: bool,
    pub dotfiles: bool,
}

impl Default for Types {
    fn default() -> Self {
        const TEXT: &str = "am asp bat c cfm cgi conf cpp css csv dhtml diz h hpp htm html in inc ini java js json jsp \
                            less lua m4 mak md md5 nfo nsh nsi pas patch php phtml pl po pot py rb scss sh sha1 sha256 \
                            sha512 shtml sql svg tcl tpl ts twig txt vbs vue xhtml xml yaml yml";
        Self { mode: TransferType::default(), extensions: Self::parse(TEXT), without_extension: true, dotfiles: true }
    }
}

impl Types {
    /// Reads extensions separated by spaces, commas, semicolons or bars.
    pub fn parse(text: &str) -> Vec<String> {
        let mut out: Vec<_> = text
            .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '|'))
            .map(|e| e.trim_start_matches(['*', '.']).to_lowercase())
            .filter(|e| !e.is_empty())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn is_text(&self, name: &str) -> bool {
        match self.mode {
            TransferType::Ascii => true,
            TransferType::Binary => false,
            TransferType::Auto => match name.rsplit_once('.') {
                _ if name.starts_with('.') => self.dotfiles,
                Some((_, extension)) => self.extensions.contains(&extension.to_lowercase()),
                None => self.without_extension,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Signature;

    #[test]
    fn decisions_follow_size_and_time() {
        let state = |size, modified| Some(Signature { size, modified, ..Signature::default() });
        let decide = |existing: Existing, source, target| {
            existing.decide(&Action {
                path: "a".into(),
                from: None,
                kind: ActionKind::Replace,
                size: 0,
                reason: msg!("reason.size"),
                source,
                target,
                text: false,
                spare: None,
                resumable: true,
            })
        };
        let (old, new) = (state(5, Some(100)), state(5, Some(200)));
        assert_eq!(decide(Existing::Ask, new.clone(), old.clone()), None);
        assert_eq!(decide(Existing::Newer, new.clone(), old.clone()), Some(ActionKind::Replace));
        assert_eq!(decide(Existing::Newer, old.clone(), new.clone()), Some(ActionKind::Skip));
        assert_eq!(decide(Existing::Newer, state(5, None), old.clone()), None, "an unknown time decides nothing");
        assert_eq!(decide(Existing::DifferentSize, new.clone(), old.clone()), Some(ActionKind::Skip));
        assert_eq!(decide(Existing::DifferentSizeOrNewer, old.clone(), state(4, Some(300))), Some(ActionKind::Replace));
        assert_eq!(decide(Existing::DifferentSizeOrNewer, old.clone(), new.clone()), Some(ActionKind::Skip));
        assert_eq!(decide(Existing::Resume, new.clone(), state(4, None)), Some(ActionKind::Resume));
        assert_eq!(decide(Existing::Resume, new.clone(), old), Some(ActionKind::Skip));
        assert_eq!(decide(Existing::Resume, new.clone(), state(6, None)), None);
        assert_eq!(decide(Existing::Replace, new, None), None, "only existing files are concerned");
    }

    #[test]
    fn text_files_are_recognised_by_name() {
        let mut types = Types { mode: TransferType::Auto, ..Types::default() };
        for (name, text) in [
            ("a.PHP", true),
            ("a.jpg", false),
            ("README", true),
            (".htaccess", true),
            ("a.tar.gz", false),
            ("a.", false),
        ] {
            assert_eq!(types.is_text(name), text, "{name}");
        }
        types.mode = TransferType::Binary;
        assert!(!types.is_text("a.php"));
        assert_eq!(Types::parse("*.txt, .md;PHP|txt"), ["md", "php", "txt"]);
    }
}
