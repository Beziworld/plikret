//! Path rules: transfer exclusions and absolute protection.

use globset::{GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};

use crate::i18n::Message;
use crate::{Error, Result};

/// Rules of one deployment target.
///
/// Patterns are relative to the root. `*` stays within one name and `**`
/// crosses directories. A pattern that matches a directory covers its content.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSet {
    /// Never written, renamed or deleted, regardless of any other setting.
    #[serde(default)]
    pub protect: Vec<Rule>,
    /// Skipped by transfers and deletions.
    #[serde(default)]
    pub exclude: Vec<Rule>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub pattern: String,
    #[serde(default)]
    pub reason: Message,
}

impl Rule {
    pub fn new(pattern: &str, reason: impl Into<Message>) -> Self {
        Self { pattern: pattern.into(), reason: reason.into() }
    }
}

/// Files that usually hold secrets or personal data, withheld from agents.
const SENSITIVE: &[&str] = &[
    "**/.env*",
    "**/*.key",
    "**/*.pem",
    "**/*.ppk",
    "**/*.p12",
    "**/*.pfx",
    "**/*.kdbx",
    "**/id_rsa*",
    "**/id_ecdsa*",
    "**/id_ed25519*",
    "**/.ssh",
    "**/.aws",
    "**/.git",
    "**/.git-credentials",
    "**/.netrc",
    "**/.npmrc",
    "**/.my.cnf",
    "**/.htpasswd*",
    "**/auth.json",
    "**/credentials*",
    "**/wp-config*",
    "**/parameters.php*",
    "**/parameters.yml*",
    "**/settings.inc.php*",
    "**/*.sql",
    "**/*.sql.*",
];

/// Whether a file or directory is likely to hold secrets.
pub fn is_sensitive(path: &str) -> bool {
    static MATCHER: std::sync::LazyLock<Option<Matcher>> = std::sync::LazyLock::new(|| {
        let exclude = SENSITIVE.iter().map(|p| Rule::new(p, Message::default())).collect();
        RuleSet { protect: Vec::new(), exclude }.compile().ok()
    });
    let path = path.trim_start_matches('/').to_lowercase();
    // Without working rules everything counts as sensitive.
    MATCHER.as_ref().is_none_or(|m| m.excluded(&path).is_some())
}

struct Compiled {
    matcher: GlobMatcher,
    /// Literal leading components, used to find protected descendants.
    prefix: String,
    rule: Rule,
}

/// Compiled form of a [`RuleSet`].
pub struct Matcher {
    protect: Vec<Compiled>,
    exclude: Vec<Compiled>,
}

impl RuleSet {
    pub fn compile(&self) -> Result<Matcher> {
        Ok(Matcher { protect: compile(&self.protect)?, exclude: compile(&self.exclude)? })
    }
}

fn compile(rules: &[Rule]) -> Result<Vec<Compiled>> {
    rules
        .iter()
        .map(|rule| {
            let pattern = rule.pattern.trim().trim_matches('/').to_owned();
            if pattern.is_empty() {
                return Err(Error::invalid(msg!("rule.empty")));
            }
            // Servers may ignore letter case, so protection must do the same.
            let matcher = GlobBuilder::new(&pattern)
                .literal_separator(true)
                .case_insensitive(true)
                .backslash_escape(false)
                .build()
                .map_err(|e| Error::invalid(msg!("rule.bad", pattern, error = e)))?
                .compile_matcher();
            let prefix = pattern
                .split('/')
                .take_while(|p| !p.contains(['*', '?', '[', '{']))
                .collect::<Vec<_>>()
                .join("/")
                .to_lowercase();
            Ok(Compiled { matcher, prefix, rule: rule.clone() })
        })
        .collect()
}

/// Returns the path followed by each of its ancestors.
fn lineage(path: &str) -> impl Iterator<Item = &str> {
    let mut next = Some(path);
    std::iter::from_fn(move || {
        let current = next?;
        next = current.rfind('/').map(|i| &current[..i]);
        Some(current)
    })
}

