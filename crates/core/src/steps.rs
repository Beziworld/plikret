//! Work that accompanies sending files: commands on the server, releases kept
//! in separate directories and a check of the site.
//!
//! The steps are part of a plan, so a consent covers their exact content.

use serde::{Deserialize, Serialize};
use url::Url;

use crate::i18n::Message;
use crate::{Error, Result, path as paths};

/// Link to the release that serves the site.
pub const CURRENT: &str = "current";
/// Directory with all releases.
pub const RELEASES: &str = "releases";
/// Directory with files common to all releases.
pub const SHARED: &str = "shared";
/// Releases kept when nothing else was chosen.
pub const KEEP: usize = 5;
/// Length of a release name, which is the time of its preparation.
const NAME: usize = 14;

/// Address opened after a deployment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Check {
    pub url: String,
    /// Expected answer; without it every success is accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Text that has to appear in the answer.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub contains: String,
}

/// Releases in separate directories with a link to the current one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Releases {
    /// Number of releases left on the server.
    pub keep: usize,
    /// Paths that every release takes from the common directory.
    #[serde(default)]
    pub shared: Vec<String>,
    /// Commands started after the new release began to serve the site.
    #[serde(default)]
    pub live: Vec<String>,
}

impl Default for Releases {
    fn default() -> Self {
        Self { keep: KEEP, shared: Vec::new(), live: Vec::new() }
    }
}

/// Everything a target does besides sending files.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Steps {
    /// Commands started before the first change.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<String>,
    /// Commands started after all files are in place.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<Check>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub releases: Option<Releases>,
}

impl Steps {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether the steps need a shell on the server.
    pub fn needs_shell(&self) -> bool {
        !self.before.is_empty() || !self.after.is_empty() || self.releases.is_some()
    }

    /// Commands in the order in which they start.
    pub fn commands(&self) -> impl Iterator<Item = (Stage, &str)> {
        let live = self.releases.iter().flat_map(|r| &r.live).map(|c| (Stage::Live, c.as_str()));
        let before = self.before.iter().map(|c| (Stage::Before, c.as_str()));
        before.chain(self.after.iter().map(|c| (Stage::After, c.as_str()))).chain(live)
    }

    /// Rejects settings that could never work or that would escape the target.
    pub fn validate(&self) -> Result<()> {
        for (_, command) in self.commands() {
            if command.trim().is_empty() || command.chars().any(|c| c.is_control() && c != '\t') {
                return Err(Error::invalid(msg!("steps.bad_command", command = crate::text::printable(command))));
            }
        }
        if let Some(check) = &self.check {
            let url = Url::parse(&check.url).ok();
            let usable = |u: &Url| {
                matches!(u.scheme(), "http" | "https")
                    && u.host().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
            };
            if !url.as_ref().is_some_and(usable) || check.status.is_some_and(|s| !(100..600).contains(&s)) {
                return Err(Error::invalid(msg!("steps.bad_address", address = check.url)));
            }
        }
        if let Some(releases) = &self.releases {
            if releases.keep == 0 {
                return Err(Error::invalid(msg!("steps.bad_keep")));
            }
            for path in &releases.shared {
                if !is_relative(path) {
                    return Err(Error::invalid(msg!("steps.bad_shared", path)));
                }
            }
        }
        Ok(())
    }
}

fn is_relative(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && path.split('/').all(|part| paths::check_name(part).is_ok())
}

/// Moves the site from one release to another.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Switch {
    /// Directory with the releases and the link.
    pub root: String,
    /// Release that serves the site afterwards.
    pub id: String,
    /// Release that has to serve the site until then.
    pub from: Option<String>,
    /// The release already exists, so nothing is sent.
    #[serde(default)]
    pub back: bool,
}

impl Switch {
    pub fn directory(&self) -> String {
        format!("{}/{RELEASES}/{}", self.root.trim_end_matches('/'), self.id)
    }
}

/// Whether a directory was created as a release. Others are never removed.
pub fn is_release(name: &str) -> bool {
    name.len() == NAME && name.bytes().all(|b| b.is_ascii_digit())
}

/// Moment of a deployment at which a step takes place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    Before,
    /// Preparation of a release or a change of the current one.
    Release,
    After,
    /// Follows the change of the current release.
    Live,
    Check,
}

impl Stage {
    pub fn label(self) -> String {
        match self {
            Self::Before => t!("steps.before"),
            Self::Release => t!("steps.release"),
            Self::After => t!("steps.after"),
            Self::Live => t!("steps.live"),
            Self::Check => t!("steps.check"),
        }
    }
}

/// Result of a single step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub stage: Stage,
    /// Command, address or name of a release.
    pub what: String,
    /// End of the text written by the command.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    pub milliseconds: u64,
    pub error: Option<Message>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incorrect_steps_are_refused() {
        let releases = |shared: &str| Steps {
            releases: Some(Releases { shared: vec![shared.into()], ..Releases::default() }),
            ..Steps::default()
        };
        let check =
            |url: &str| Steps { check: Some(Check { url: url.into(), ..Check::default() }), ..Steps::default() };
        let command = |text: &str| Steps { before: vec![text.into()], ..Steps::default() };
        for good in
            [releases("storage"), releases("config/local.php"), check("https://example.com/up"), command("ls\t-l")]
        {
            good.validate().unwrap();
        }
        for bad in [
            releases("../x"),
            releases("/etc"),
            releases("a//b"),
            releases(""),
            check("ftp://example.com"),
            check("https://jan:tajne@example.com"),
            check("example.com"),
            command(" "),
            command("ls\nreboot"),
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_own_directories_are_releases() {
        assert!(is_release("20261230161500"));
        assert!(!is_release("2026123016150") && !is_release("20261230-61500") && !is_release("wersja"));
    }

    #[test]
    fn commands_are_listed_in_their_order() {
        let steps = Steps {
            before: vec!["a".into()],
            after: vec!["b".into()],
            releases: Some(Releases { live: vec!["c".into()], ..Releases::default() }),
            check: None,
        };
        assert_eq!(steps.commands().map(|c| c.1).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(serde_json::to_string(&Steps::default()).unwrap(), "{}");
    }
}
