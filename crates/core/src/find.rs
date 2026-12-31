//! Conditions of a search in a tree of files.

use chrono::{DateTime, Utc};
use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};

use crate::model::{Entry, EntryKind};
use crate::{Error, Result};

/// Longest searched text.
const TEXT: usize = 500;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    /// Part of the name, or a pattern with `*` and `?`.
    pub name: String,
    pub min: Option<u64>,
    pub max: Option<u64>,
    pub after: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    /// Text inside files, compared exactly.
    pub text: String,
}

/// Found entry with its path below the searched directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub path: String,
    #[serde(flatten)]
    pub entry: Entry,
}

enum Name {
    Any,
    Part(String),
    Pattern(GlobMatcher),
}

/// Checked conditions, ready for many entries.
pub struct Matcher<'a> {
    query: &'a Query,
    name: Name,
}

impl Query {
    pub fn compile(&self) -> Result<Matcher<'_>> {
        if self.text.len() > TEXT || self.text.chars().any(|c| c.is_control() && c != '\t') {
            return Err(Error::invalid(msg!("find.bad_text")));
        }
        let name = self.name.trim();
        let name = if name.is_empty() {
            Name::Any
        } else if name.contains(['*', '?']) {
            let glob = GlobBuilder::new(name).case_insensitive(true).build();
            let glob = glob.map_err(|e| Error::invalid(msg!("rule.bad", pattern = name, error = e)))?;
            Name::Pattern(glob.compile_matcher())
        } else {
            Name::Part(name.to_lowercase())
        };
        Ok(Matcher { query: self, name })
    }
}

impl Matcher<'_> {
    /// Whether an entry fulfils everything except the text inside.
    pub fn accepts(&self, entry: &Entry) -> bool {
        let q = self.query;
        let sized = q.min.is_some() || q.max.is_some() || !q.text.is_empty();
        if sized && entry.kind != EntryKind::File {
            return false;
        }
        let name = match &self.name {
            Name::Any => true,
            Name::Part(part) => entry.name.to_lowercase().contains(part),
            Name::Pattern(glob) => glob.is_match(&entry.name),
        };
        name && q.min.is_none_or(|min| entry.size >= min)
            && q.max.is_none_or(|max| entry.size <= max)
            && q.after.is_none_or(|t| entry.modified.is_some_and(|m| m >= t))
            && q.before.is_none_or(|t| entry.modified.is_some_and(|m| m < t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: EntryKind, size: u64, time: i64) -> Entry {
        let modified = DateTime::from_timestamp(time, 0);
        Entry { name: name.into(), kind, size, modified, mode: None, version: None }
    }

    #[test]
    fn all_conditions_have_to_be_met() {
        let file = entry("Config.PHP", EntryKind::File, 100, 1_000);
        let yes = |q: Query| q.compile().unwrap().accepts(&file);
        let named = |name: &str| Query { name: name.into(), ..Query::default() };
        assert!(yes(named("fig")) && yes(named("*.php")) && yes(named("config.???")) && yes(named("")));
        assert!(!yes(named("*.ph")) && !yes(named("index")));
        assert!(yes(Query { min: Some(100), max: Some(100), ..named("config") }));
        assert!(!yes(Query { min: Some(101), ..Query::default() }));
        let time = |t| DateTime::from_timestamp(t, 0);
        assert!(yes(Query { after: time(1_000), before: time(1_001), ..Query::default() }));
        assert!(!yes(Query { before: time(1_000), ..Query::default() }));
        let dir = entry("config", EntryKind::Dir, 0, 1_000);
        assert!(named("config").compile().unwrap().accepts(&dir));
        assert!(!Query { text: "x".into(), ..named("config") }.compile().unwrap().accepts(&dir));
    }

    #[test]
    fn a_text_with_several_lines_is_refused() {
        assert!(Query { text: "a\nb".into(), ..Query::default() }.compile().is_err());
    }
}
