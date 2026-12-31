//! Transactional storage of profiles, queue, history and baselines.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, Transaction as Tx, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::model::{AgentAccess, Deployment, Event, Operation, Profile, Project, Signature, Transfer, TransferState};
use crate::plan::{Baseline, Plan};
use crate::{Error, Result};

const SCHEMA: i64 = 1;

const TABLES: &str = "
CREATE TABLE profiles (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE projects (id TEXT PRIMARY KEY, data TEXT NOT NULL);
CREATE TABLE hosts (host TEXT PRIMARY KEY, key TEXT NOT NULL, fingerprint TEXT NOT NULL, added INTEGER NOT NULL);
CREATE TABLE transfers (
    id TEXT PRIMARY KEY, job TEXT NOT NULL, owner TEXT NOT NULL, state TEXT NOT NULL,
    priority INTEGER NOT NULL, created INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE INDEX transfers_state ON transfers (owner, state);
CREATE TABLE events (
    id INTEGER PRIMARY KEY, time INTEGER NOT NULL, job TEXT, profile TEXT, operation TEXT NOT NULL,
    path TEXT NOT NULL, size INTEGER NOT NULL, outcome TEXT NOT NULL, detail TEXT NOT NULL
);
CREATE INDEX events_time ON events (time);
CREATE TABLE baselines (
    pair TEXT NOT NULL, path TEXT NOT NULL, source TEXT NOT NULL, target TEXT NOT NULL,
    PRIMARY KEY (pair, path)
) WITHOUT ROWID;
CREATE TABLE plans (
    id TEXT PRIMARY KEY, created INTEGER NOT NULL, origin TEXT NOT NULL, state TEXT NOT NULL,
    digest TEXT NOT NULL, data TEXT NOT NULL
);
CREATE TABLE backups (id TEXT PRIMARY KEY, job TEXT NOT NULL, created INTEGER NOT NULL, data TEXT NOT NULL);
CREATE INDEX backups_job ON backups (job);
CREATE TABLE deployments (
    id TEXT PRIMARY KEY, project TEXT, target TEXT, started INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
";

pub struct Store {
    db: Mutex<Connection>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedHost {
    pub host: String,
    /// Public key in OpenSSH form or a certificate digest.
    pub key: String,
    pub fingerprint: String,
}

/// Changes of the site manager stored together or not at all.
#[derive(Default)]
pub struct SiteChanges {
    pub profiles: Vec<Profile>,
    pub removed_profiles: Vec<Uuid>,
    pub projects: Vec<Project>,
    pub removed_projects: Vec<Uuid>,
    /// Identities accepted by the user, which replace the remembered ones.
    pub hosts: Vec<TrustedHost>,
    pub removed_hosts: Vec<String>,
    pub settings: BTreeMap<String, serde_json::Value>,
}

/// State of a plan waiting for or carrying a human decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanState {
    Pending,
    Approved,
    Rejected,
    /// Execution has started; the consent cannot be used again.
    Used,
}

#[derive(Clone, Debug)]
pub struct StoredPlan {
    pub plan: Plan,
    /// Interface that created the plan, for example `mcp`.
    pub origin: String,
    pub state: PlanState,
    pub digest: String,
}

/// Content of a remote file saved before it was changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backup {
    pub id: Uuid,
    pub job: Uuid,
    pub created: DateTime<Utc>,
    pub profile: Option<Uuid>,
    /// Absolute path of the changed file.
    pub path: String,
    /// The same path below the root of the deployment.
    pub relative: String,
    /// `false` records that the file did not exist before the change.
    pub existed: bool,
    pub size: u64,
    pub sha256: String,
    /// State left by the change; restoring checks it to protect later edits.
    pub after: Option<Signature>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut db: Connection) -> Result<Self> {
        db.busy_timeout(Duration::from_secs(10))?;
        // Temporary structures stay in memory so nothing leaves the data directory.
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA temp_store = MEMORY; PRAGMA secure_delete = ON;",
        )?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        match version {
            0 => {
                tx.execute_batch(TABLES)?;
                tx.pragma_update(None, "user_version", SCHEMA)?;
            }
            SCHEMA => {}
            newer => return Err(Error::invalid(msg!("store.newer", version = newer))),
        }
        tx.commit()?;
        Ok(Self { db: Mutex::new(db) })
    }

    /// Runs a write that must survive a power failure.
    ///
    /// Ordinary writes, such as the progress of a queue, may lose the last
    /// moments but never damage the database.
    fn durably<T>(&self, write: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let db = self.db();
        db.execute_batch("PRAGMA synchronous = FULL")?;
        let result = write(&db);
        db.execute_batch("PRAGMA synchronous = NORMAL")?;
        Ok(result?)
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        // Every write is transactional, so a panic elsewhere leaves valid data.
        self.db.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // Profiles

    pub fn profiles(&self) -> Result<Vec<Profile>> {
        let mut list: Vec<Profile> = self.documents("SELECT data FROM profiles")?;
        list.sort_by_cached_key(|p| (!p.favorite, p.folder.to_lowercase(), p.name.to_lowercase()));
        Ok(list)
    }

    pub fn profile(&self, id: Uuid) -> Result<Profile> {
        self.document("SELECT data FROM profiles WHERE id = ?1", id)?
            .ok_or_else(|| Error::NotFound(msg!("store.profile")))
    }

    /// Finds a profile by identifier, name or `folder/name`.
    pub fn find_profile(&self, query: &str) -> Result<Profile> {
        if let Ok(id) = query.parse() {
            return self.profile(id);
        }
        let full = |p: &Profile| format!("{}/{}", p.folder, p.name);
        let mut found: Vec<_> = self.profiles()?.into_iter().filter(|p| p.name == query || full(p) == query).collect();
        match found.len() {
            1 => Ok(found.remove(0)),
            0 => Err(Error::NotFound(msg!("store.named_profile", name = query))),
            n => Err(Error::invalid(msg!("store.ambiguous", name = query, count = n))),
        }
    }

    pub fn save_profile(&self, profile: &Profile) -> Result<()> {
        self.transaction(|tx| put_profile(tx, profile))
    }

    /// Stores all profiles or none; `confirm` runs right before the commit.
    pub fn save_profiles(&self, profiles: &[Profile], confirm: impl FnOnce() -> Result<()>) -> Result<()> {
        self.transaction(|tx| {
            profiles.iter().try_for_each(|p| put_profile(tx, p))?;
            confirm()
        })
    }

    /// Mark of the current content, different after every change of the
    /// database made by this or another program.
    pub fn revision(&self) -> Result<Revision> {
        revision(&self.db())
    }

    /// Applies all changes or none; `confirm` runs right before the commit.
    ///
    /// Returns `false` without any change when the database is no longer in the
    /// state for which the changes were prepared. References between profiles and projects are checked on the final state,
    /// so the order of changes does not matter.
    pub fn change_sites(
        &self,
        changes: &SiteChanges,
        at: Revision,
        confirm: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        self.transaction(|tx| {
            if revision(tx)? != at {
                return Ok(false);
            }
            for id in &changes.removed_projects {
                tx.execute("DELETE FROM projects WHERE id = ?1", [id.to_string()])?;
            }
            for id in &changes.removed_profiles {
                tx.execute("DELETE FROM profiles WHERE id = ?1", [id.to_string()])?;
            }
            changes.profiles.iter().try_for_each(|p| put_profile(tx, p))?;
            for project in &changes.projects {
                project.targets.values().try_for_each(|t| t.rules.compile().map(drop))?;
                tx.execute(
                    "INSERT OR REPLACE INTO projects (id, data) VALUES (?1, ?2)",
                    params![project.id.to_string(), serde_json::to_string(project)?],
                )?;
            }
            for host in &changes.removed_hosts {
                tx.execute("DELETE FROM hosts WHERE host = ?1", [host])?;
            }
            for host in &changes.hosts {
                tx.execute(
                    "INSERT OR REPLACE INTO hosts VALUES (?1, ?2, ?3, ?4)",
                    params![host.host, host.key, host.fingerprint, Utc::now().timestamp()],
                )?;
            }
            for (key, value) in &changes.settings {
                tx.execute("INSERT OR REPLACE INTO settings VALUES (?1, ?2)", params![key, value.to_string()])?;
            }
            check_references(tx)?;
            confirm()?;
            Ok(true)
        })
    }

    pub fn delete_profile(&self, id: Uuid) -> Result<()> {
        let used = self.projects()?.into_iter().find(|p| p.targets.values().any(|t| t.profile == id));
        if let Some(project) = used {
            return Err(Error::Conflict(msg!("store.used_by_project", name = project.name)));
        }
        if let Some(p) = self.profiles()?.into_iter().find(|p| p.jump == Some(id)) {
            return Err(Error::Conflict(msg!("store.used_as_jump", name = p.name)));
        }
        self.db().execute("DELETE FROM profiles WHERE id = ?1", [id.to_string()])?;
        Ok(())
    }

    // Projects

    pub fn projects(&self) -> Result<Vec<Project>> {
        let mut list: Vec<Project> = self.documents("SELECT data FROM projects")?;
        list.sort_by_cached_key(|p| p.name.to_lowercase());
        Ok(list)
    }

    pub fn find_project(&self, query: &str) -> Result<Project> {
        self.projects()?
            .into_iter()
            .find(|p| p.name == query || p.id.to_string() == query)
            .ok_or_else(|| Error::NotFound(msg!("store.named_project", name = query)))
    }

    pub fn save_project(&self, project: &Project) -> Result<()> {
        for target in project.targets.values() {
            self.profile(target.profile)?;
            target.rules.compile()?;
        }
        self.db().execute(
            "INSERT OR REPLACE INTO projects (id, data) VALUES (?1, ?2)",
            params![project.id.to_string(), serde_json::to_string(project)?],
        )?;
        Ok(())
    }

    pub fn delete_project(&self, id: Uuid) -> Result<()> {
        self.db().execute("DELETE FROM projects WHERE id = ?1", [id.to_string()])?;
        Ok(())
    }

    // Trusted hosts

    pub fn trusted_host(&self, host: &str) -> Result<Option<TrustedHost>> {
        Ok(self
            .db()
            .query_row("SELECT host, key, fingerprint FROM hosts WHERE host = ?1", [host], host_row)
            .optional()?)
    }

    pub fn trusted_hosts(&self) -> Result<Vec<TrustedHost>> {
        let db = self.db();
        let mut query = db.prepare("SELECT host, key, fingerprint FROM hosts ORDER BY host")?;
        Ok(query.query_map([], host_row)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Remembers a new identity. A different known key must be forgotten first,
    /// which keeps replacing it a separate decision.
    pub fn trust_host(&self, host: &TrustedHost) -> Result<()> {
        let known = self.trusted_host(&host.host)?;
        if let Some(known) = known.filter(|k| k.key != host.key) {
            return Err(Error::HostChanged {
                host: host.host.clone(),
                known: known.fingerprint,
                presented: host.fingerprint.clone(),
            });
        }
        self.db().execute(
            "INSERT OR IGNORE INTO hosts VALUES (?1, ?2, ?3, ?4)",
            params![host.host, host.key, host.fingerprint, Utc::now().timestamp()],
        )?;
        Ok(())
    }

    pub fn forget_host(&self, host: &str) -> Result<()> {
        self.db().execute("DELETE FROM hosts WHERE host = ?1", [host])?;
        Ok(())
    }

    // Queue

    pub fn save_transfers(&self, owner: &str, transfers: &[Transfer]) -> Result<()> {
        self.transaction(|tx| {
            // An existing row is updated in place: its number decides the order
            // of transfers created within the same millisecond.
            let mut insert = tx.prepare_cached(
                "INSERT INTO transfers (id, job, owner, state, priority, created, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (id) DO UPDATE SET job = excluded.job, owner = excluded.owner, state = excluded.state,
                 priority = excluded.priority, created = excluded.created, data = excluded.data",
            )?;
            for t in transfers {
                insert.execute(params![
                    t.id.to_string(),
                    t.job.to_string(),
                    owner,
                    name(t.state)?,
                    t.priority,
                    t.created.timestamp_millis(),
                    serde_json::to_string(t)?
                ])?;
            }
            Ok(())
        })
    }

    pub fn transfers(&self, owner: &str) -> Result<Vec<Transfer>> {
        let db = self.db();
        let mut query =
            db.prepare("SELECT data FROM transfers WHERE owner = ?1 ORDER BY priority DESC, created, rowid")?;
        let rows = query.query_map([owner], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        parse_all(&rows)
    }

    /// Moves changes from the write-ahead log into the database file.
    pub fn checkpoint(&self) -> Result<()> {
        let busy: i64 = self.db().query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        if busy == 0 { Ok(()) } else { Err(Error::Conflict(msg!("store.busy"))) }
    }

    /// Access of agents to servers; a missing entry means none.
    pub fn agent_access(&self) -> Result<BTreeMap<Uuid, AgentAccess>> {
        Ok(self.setting("agent-access")?.unwrap_or_default())
    }

    pub fn set_agent_access(&self, profile: Uuid, access: AgentAccess) -> Result<()> {
        let mut all = self.agent_access()?;
        all.insert(profile, access);
        self.set_setting("agent-access", &all)
    }

    /// Names of queues that contain transfers.
    pub fn transfer_owners(&self) -> Result<Vec<String>> {
        let db = self.db();
        let mut query = db.prepare("SELECT DISTINCT owner FROM transfers ORDER BY owner")?;
        Ok(query.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Returns unfinished work of a previous run in a state safe to continue.
    pub fn recover_transfers(&self, owner: &str) -> Result<Vec<Transfer>> {
        let mut list = self.transfers(owner)?;
        let mut changed = Vec::new();
        for t in list.iter_mut().filter(|t| t.state == TransferState::Running) {
            t.state = TransferState::Paused;
            t.error = Some(msg!("transfer.interrupted"));
            changed.push(t.clone());
        }
        self.save_transfers(owner, &changed)?;
        Ok(list)
    }

    pub fn clear_finished_transfers(&self, owner: &str) -> Result<()> {
        self.transaction(|tx| {
            for state in [TransferState::Done, TransferState::Skipped, TransferState::Cancelled] {
                tx.execute("DELETE FROM transfers WHERE owner = ?1 AND state = ?2", params![owner, name(state)?])?;
            }
            Ok(())
        })
    }

    // Journal

    pub fn log(&self, events: &[Event]) -> Result<()> {
        self.transaction(|tx| {
            let mut insert = tx.prepare_cached(
                "INSERT INTO events (time, job, profile, operation, path, size, outcome, detail) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for e in events {
                insert.execute(params![
                    e.time.timestamp_millis(),
                    e.job.map(|i| i.to_string()),
                    e.profile.map(|i| i.to_string()),
                    name(e.operation)?,
                    mask(&e.path),
                    i64::try_from(e.size).unwrap_or(i64::MAX),
                    name(e.outcome)?,
                    if e.detail.is_empty() { String::new() } else { serde_json::to_string(&e.detail.clone().map(&mask))? }
                ])?;
            }
            Ok(())
        })
    }

    /// Latest events first; `query` filters by path and by displayed names of
    /// operations and outcomes.
    pub fn events(&self, query: &str, limit: usize) -> Result<Vec<Event>> {
        let db = self.db();
        let mut statement = db.prepare(
            "SELECT time, job, profile, operation, path, size, outcome, detail FROM events
             WHERE ?1 = '' OR instr(lower(path), lower(?1)) > 0
                OR operation IN (SELECT value FROM json_each(?3)) OR outcome IN (SELECT value FROM json_each(?4))
             ORDER BY id DESC LIMIT ?2",
        )?;
        let wanted = query.to_lowercase();
        let matching = |label: String| label.to_lowercase().contains(&wanted);
        let operations: Vec<_> = Operation::ALL.into_iter().filter(|o| matching(o.label())).collect();
        let outcomes: Vec<_> = TransferState::ALL.into_iter().filter(|o| matching(o.label())).collect();
        let (operations, outcomes) = (serde_json::to_string(&operations)?, serde_json::to_string(&outcomes)?);
        let id = |v: Option<String>| v.and_then(|s| s.parse().ok());
        let rows = statement.query_map(
            params![query, i64::try_from(limit).unwrap_or(i64::MAX), operations, outcomes],
            |r| {
                Ok(Event {
                    time: DateTime::from_timestamp_millis(r.get(0)?).unwrap_or_default(),
                    job: id(r.get(1)?),
                    profile: id(r.get(2)?),
                    operation: from_name(3, r.get(3)?)?,
                    path: r.get(4)?,
                    size: r.get::<_, i64>(5)?.unsigned_abs(),
                    outcome: from_name(6, r.get(6)?)?,
                    detail: r.get::<_, String>(7).map(|d| serde_json::from_str(&d).unwrap_or_default())?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Removes old history; the active queue and backups are not affected.
    pub fn prune_events(&self, before: DateTime<Utc>) -> Result<usize> {
        Ok(self.db().execute("DELETE FROM events WHERE time < ?1", [before.timestamp_millis()])?)
    }

    // Baselines

    pub fn baseline(&self, pair: &str) -> Result<Baseline> {
        let db = self.db();
        let mut query = db.prepare("SELECT path, source, target FROM baselines WHERE pair = ?1")?;
        let rows = query
            .query_map([pair], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(path, a, b)| Ok((path, (serde_json::from_str(&a)?, serde_json::from_str(&b)?))))
            .collect()
    }

    /// Records agreement of selected paths; `None` forgets the path.
    pub fn update_baseline(&self, pair: &str, items: &BTreeMap<String, Option<(Signature, Signature)>>) -> Result<()> {
        self.transaction(|tx| {
            for (path, state) in items {
                match state {
                    Some((a, b)) => tx.execute(
                        "INSERT OR REPLACE INTO baselines VALUES (?1, ?2, ?3, ?4)",
                        params![pair, path, serde_json::to_string(a)?, serde_json::to_string(b)?],
                    )?,
                    None => tx.execute("DELETE FROM baselines WHERE pair = ?1 AND path = ?2", params![pair, path])?,
                };
            }
            Ok(())
        })
    }

    // Plans and consents

    pub fn save_plan(&self, plan: &Plan, origin: &str) -> Result<String> {
        let digest = plan.digest()?;
        self.db().execute(
            "INSERT INTO plans VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                plan.plan_id.to_string(),
                plan.created_at.timestamp_millis(),
                origin,
                "pending",
                digest,
                serde_json::to_string(plan)?
            ],
        )?;
        Ok(digest)
    }

    pub fn plan(&self, id: Uuid) -> Result<StoredPlan> {
        self.plans_where("WHERE id = ?1", &id.to_string())?.pop().ok_or_else(|| Error::NotFound(msg!("store.plan")))
    }

    pub fn pending_plans(&self) -> Result<Vec<StoredPlan>> {
        let now = Utc::now();
        let mut plans = self.plans_where("WHERE state = ?1 ORDER BY created", "pending")?;
        plans.retain(|p| p.plan.expires_at > now);
        Ok(plans)
    }

    /// Plans with a consent that were not executed yet.
    pub fn approved_plans(&self) -> Result<Vec<StoredPlan>> {
        let now = Utc::now();
        let mut plans = self.plans_where("WHERE state = ?1 ORDER BY created", "approved")?;
        plans.retain(|p| p.plan.expires_at > now);
        Ok(plans)
    }

    /// Rejects plans of one origin that still wait for a decision.
    pub fn withdraw_plans(&self, origin: &str) -> Result<()> {
        self.db().execute("UPDATE plans SET state = 'rejected' WHERE origin = ?1 AND state = 'pending'", [origin])?;
        Ok(())
    }

    /// Records a decision for the exact content identified by `digest`.
    pub fn decide_plan(&self, id: Uuid, digest: &str, approve: bool) -> Result<()> {
        let next = if approve { "approved" } else { "rejected" };
        let changed = self.db().execute(
            "UPDATE plans SET state = ?3 WHERE id = ?1 AND digest = ?2 AND state = 'pending'",
            params![id.to_string(), digest, next],
        )?;
        if changed == 1 { Ok(()) } else { Err(Error::Conflict(msg!("plan.decided"))) }
    }

    /// Consumes a consent so that it authorises exactly one execution.
    pub fn consume_plan(&self, id: Uuid) -> Result<StoredPlan> {
        let stored = self.plan(id)?;
        let changed = self.durably(|db| {
            db.execute("UPDATE plans SET state = 'used' WHERE id = ?1 AND state = 'approved'", [id.to_string()])
        })?;
        match (changed, stored.state) {
            (1, _) => Ok(stored),
            (_, PlanState::Pending) => Err(Error::Consent(msg!("plan.pending"))),
            (_, PlanState::Rejected) => Err(Error::Consent(msg!("plan.rejected"))),
            _ => Err(Error::Conflict(msg!("plan.used"))),
        }
    }

    fn plans_where(&self, condition: &str, value: &str) -> Result<Vec<StoredPlan>> {
        let db = self.db();
        let mut query = db.prepare(&format!("SELECT data, origin, state, digest FROM plans {condition}"))?;
        let rows = query
            .query_map([value], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(data, origin, state, digest)| {
                let plan = serde_json::from_str(&data)?;
                let state = serde_json::from_value(serde_json::Value::String(state))?;
                Ok(StoredPlan { plan, origin, state, digest })
            })
            .collect()
    }

    // Backups

    /// Stores all records or none, before the described changes begin.
    pub fn save_backups(&self, backups: &[Backup]) -> Result<()> {
        let rows = backups.iter().map(|b| Ok((b, serde_json::to_string(b)?))).collect::<Result<Vec<_>>>()?;
        self.durably(|db| {
            let tx = db.unchecked_transaction()?;
            for (b, data) in &rows {
                tx.prepare_cached("INSERT OR REPLACE INTO backups VALUES (?1, ?2, ?3, ?4)")?.execute(params![
                    b.id.to_string(),
                    b.job.to_string(),
                    b.created.timestamp_millis(),
                    data
                ])?;
            }
            tx.commit()
        })
    }

    pub fn backups(&self) -> Result<Vec<Backup>> {
        self.documents("SELECT data FROM backups ORDER BY created DESC")
    }

    pub fn backups_of(&self, job: Uuid) -> Result<Vec<Backup>> {
        let db = self.db();
        let mut query = db.prepare("SELECT data FROM backups WHERE job = ?1")?;
        let rows =
            query.query_map([job.to_string()], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        parse_all(&rows)
    }

    // Deployments

    pub fn save_deployment(&self, d: &Deployment) -> Result<()> {
        self.db().execute(
            "INSERT OR REPLACE INTO deployments VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                d.id.to_string(),
                d.project.map(|p| p.to_string()),
                d.target_id,
                d.started.timestamp_millis(),
                serde_json::to_string(d)?
            ],
        )?;
        Ok(())
    }

    pub fn deployment(&self, id: Uuid) -> Result<Deployment> {
        self.document("SELECT data FROM deployments WHERE id = ?1", id)?
            .ok_or_else(|| Error::NotFound(msg!("store.deployment")))
    }

    /// Latest deployments first, optionally of one project and target.
    pub fn deployments(&self, project: Option<Uuid>, target: Option<&str>, limit: usize) -> Result<Vec<Deployment>> {
        let db = self.db();
        let mut query = db.prepare(
            "SELECT data FROM deployments WHERE (?1 IS NULL OR project = ?1) AND (?2 IS NULL OR target = ?2)
             ORDER BY started DESC, rowid DESC LIMIT ?3",
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = query
            .query_map(params![project.map(|p| p.to_string()), target, limit], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        parse_all(&rows)
    }

    pub fn delete_backup(&self, id: Uuid) -> Result<()> {
        self.db().execute("DELETE FROM backups WHERE id = ?1", [id.to_string()])?;
        Ok(())
    }

    // Settings

    pub fn setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let text: Option<String> =
            self.db().query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).optional()?;
        text.map(|t| Ok(serde_json::from_str(&t)?)).transpose()
    }

    pub fn set_setting<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        self.db()
            .execute("INSERT OR REPLACE INTO settings VALUES (?1, ?2)", params![key, serde_json::to_string(value)?])?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> Result<()> {
        self.db().execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    /// All values whose keys begin with a prefix.
    pub fn settings_with<T: DeserializeOwned>(&self, prefix: &str) -> Result<Vec<T>> {
        let db = self.db();
        let mut query = db.prepare("SELECT value FROM settings WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key")?;
        let rows = query.query_map([prefix], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        parse_all(&rows)
    }

    fn transaction<T>(&self, work: impl FnOnce(&Tx<'_>) -> Result<T>) -> Result<T> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result = work(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    fn documents<T: DeserializeOwned>(&self, sql: &str) -> Result<Vec<T>> {
        let db = self.db();
        let mut query = db.prepare(sql)?;
        let rows = query.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        parse_all(&rows)
    }

    fn document<T: DeserializeOwned>(&self, sql: &str, id: Uuid) -> Result<Option<T>> {
        let text: Option<String> = self.db().query_row(sql, [id.to_string()], |r| r.get(0)).optional()?;
        text.map(|t| Ok(serde_json::from_str(&t)?)).transpose()
    }
}

/// Refuses a state in which a project or a jump host points to nothing.
/// See [`Store::revision`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Revision {
    /// Changes with every commit of another connection.
    others: i64,
    /// Rows changed by this connection.
    own: i64,
}

fn revision(db: &Connection) -> Result<Revision> {
    Ok(Revision {
        others: db.query_row("PRAGMA data_version", [], |r| r.get(0))?,
        own: db.query_row("SELECT total_changes()", [], |r| r.get(0))?,
    })
}

fn check_references(tx: &Tx<'_>) -> Result<()> {
    let read = |sql: &str| -> Result<Vec<String>> {
        let mut query = tx.prepare(sql)?;
        Ok(query.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    };
    let profiles: Vec<Profile> = parse_all(&read("SELECT data FROM profiles")?)?;
    let projects: Vec<Project> = parse_all(&read("SELECT data FROM projects")?)?;
    let known: std::collections::HashSet<_> = profiles.iter().map(|p| p.id).collect();
    if let Some(p) = profiles.iter().find(|p| p.jump.is_some_and(|j| !known.contains(&j))) {
        return Err(Error::Conflict(msg!("store.used_as_jump", name = p.name)));
    }
    if let Some(p) = projects.iter().find(|p| p.targets.values().any(|t| !known.contains(&t.profile))) {
        return Err(Error::Conflict(msg!("store.used_by_project", name = p.name)));
    }
    Ok(())
}

fn put_profile(tx: &Tx<'_>, profile: &Profile) -> Result<()> {
    profile.validate()?;
    tx.execute(
        "INSERT OR REPLACE INTO profiles (id, data) VALUES (?1, ?2)",
        params![profile.id.to_string(), serde_json::to_string(profile)?],
    )?;
    Ok(())
}

fn parse_all<T: DeserializeOwned>(rows: &[String]) -> Result<Vec<T>> {
    rows.iter().map(|t| Ok(serde_json::from_str(t)?)).collect()
}

fn host_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TrustedHost> {
    Ok(TrustedHost { host: r.get(0)?, key: r.get(1)?, fingerprint: r.get(2)? })
}

/// Stored code of an enumeration value.
fn name(value: impl serde::Serialize) -> Result<String> {
    Ok(serde_json::to_value(value)?.as_str().unwrap_or_default().to_owned())
}

fn from_name<T: serde::de::DeserializeOwned>(column: usize, code: String) -> rusqlite::Result<T> {
    serde_json::from_value(code.into())
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(e)))
}

/// Removes credentials embedded in addresses and query strings.
pub fn mask(text: &str) -> String {
    use std::sync::LazyLock;
    static USERINFO: LazyLock<Option<regex::Regex>> =
        LazyLock::new(|| regex::Regex::new(r"(?i)([a-z][a-z0-9+.-]*://)[^/@\s]+@").ok());
    static SECRET: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\b(x-amz-[a-z-]+|signature|password|passwd|token|secret|authorization)(\s*[=:]\s*)(basic |bearer )?[^\s&;,]+").ok()
    });
    let mut out = text.to_owned();
    if let Some(r) = USERINFO.as_ref() {
        out = r.replace_all(&out, "$1***@").into_owned();
    }
    if let Some(r) = SECRET.as_ref() {
        out = r.replace_all(&out, "$1$2***").into_owned();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Location, Protocol};
    use crate::plan::Mode;

    fn event(path: &str, outcome: TransferState) -> Event {
        Event {
            time: Utc::now(),
            job: None,
            profile: None,
            operation: Operation::Upload,
            path: path.into(),
            size: 1,
            outcome,
            detail: msg!("error.connection", what = "https://ala:sekret@h/"),
        }
    }

    #[test]
    fn failed_confirmation_leaves_no_profiles() {
        let s = Store::in_memory().unwrap();
        let p = Profile::new("a", Protocol::Sftp, "h");
        assert!(s.save_profiles(std::slice::from_ref(&p), || Err(Error::Cancelled)).is_err());
        assert!(s.profiles().unwrap().is_empty());
        s.save_profiles(&[p], || Ok(())).unwrap();
        assert_eq!(s.find_profile("a").unwrap().host, "h");
    }

    #[test]
    fn changed_host_key_is_never_replaced_implicitly() {
        let s = Store::in_memory().unwrap();
        let host =
            |key: &str| TrustedHost { host: "[h]:22".into(), key: key.into(), fingerprint: format!("SHA256:{key}") };
        s.trust_host(&host("A")).unwrap();
        s.trust_host(&host("A")).unwrap();
        assert!(matches!(s.trust_host(&host("B")), Err(Error::HostChanged { .. })));
        assert_eq!(s.trusted_host("[h]:22").unwrap().unwrap().key, "A");
    }

    #[test]
    fn consent_is_single_use_and_bound_to_content() {
        let s = Store::in_memory().unwrap();
        let loc = Location { profile: None, path: "x".into() };
        let plan = Plan::new("t".into(), Mode::Update, loc.clone(), loc, "p".into(), vec![]);
        let digest = s.save_plan(&plan, "mcp").unwrap();
        assert!(matches!(s.consume_plan(plan.plan_id), Err(Error::Consent(_))));
        assert!(s.decide_plan(plan.plan_id, "inny", true).is_err());
        s.decide_plan(plan.plan_id, &digest, true).unwrap();
        assert_eq!(s.consume_plan(plan.plan_id).unwrap().plan, plan);
        assert!(matches!(s.consume_plan(plan.plan_id), Err(Error::Conflict(_))));
    }

    #[test]
    fn interrupted_transfers_come_back_paused_for_their_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        let loc = |p: &str| Location { profile: None, path: p.into() };
        let mut t = Transfer::new(Uuid::new_v4(), loc("a"), loc("b"), 10);
        t.state = TransferState::Running;
        t.offset = 5;
        Store::open(&path).unwrap().save_transfers("okno", &[t]).unwrap();
        let s = Store::open(&path).unwrap();
        assert!(s.recover_transfers("cli").unwrap().is_empty());
        let list = s.recover_transfers("okno").unwrap();
        assert_eq!((list[0].state, list[0].offset), (TransferState::Paused, 5));
    }

    #[test]
    fn saving_a_transfer_again_keeps_its_place() {
        let s = Store::in_memory().unwrap();
        let loc = |p: &str| Location { profile: None, path: p.into() };
        let mut list = ["a", "b", "c"].map(|name| Transfer::new(Uuid::new_v4(), loc(name), loc(name), 1));
        // Transfers of one job are often created within the same millisecond.
        let created = list[0].created;
        list.iter_mut().for_each(|t| t.created = created);
        s.save_transfers("test", &list).unwrap();
        list[0].offset = 1;
        s.save_transfers("test", &list[..1]).unwrap();
        assert_eq!(s.transfers("test").unwrap(), list);
    }

    #[test]
    fn journal_filters_and_masks() {
        let s = Store::in_memory().unwrap();
        s.log(&[
            event("/a.php", TransferState::Failed),
            event("https://jan:tajne@h/x?X-Amz-Signature=abc123&y=1", TransferState::Done),
        ])
        .unwrap();
        assert_eq!(s.events("błąd", 10).unwrap().len(), 1);
        assert_eq!(s.events("wysłanie", 10).unwrap().len(), 2);
        let all = format!("{:?}", s.events("", 10).unwrap());
        assert!(
            !all.contains("tajne") && !all.contains("abc123") && !all.contains("sekret") && all.contains("y=1"),
            "{all}"
        );
        assert!(!mask("Authorization: Basic YWJj").contains("YWJj"));
    }
}
