//! Change planning.
//!
//! A plan is computed from two inventories, the last common state and the
//! rules. This module cannot write to a server; it only describes operations
//! together with the conditions under which they remain valid.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::i18n::Message;
use crate::model::{Entry, EntryKind, Location, Signature};
use crate::rules::{Rule, RuleSet};
use crate::steps::{Stage, Steps, Switch};
use crate::{Error, Result};

pub const SCHEMA_VERSION: u32 = 1;
const VALIDITY_MINUTES: i64 = 15;
/// Reason given for files that look identical without any history.
pub const SAME: &str = "reason.same";

/// Recursive listing of one side.
#[derive(Clone, Debug, Default)]
pub struct Inventory {
    pub entries: BTreeMap<String, Entry>,
    /// Directories that could not be read; their content is unknown.
    pub unreadable: BTreeMap<String, Message>,
}

impl Inventory {
    pub fn is_complete(&self) -> bool {
        self.unreadable.is_empty()
    }

    fn unknown(&self, path: &str) -> Option<&Message> {
        self.unreadable
            .iter()
            .find(|(dir, _)| dir.is_empty() || path == dir.as_str() || path.starts_with(&format!("{dir}/")))
            .map(|(_, reason)| reason)
    }
}

/// Reason that also survives a manual choice.
pub fn protected_by(rule: &Rule) -> Message {
    explain("reason.protected", rule)
}

fn explain(key: &'static str, rule: &Rule) -> Message {
    Message::new(key).with("pattern", &rule.pattern).nest("reason", rule.reason.clone())
}

/// Last common state of a pair of directories, keyed by relative path.
pub type Baseline = BTreeMap<String, (Signature, Signature)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Updates the target and leaves files that exist only there.
    Update,
    TwoWay,
    /// Update combined with explicitly limited deletions.
    Mirror,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ActionKind {
    Create,
    Replace,
    /// Copies in the opposite direction, used by two-way synchronisation.
    CreateBack,
    ReplaceBack,
    Delete,
    Conflict,
    Skip,
    /// The state of one side is unknown.
    Blocked,
    /// Sends the missing end of a file whose beginning is in the target.
    Resume,
    /// Saves the file under a free name next to the existing one.
    Rename,
}

impl Action {
    /// Decisions that a person can make about this file.
    pub fn choices(&self, mode: Mode) -> Vec<ActionKind> {
        let mut out = Vec::new();
        if matches!(self.kind, ActionKind::Conflict | ActionKind::Replace) {
            out.push(ActionKind::Replace);
            if mode == Mode::TwoWay && self.target.is_some() {
                out.push(ActionKind::ReplaceBack);
            }
            let shorter = self.source.as_ref().zip(self.target.as_ref()).is_some_and(|(a, b)| b.size < a.size);
            if self.resumable && shorter {
                out.push(ActionKind::Resume);
            }
            if self.spare.is_some() {
                out.push(ActionKind::Rename);
            }
        }
        if !out.is_empty() || self.kind == ActionKind::Blocked {
            out.push(ActionKind::Skip);
        }
        out
    }
}

impl ActionKind {
    /// Whether the source side is the one that changes.
    pub fn is_back(self) -> bool {
        matches!(self, Self::CreateBack | Self::ReplaceBack)
    }