fn find<'a>(rules: &'a [Compiled], path: &str) -> Option<&'a Rule> {
    // Windows drops trailing dots and spaces, which would create an alias.
    let clean = path.split('/').map(|p| p.trim_end_matches(['.', ' '])).collect::<Vec<_>>().join("/");
    lineage(&clean).find_map(|p| rules.iter().find(|r| r.matcher.is_match(p))).map(|r| &r.rule)
}

impl Matcher {
    /// Rule that forbids changing `path` itself.
    pub fn protected(&self, path: &str) -> Option<&Rule> {
        find(&self.protect, path)
    }

    pub fn excluded(&self, path: &str) -> Option<&Rule> {
        find(&self.exclude, path)
    }

    /// Rule that forbids renaming or deleting the directory `path`.
    ///
    /// A pattern without a literal prefix may match anywhere below, so it
    /// blocks operations on whole directories unless `descendants` proves that
    /// no protected entry exists.
    pub fn protects_tree(&self, path: &str, descendants: Option<&[String]>) -> Option<&Rule> {
        if let Some(rule) = self.protected(path) {
            return Some(rule);
        }
        if let Some(list) = descendants {
            return list.iter().find_map(|p| self.protected(p));
        }
        let dir = format!("{}/", path.to_lowercase());
        self.protect
            .iter()
            .find(|r| {
                r.prefix.is_empty()
                    || format!("{}/", r.prefix).starts_with(&dir)
                    || dir.starts_with(&format!("{}/", r.prefix))
            })
            .map(|r| &r.rule)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matcher() -> Matcher {
        RuleSet {
            protect: vec![
                Rule::new(".env*", ""),
                Rule::new("storage", ""),
                Rule::new("**/*.key", ""),
                Rule::new("app/config/parameters.php", ""),
            ],
            exclude: vec![Rule::new("**/node_modules", "")],
        }
        .compile()
        .unwrap()
    }

    #[test]
    fn secrets_are_recognised_anywhere() {
        for path in [
            "/www/.env",
            ".ENV.local",
            "/a/.git/config",
            "/home/u/.ssh/known_hosts",
            "/www/wp-config.php.bak",
            "/x/dump.sql.gz",
        ] {
            assert!(is_sensitive(path), "{path}");
        }
        for path in ["/www/index.php", "/www/environment.php", "/www/keys.txt", "/"] {
            assert!(!is_sensitive(path), "{path}");
        }
    }

    #[test]
    fn protection_covers_descendants_and_aliases() {
        let m = matcher();
        for path in [".env", ".ENV.production", "storage/app/x.pdf", "Storage/a", "a/b/ssl.key", "storage./x"] {
            assert!(m.protected(path).is_some(), "{path}");
        }
        for path in ["app/.env.php/x", "app/storage", "environment"] {
            assert!(m.protected(path).is_none(), "{path}");
        }
        assert!(m.excluded("a/node_modules/b/c.js").is_some());
    }

    #[test]
    fn parent_directories_of_protected_files_cannot_be_moved() {
        let m = matcher();
        assert!(m.protects_tree("app", None).is_some());
        assert!(m.protects_tree("app/config", None).is_some());
        assert!(m.protects_tree("public", None).is_some(), "**/*.key may match below");
        assert!(m.protects_tree("public", Some(&["public/a.css".into()])).is_none());
        assert!(m.protects_tree("public", Some(&["public/tls.key".into()])).is_some());
    }

    #[test]
    fn single_star_stays_within_a_name() {
        let m = RuleSet { protect: vec![Rule::new("img/*.jpg", "")], exclude: vec![] }.compile().unwrap();
        assert!(m.protected("img/a.jpg").is_some());
        assert!(m.protected("img/x/a.jpg").is_none());
    }
}