    pub fn changes_something(self) -> bool {
        !matches!(self, Self::Conflict | Self::Skip | Self::Blocked)
    }
    pub fn label(self) -> String {
        match self {
            Self::Create => t!("action.create"),
            Self::Replace => t!("action.replace"),
            Self::CreateBack => t!("action.create_back"),
            Self::ReplaceBack => t!("action.replace_back"),
            Self::Delete => t!("action.delete"),
            Self::Conflict => t!("action.conflict"),
            Self::Skip => t!("action.skip"),
            Self::Blocked => t!("action.blocked"),
            Self::Resume => t!("action.resume"),
            Self::Rename => t!("action.rename"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub path: String,
    /// Path below the source root when it differs from `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub kind: ActionKind,
    pub size: u64,
    pub reason: Message,
    pub source: Option<Signature>,
    pub target: Option<Signature>,
    /// Line endings are converted on the way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub text: bool,
    /// Free path for [`ActionKind::Rename`], known only while deciding.
    #[serde(skip)]
    pub spare: Option<String>,
    /// The target can continue existing files, known only while deciding.
    #[serde(skip)]
    pub resumable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind", content = "id")]
pub enum Revision {
    Commit(String),
    /// Digest of the manifest of a finished package.
    Artifact(String),
    /// Files saved before the given deployment.
    Restore(Uuid),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub schema_version: u32,
    pub plan_id: Uuid,
    pub project_id: Option<Uuid>,
    /// Name of the project target, for example `prod`.
    #[serde(default)]
    pub target_id: Option<String>,
    /// Origin of the content other than a directory: a commit, an artifact or
    /// a deployment being reversed.
    #[serde(default)]
    pub revision: Option<Revision>,
    /// User-visible target name together with host, shown before consent.
    pub target_label: String,
    pub mode: Mode,
    pub source: Location,
    pub target: Location,
    /// Fingerprint of the profile, root and rules the plan was based on.
    pub policy: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub actions: Vec<Action>,
    #[serde(default, skip_serializing_if = "Steps::is_empty")]
    pub steps: Steps,
    /// The files belong to a release that has yet to serve the site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<Switch>,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub mode: Mode,
    /// Tolerated difference of modification times in seconds.
    pub tolerance: i64,
    /// Upper limits for deletions; zero disables them.
    pub max_deletes: usize,
    pub max_delete_percent: usize,
    /// Only chosen files are compared, so their share says nothing.
    pub chosen: bool,
}

impl Options {
    pub fn new(mode: Mode) -> Self {
        Self { mode, tolerance: 2, max_deletes: 0, max_delete_percent: 5, chosen: false }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub writes: usize,
    pub bytes: u64,
    pub deletes: usize,
    pub conflicts: usize,
    pub blocked: usize,
    pub skipped: usize,
}

/// Compares two sides and explains the decision for every path.
pub fn compare(
    source: &Inventory,
    target: &Inventory,
    baseline: &Baseline,
    rules: &RuleSet,
    options: Options,
) -> Result<Vec<Action>> {
    let rules = rules.compile()?;
    let mut paths: BTreeSet<&str> = source.entries.keys().map(String::as_str).collect();
    paths.extend(target.entries.keys().map(String::as_str));
    paths.extend(baseline.keys().map(String::as_str));
    for dir in source.unreadable.keys().chain(target.unreadable.keys()) {
        paths.insert(dir);
    }
    let collisions = case_collisions(source);

    let mut actions = Vec::new();
    for path in paths {
        let (a, b) = (source.entries.get(path), target.entries.get(path));
        let base = baseline.get(path);
        let (sig_a, sig_b) = (a.map(Entry::signature), b.map(Entry::signature));
        let mut push = |kind: ActionKind, size: u64, reason: Message| {
            actions.push(Action {
                path: path.to_owned(),
                from: None,
                kind,
                size,
                reason,
                source: sig_a.clone(),
                target: sig_b.clone(),
                text: false,
                spare: None,
                resumable: false,
            });
        };
        if let Some(rule) = rules.protected(path) {
            push(ActionKind::Skip, 0, explain("reason.protected", rule));
            continue;
        }
        if let Some(rule) = rules.excluded(path) {
            push(ActionKind::Skip, 0, explain("reason.excluded", rule));
            continue;
        }
        if let Some(reason) = source.unknown(path).or_else(|| target.unknown(path)) {
            push(ActionKind::Blocked, 0, Message::new("reason.unknown").nest("reason", reason.clone()));
            continue;
        }
        if collisions.contains(&path.to_lowercase()) {
            push(ActionKind::Conflict, 0, msg!("reason.case"));
            continue;
        }
        match (a, b) {
            (Some(a), Some(b)) if a.kind != b.kind => {
                push(ActionKind::Blocked, 0, msg!("reason.type"));
            }
            (Some(e), _) | (_, Some(e)) if e.kind == EntryKind::Dir => {}
            (Some(e), _) | (_, Some(e)) if e.kind != EntryKind::File => {
                push(ActionKind::Skip, 0, msg!("reason.special"));
            }
            (Some(a), Some(b)) => {
                let (kind, reason) = both(a, b, base, options);
                let size = match kind {
                    ActionKind::Replace => a.size,
                    ActionKind::ReplaceBack => b.size,
                    _ => 0,
                };
                push(kind, size, reason);
            }
            (Some(a), None) => match (base, options.mode) {
                (None, _) => push(ActionKind::Create, a.size, msg!("reason.new")),
                (Some(_), Mode::TwoWay) => push(ActionKind::Conflict, 0, msg!("reason.deleted_target")),
                (Some(_), _) => push(ActionKind::Create, a.size, msg!("reason.missing_target")),
            },
            (None, Some(b)) => match (options.mode, base) {
                (Mode::TwoWay, None) => push(ActionKind::CreateBack, b.size, msg!("reason.new_target")),
                (Mode::TwoWay, Some(_)) => push(ActionKind::Conflict, 0, msg!("reason.deleted_source")),
                (Mode::Mirror, _) => push(ActionKind::Delete, 0, msg!("reason.missing_source")),
                (Mode::Update, _) => push(ActionKind::Skip, 0, msg!("reason.only_target")),
            },
            (None, None) => {}
        }
    }
    if options.mode == Mode::Mirror {
        check_deletions(source, target, &actions, options)?;
    }
    Ok(actions)
}

fn both(a: &Entry, b: &Entry, base: Option<&(Signature, Signature)>, options: Options) -> (ActionKind, Message) {
    let (sig_a, sig_b) = (a.signature(), b.signature());
    if let Some((base_a, base_b)) = base {
        let (changed_a, changed_b) = (!base_a.same_state(&sig_a), !base_b.same_state(&sig_b));
        return match (changed_a, changed_b) {
            (false, false) => (ActionKind::Skip, msg!("reason.unchanged")),
            (true, false) => (ActionKind::Replace, msg!("reason.changed_source")),
            (true, true) => (ActionKind::Conflict, msg!("reason.changed_both")),
            (false, true) if options.mode == Mode::TwoWay => (ActionKind::ReplaceBack, msg!("reason.changed_target")),
            (false, true) => (ActionKind::Conflict, msg!("reason.foreign_change")),
        };
    }
    let same_time = match (a.modified, b.modified) {
        (Some(x), Some(y)) => (x - y).num_seconds().abs() <= options.tolerance,
        _ => false,
    };
    if a.size == b.size && same_time {
        (ActionKind::Skip, Message::new(SAME))
    } else if options.mode == Mode::TwoWay {
        (ActionKind::Conflict, msg!("reason.no_history"))
    } else if a.size != b.size {
        (ActionKind::Replace, msg!("reason.size"))
    } else {
        (ActionKind::Replace, msg!("reason.time"))
    }
}

/// Lower-case paths that occur more than once in the source.
fn case_collisions(source: &Inventory) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    source.entries.keys().map(|p| p.to_lowercase()).filter(|p| !seen.insert(p.clone())).collect()
}

fn check_deletions(source: &Inventory, target: &Inventory, actions: &[Action], options: Options) -> Result<()> {
    let deletes = actions.iter().filter(|a| a.kind == ActionKind::Delete).count();
    if deletes == 0 {
        return Ok(());
    }
    let files = |i: &Inventory| i.entries.values().filter(|e| e.kind == EntryKind::File).count();
    if !source.is_complete() || !target.is_complete() {
        return Err(Error::Protected(msg!("plan.incomplete")));
    }
    if files(source) == 0 && !options.chosen {
        return Err(Error::Protected(msg!("plan.empty_source")));
    }
    let share = if options.chosen { usize::MAX } else { files(target) * options.max_delete_percent / 100 };
    let limit = options.max_deletes.min(share);
    if deletes > limit {
        return Err(Error::Protected(msg!("plan.too_many_deletes", count = deletes, limit)));
    }
    Ok(())
}

impl Plan {
    /// Everything the plan does besides changing files, as labels and texts
    /// shown to the person who approves it.
    pub fn other_work(&self) -> Vec<(String, String)> {
        let mut rows = Vec::new();
        if let Some(Revision::Commit(id)) = &self.revision {
            rows.push((t!("git.commit"), id.clone()));
        }
        if let Some(s) = &self.release {
            rows.push((Stage::Release.label(), s.directory()));
            if let Some(r) = self.steps.releases.as_ref().filter(|_| !s.back) {
                rows.push((t!("steps.keep"), r.keep.to_string()));
                rows.extend(r.shared.iter().map(|path| (t!("steps.shared"), path.clone())));
            }
        }
        rows.extend(self.steps.commands().map(|(stage, command)| (stage.label(), command.to_owned())));
        if let Some(c) = &self.steps.check {
            rows.push((Stage::Check.label(), c.url.clone()));
            rows.extend(c.status.map(|s| (t!("steps.status"), s.to_string())));
            rows.extend(Some(&c.contains).filter(|t| !t.is_empty()).map(|t| (t!("steps.contains"), t.clone())));
        }
        rows
    }

    pub fn new(
        target_label: String,
        mode: Mode,
        source: Location,
        target: Location,
        policy: String,
        actions: Vec<Action>,
    ) -> Self {
        let created_at = Utc::now();
        Self {
            schema_version: SCHEMA_VERSION,
            plan_id: Uuid::new_v4(),
            project_id: None,
            target_id: None,
            revision: None,
            target_label,
            mode,
            source,
            target,
            policy,
            created_at,
            expires_at: created_at + Duration::minutes(VALIDITY_MINUTES),
            actions,
            steps: Steps::default(),
            release: None,
        }
    }

    /// Whether executing the plan has any effect.
    pub fn changes_something(&self) -> bool {
        self.actions.iter().any(|a| a.kind.changes_something()) || self.release.as_ref().is_some_and(|r| r.back)
    }

    pub fn summary(&self) -> Summary {
        let mut s = Summary::default();
        for a in &self.actions {
            match a.kind {
                ActionKind::Delete => s.deletes += 1,
                ActionKind::Conflict => s.conflicts += 1,
                ActionKind::Blocked => s.blocked += 1,
                ActionKind::Skip => s.skipped += 1,
                _ => {
                    s.writes += 1;
                    s.bytes += a.size;
                }
            }
        }
        s
    }

    /// Digest binding a consent to the exact content of the plan.
    pub fn digest(&self) -> Result<String> {
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(self)?)))
    }

    /// Checks everything that can be verified without contacting the server.
    pub fn check(&self, policy: &str, approved_digest: &str, now: DateTime<Utc>) -> Result<()> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(Error::invalid(msg!("plan.version", version = self.schema_version)));
        }
        if now >= self.expires_at {
            return Err(Error::Conflict(msg!("plan.expired")));
        }
        if self.policy != policy {
            return Err(Error::Conflict(msg!("plan.policy")));
        }
        if self.digest()? != approved_digest {
            return Err(Error::Consent(msg!("plan.altered")));
        }
        let s = self.summary();
        if s.conflicts + s.blocked > 0 {
            return Err(Error::Conflict(msg!("plan.unresolved", count = s.conflicts + s.blocked)));
        }
        Ok(())
    }

    /// Prepares a plan that deviates from this one only in the chosen paths.
    ///
    /// The result has a new identity, therefore it requires a new consent.
    pub fn with_decisions(&self, decisions: &BTreeMap<String, ActionKind>) -> Self {
        let mut plan = Self { plan_id: Uuid::new_v4(), ..self.clone() };
        for a in &mut plan.actions {
            let Some(&kind) = decisions.get(&a.path) else { continue };
            // An unknown state cannot be resolved by choice, only by reading it.
            let resolvable = a.kind != ActionKind::Blocked || kind == ActionKind::Skip;
            let possible = match kind {
                ActionKind::Create | ActionKind::Replace => a.source.is_some(),
                ActionKind::CreateBack | ActionKind::ReplaceBack => a.target.is_some(),
                ActionKind::Resume => match (&a.source, &a.target) {
                    (Some(source), Some(target)) => a.resumable && target.size < source.size,
                    _ => false,
                },
                ActionKind::Rename => a.source.is_some() && a.spare.is_some(),
                ActionKind::Skip => true,
                ActionKind::Delete | ActionKind::Conflict | ActionKind::Blocked => false,
            };
            // Rules win over a manual choice.
            let ruled =
                a.kind == ActionKind::Skip && (a.reason.is("reason.protected") || a.reason.is("reason.excluded"));
            if !resolvable || !possible || ruled {
                continue;
            }
            a.size = match kind {
                ActionKind::Create | ActionKind::Replace | ActionKind::Rename => {
                    a.source.as_ref().map_or(0, |s| s.size)
                }
                ActionKind::Resume => {
                    let size = |s: &Option<Signature>| s.as_ref().map_or(0, |s| s.size);
                    size(&a.source) - size(&a.target)
                }
                ActionKind::CreateBack | ActionKind::ReplaceBack => a.target.as_ref().map_or(0, |s| s.size),
                _ => 0,
            };
            // Continuing a file is possible only with identical bytes.
            a.text &= kind != ActionKind::Resume;
            if let (ActionKind::Rename, Some(spare)) = (kind, a.spare.take()) {
                let previous = std::mem::replace(&mut a.path, spare);
                a.from.get_or_insert(previous);
                a.target = None;
            }
            a.kind = kind;
            a.reason = msg!("reason.decision");
        }
        plan
    }
}

/// Fingerprint of everything that makes a consent specific to one target.
pub fn policy_fingerprint(parts: &[&str], rules: &RuleSet) -> Result<String> {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.update(serde_json::to_vec(rules)?);
    Ok(hex::encode(hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::Template;

    fn file(size: u64, time: i64) -> Entry {
        Entry {
            name: String::new(),
            kind: EntryKind::File,
            size,
            modified: DateTime::from_timestamp(time, 0),
            mode: None,
            version: None,
        }
    }
    fn inv(files: &[(&str, u64, i64)]) -> Inventory {
        Inventory { entries: files.iter().map(|(p, s, t)| ((*p).into(), file(*s, *t))).collect(), ..Default::default() }
    }
    fn base(files: &[(&str, u64, i64)]) -> Baseline {
        files.iter().map(|(p, s, t)| ((*p).into(), (file(*s, *t).signature(), file(*s, *t).signature()))).collect()
    }
    fn kinds(actions: &[Action]) -> BTreeMap<&str, ActionKind> {
        actions.iter().map(|a| (a.path.as_str(), a.kind)).collect()
    }
    fn run(a: &Inventory, b: &Inventory, base: &Baseline, mode: Mode) -> Vec<Action> {
        compare(a, b, base, &RuleSet::default(), Options::new(mode)).unwrap()
    }

    #[test]
    fn laravel_scenario_matches_the_specification() {
        let local = inv(&[
            ("app/Services/Tax.php", 8192, 100),
            ("resources/views/cart.blade.php", 12288, 100),
            ("routes/web.php", 4096, 100),
            (".env", 10, 100),
            (".git/config", 10, 100),
        ]);
        let server = inv(&[
            ("resources/views/cart.blade.php", 9000, 10),
            ("routes/web.php", 5000, 50),
            ("public/old.css", 5, 10),
            (".env", 20, 10),
            ("storage/app/invoice.pdf", 99, 10),
        ]);
        let common = base(&[("resources/views/cart.blade.php", 9000, 10), ("routes/web.php", 3000, 10)]);
        let rules = Template::by_id("laravel").unwrap().rules();
        let actions = compare(&local, &server, &common, &rules, Options::new(Mode::Update)).unwrap();
        let loc = |p: &str| Location { profile: None, path: p.into() };
        let plan = Plan::new("test".into(), Mode::Update, loc("a"), loc("b"), "p".into(), actions);
        let s = plan.summary();
        assert_eq!((s.writes, s.bytes, s.conflicts, s.skipped, s.deletes), (2, 20480, 1, 4, 0));
        assert!(matches!(plan.check("p", &plan.digest().unwrap(), Utc::now()), Err(Error::Conflict(_))));

        let resolved = plan.with_decisions(&BTreeMap::from([
            ("routes/web.php".into(), ActionKind::Replace),
            (".env".into(), ActionKind::Replace),
        ]));
        assert_eq!(resolved.summary().bytes, 24576);
        assert_eq!(kinds(&resolved.actions)[".env"], ActionKind::Skip, "protection wins over a choice");
        resolved.check("p", &resolved.digest().unwrap(), Utc::now()).unwrap();
        assert!(matches!(resolved.check("p", &plan.digest().unwrap(), Utc::now()), Err(Error::Consent(_))));
        assert!(matches!(resolved.check("inny", &resolved.digest().unwrap(), Utc::now()), Err(Error::Conflict(_))));
        assert!(resolved.check("p", &resolved.digest().unwrap(), resolved.expires_at).is_err());
    }

    #[test]
    fn two_way_never_propagates_deletions() {
        let common = base(&[("gone-b", 1, 1), ("gone-a", 1, 1), ("edit-b", 1, 1)]);
        let a = inv(&[("gone-b", 1, 1), ("edit-b", 1, 1), ("new-a", 3, 1), ("diff", 1, 1)]);
        let b = inv(&[("gone-a", 1, 1), ("edit-b", 2, 9), ("new-b", 4, 1), ("diff", 2, 1)]);
        let actions = run(&a, &b, &common, Mode::TwoWay);
        let k = kinds(&actions);
        assert_eq!(k["gone-a"], ActionKind::Conflict);
        assert_eq!(k["gone-b"], ActionKind::Conflict);
        assert_eq!(k["edit-b"], ActionKind::ReplaceBack);
        assert_eq!(k["new-a"], ActionKind::Create);
        assert_eq!(k["new-b"], ActionKind::CreateBack);
        assert_eq!(k["diff"], ActionKind::Conflict);
    }

    #[test]
    fn unreadable_branch_is_not_empty() {
        let a = inv(&[("x/1", 1, 1), ("y", 1, 1)]);
        let mut b = inv(&[]);
        b.unreadable.insert("x".into(), "odmowa".into());
        let actions = run(&a, &b, &Baseline::new(), Mode::Update);
        assert_eq!(kinds(&actions)["x/1"], ActionKind::Blocked);
        assert_eq!(kinds(&actions)["y"], ActionKind::Create);
    }

    #[test]
    fn mirror_deletes_only_within_limits() {
        let names: Vec<String> = (0..100).map(|i| format!("f{i:03}")).collect();
        let all: Vec<_> = names.iter().map(|n| (n.as_str(), 1, 1)).collect();
        let b = inv(&all);
        let mirror = |a: &Inventory, b: &Inventory, max| {
            compare(
                a,
                b,
                &Baseline::new(),
                &RuleSet::default(),
                Options { max_deletes: max, ..Options::new(Mode::Mirror) },
            )
        };
        assert!(mirror(&inv(&all[5..]), &b, 20).is_ok());
        assert!(mirror(&inv(&all[6..]), &b, 20).is_err(), "5% of 100 files");
        assert!(mirror(&inv(&all[1..]), &b, 0).is_err(), "disabled by default");
        assert!(mirror(&inv(&[]), &b, 1000).is_err(), "empty source");
        let mut partial = inv(&all[1..]);
        partial.unreadable.insert("z".into(), "błąd".into());
        assert!(mirror(&partial, &b, 20).is_err());
    }

    #[test]
    fn names_differing_only_in_case_conflict() {
        let a = inv(&[("A.txt", 1, 1), ("a.txt", 2, 1)]);
        let actions = run(&a, &inv(&[]), &Baseline::new(), Mode::Update);
        assert!(actions.iter().all(|x| x.kind == ActionKind::Conflict));
    }

    #[test]
    fn fingerprint_separates_adjacent_parts() {
        let r = RuleSet { protect: vec![Rule::new("a", "")], exclude: vec![] };
        assert_ne!(policy_fingerprint(&["ab", "c"], &r).unwrap(), policy_fingerprint(&["a", "bc"], &r).unwrap());
        assert_ne!(policy_fingerprint(&["ab"], &r).unwrap(), policy_fingerprint(&["ab"], &RuleSet::default()).unwrap());
    }
}
