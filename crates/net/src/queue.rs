//! Queue of transfers with persistence, limits and retries.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Utc;
use plikret_core::flow::Retry;
use plikret_core::model::{Event, Location, Operation, Overwrite, Profile, Signature, Transfer, TransferState};
use plikret_core::{Error, Result};
use tokio::sync::Notify;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::engine::{self, Progress};
use crate::hub::{self, DEFAULT_PER_HOST, FULL_LOAD, Hub, lock};

pub const DEFAULT_PARALLEL: usize = 4;

struct Running {
    cancel: CancellationToken,
    progress: Arc<Progress>,
    hosts: Vec<(Uuid, u32)>,
}

/// Attempts of a transfer that did not bring it any further.
struct Trouble {
    since: Instant,
    failures: u32,
    offset: u64,
}

#[derive(Default)]
struct State {
    items: Vec<Transfer>,
    index: HashMap<Uuid, usize>,
    /// Queued items in the order of execution.
    order: BTreeSet<(Reverse<i32>, usize)>,
    running: HashMap<Uuid, Running>,
    /// Transfers waiting before another attempt.
    delayed: HashMap<Uuid, Instant>,
    troubles: HashMap<Uuid, Trouble>,
    /// Requests that change the outcome of a running transfer.
    dropped: HashSet<Uuid>,
}

impl State {
    /// Decides whether a transfer that lost its connection is repeated.
    fn repeat(&mut self, t: &Transfer, retry: Retry) -> Option<Instant> {
        let now = Instant::now();
        let fresh = Trouble { since: now, failures: 0, offset: t.offset };
        let trouble = self.troubles.entry(t.id).or_insert(fresh);
        if t.offset > trouble.offset {
            // Every connection that moved the file forward gives new attempts.
            *trouble = Trouble { since: now, failures: 0, offset: t.offset };
        }
        trouble.failures += 1;
        Some(now + retry.pause(trouble.failures, trouble.since.elapsed())?)
    }

    fn reindex(&mut self) {
        self.index = self.items.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
        let queued = self.items.iter().enumerate().filter(|(_, t)| t.state == TransferState::Queued);
        self.order = queued.map(|(i, t)| (Reverse(t.priority), i)).collect();
    }

    /// Changes an item and its place in the order.
    fn change<R>(&mut self, id: Uuid, change: impl FnOnce(&mut Transfer) -> R) -> Option<(R, Transfer)> {
        let &i = self.index.get(&id)?;
        let t = self.items.get_mut(i)?;
        self.order.remove(&(Reverse(t.priority), i));
        let result = change(t);
        if t.state == TransferState::Queued {
            self.order.insert((Reverse(t.priority), i));
        }
        Some((result, t.clone()))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub waiting: usize,
    pub running: usize,
    pub finished: usize,
    pub attention: usize,
    pub bytes_left: u64,
    /// Waiting transfers that will be repeated after a lost connection.
    pub delayed: usize,
}

pub struct Queue {
    hub: Arc<Hub>,
    owner: String,
    state: Mutex<State>,
    wake: Notify,
    changed: Notify,
    parallel: AtomicUsize,
    retry: Mutex<Retry>,
    revision: AtomicU64,
    on_change: Box<dyn Fn() + Send + Sync>,
}

impl Queue {
    /// Restores the queue of `owner` and starts the scheduler.
    pub fn start(hub: Arc<Hub>, owner: &str, on_change: impl Fn() + Send + Sync + 'static) -> Result<Arc<Self>> {
        let mut state = State { items: hub.store.recover_transfers(owner)?, ..State::default() };
        state.reindex();
        let queue = Arc::new(Self {
            hub,
            owner: owner.into(),
            state: Mutex::new(state),
            wake: Notify::new(),
            changed: Notify::new(),
            parallel: AtomicUsize::new(DEFAULT_PARALLEL),
            retry: Mutex::default(),
            revision: AtomicU64::new(0),
            on_change: Box::new(on_change),
        });
        tokio::spawn(schedule(Arc::downgrade(&queue)));
        queue.wake.notify_one();
        Ok(queue)
    }

    pub fn set_parallel(&self, count: usize) {
        self.parallel.store(count.clamp(1, 16), Ordering::Relaxed);
        self.wake.notify_one();
    }

    pub fn set_retry(&self, retry: Retry) {
        *lock(&self.retry) = retry;
    }

    /// Number that grows with every change of the list.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    fn touch(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
        self.changed.notify_waiters();
        self.wake.notify_one();
        (self.on_change)();
    }

    pub fn add(&self, transfers: Vec<Transfer>) -> Result<()> {
        self.hub.store.save_transfers(&self.owner, &transfers)?;
        {
            let mut state = lock(&self.state);
            state.items.extend(transfers);
            state.reindex();
        }
        self.touch();
        Ok(())
    }

    /// Copy of the list; running transfers carry their current position.
    pub fn snapshot(&self) -> Vec<Transfer> {
        let state = lock(&self.state);
        let mut items = state.items.clone();
        for t in &mut items {
            if let Some(r) = state.running.get(&t.id) {
                t.offset = r.progress.done.load(Ordering::Relaxed);
            }
        }
        items
    }

    pub fn totals(&self) -> Totals {
        let state = lock(&self.state);
        let mut out = Totals { delayed: state.delayed.len(), ..Totals::default() };
        for t in &state.items {
            match t.state {
                TransferState::Queued => out.waiting += 1,
                TransferState::Running => out.running += 1,
                s if s.is_finished() => out.finished += 1,
                s if s.needs_attention() => out.attention += 1,
                _ => {}
            }
            if matches!(t.state, TransferState::Queued | TransferState::Running) {
                let done = state.running.get(&t.id).map_or(0, |r| r.progress.done.load(Ordering::Relaxed));
                out.bytes_left += t.size.saturating_sub(done);
            }
        }
        out
    }

    fn edit(&self, ids: &[Uuid], mut change: impl FnMut(&mut Transfer) -> bool) -> Result<()> {
        let mut saved = Vec::new();
        {
            let mut state = lock(&self.state);
            for id in ids {
                if state.running.contains_key(id) {
                    continue;
                }
                state.delayed.remove(id);
                state.troubles.remove(id);
                if let Some((true, t)) = state.change(*id, &mut change) {
                    saved.push(t);
                }
            }
        }
        self.hub.store.save_transfers(&self.owner, &saved)?;
        self.touch();
        Ok(())
    }

    fn interrupt(&self, ids: &[Uuid], drop: bool) {
        let mut state = lock(&self.state);
        for id in ids {
            if let Some(running) = state.running.get(id) {
                running.cancel.cancel();
                if drop {
                    state.dropped.insert(*id);
                }
            }
        }
    }

    pub fn pause(&self, ids: &[Uuid]) -> Result<()> {
        self.interrupt(ids, false);
        self.edit(ids, |t| {
            let waiting = t.state == TransferState::Queued;
            if waiting {
                t.state = TransferState::Paused;
            }
            waiting
        })
    }

    /// Continues paused transfers and repeats failed ones.
    pub fn resume(&self, ids: &[Uuid]) -> Result<()> {
        self.edit(ids, |t| {
            let possible = matches!(t.state, TransferState::Paused | TransferState::Failed | TransferState::Cancelled);
            if possible {
                t.state = TransferState::Queued;
                t.error = None;
                // One completed attempt allows continuing the part file.
                t.attempts = t.attempts.min(1);
            }
            possible
        })
    }

    /// Answers a conflict. The current state of both files becomes the new
    /// starting point.
    pub fn resolve(&self, ids: &[Uuid], decision: Overwrite) -> Result<()> {
        self.edit(ids, |t| {
            let possible = matches!(t.state, TransferState::Conflict | TransferState::Uncertain);
            if possible {
                t.overwrite = decision;
                t.state = if decision == Overwrite::Skip { TransferState::Skipped } else { TransferState::Queued };
                (t.source_state, t.target_state, t.error, t.attempts, t.offset) = (None, None, None, 0, 0);
            }
            possible
        })
    }

    pub fn cancel(self: &Arc<Self>, ids: &[Uuid]) -> Result<()> {
        self.interrupt(ids, true);
        let mut leftovers = Vec::new();
        self.edit(ids, |t| {
            let possible = !t.state.is_finished();
            if possible {
                t.state = TransferState::Cancelled;
                if t.part.is_some() || t.upload.is_some() {
                    leftovers.push(t.clone());
                }
                (t.part, t.upload) = (None, None);
            }
            possible
        })?;
        for mut t in leftovers {
            let queue = self.clone();
            tokio::spawn(async move { engine::discard(&queue.hub, &mut t).await });
        }
        Ok(())
    }

    /// Moves waiting transfers before another one, or to the end.
    ///
    /// Only the priorities that have to change are stored, so moving a file in
    /// a long queue stays cheap.
    pub fn move_before(&self, ids: &[Uuid], before: Option<Uuid>) -> Result<()> {
        let mut priorities: HashMap<Uuid, i32> = HashMap::new();
        {
            let state = lock(&self.state);
            let chosen: HashSet<_> = ids.iter().copied().filter(|id| Some(*id) != before).collect();
            let (mut moved, mut rest) = (Vec::new(), Vec::new());
            for &(Reverse(priority), i) in &state.order {
                let place = if chosen.contains(&state.items[i].id) { &mut moved } else { &mut rest };
                place.push((state.items[i].id, priority, i));
            }
            let at = before.and_then(|id| rest.iter().position(|r| r.0 == id)).unwrap_or(rest.len());
            rest.splice(at..at, moved);
            let mut next: Option<(Reverse<i32>, usize)> = None;
            for &(id, priority, i) in rest.iter().rev() {
                let mut place = (Reverse(priority), i);
                if let Some(next) = next.filter(|n| place >= *n) {
                    let same = (next.0, i);
                    place = if same < next { same } else { (Reverse(next.0.0.saturating_add(1)), i) };
                    priorities.insert(id, place.0.0);
                }
                next = Some(place);
            }
        }
        let ids: Vec<_> = priorities.keys().copied().collect();
        self.edit(&ids, |t| {
            // A transfer may have started since the order was computed.
            let waiting = t.state == TransferState::Queued;
            if let Some(priority) = priorities.get(&t.id).filter(|_| waiting) {
                t.priority = *priority;
            }
            waiting
        })
    }

    /// Repeats only the transfers that failed.
    pub fn repeat_failed(&self) -> Result<usize> {
        let ids: Vec<_> = {
            let state = lock(&self.state);
            state.items.iter().filter(|t| t.state == TransferState::Failed).map(|t| t.id).collect()
        };
        self.resume(&ids)?;
        Ok(ids.len())
    }

    /// Removes an interrupted transfer of the same content from the list, so
    /// that a new job can continue it.
    pub fn take_interrupted(
        &self,
        source: &Location,
        target: &Location,
        content: Option<&Signature>,
    ) -> Result<Option<Transfer>> {
        let mut state = lock(&self.state);
        let stopped = |t: &Transfer| {
            matches!(t.state, TransferState::Paused | TransferState::Failed) && (t.part.is_some() || t.upload.is_some())
        };
        let same = |t: &Transfer| match (&t.source_state, content) {
            (Some(a), Some(b)) => a.same_state(b),
            _ => false,
        };
        let Some(i) =
            state.items.iter().position(|t| stopped(t) && t.source == *source && t.target == *target && same(t))
        else {
            return Ok(None);
        };
        let mut t = state.items.remove(i);
        state.reindex();
        t.state = TransferState::Queued;
        (t.error, t.attempts) = (None, t.attempts.min(1));
        Ok(Some(t))
    }

    pub fn clear_finished(&self) -> Result<()> {
        self.hub.store.clear_finished_transfers(&self.owner)?;
        {
            let mut state = lock(&self.state);
            state.items.retain(|t| !t.state.is_finished());
            state.reindex();
        }
        self.touch();
        Ok(())
    }

    /// Waits until nothing in the job is waiting or running.
    pub async fn wait(&self, job: Uuid) -> Vec<Transfer> {
        loop {
            let changed = self.changed.notified();
            {
                let state = lock(&self.state);
                let active = |t: &Transfer| matches!(t.state, TransferState::Queued | TransferState::Running);
                let items: Vec<_> = state.items.iter().filter(|t| t.job == job).cloned().collect();
                if !items.iter().any(active) {
                    return items;
                }
            }
            // The timeout covers a notification sent before waiting began.
            let _ = tokio::time::timeout(Duration::from_millis(200), changed).await;
        }
    }

    /// Chooses the next transfer whose servers have a free connection.
    fn next(&self) -> Option<(Transfer, CancellationToken, Arc<Progress>)> {
        let mut state = lock(&self.state);
        let used: u32 = state.running.values().map(|r| r.hosts.iter().map(|h| h.1).max().unwrap_or(FULL_LOAD)).sum();
        let left = (self.parallel.load(Ordering::Relaxed) as u32 * FULL_LOAD).saturating_sub(used);
        let now = Instant::now();
        let mut busy: HashMap<Uuid, u32> = HashMap::new();
        for (id, load) in state.running.values().flat_map(|r| &r.hosts) {
            *busy.entry(*id).or_default() += load;
        }
        let mut profiles: HashMap<Uuid, Option<Profile>> = HashMap::new();
        let mut hosts = |t: &Transfer| -> Vec<(Uuid, u32, u32)> {
            let ids = [t.source.profile, t.target.profile].into_iter().flatten();
            ids.map(|id| {
                let profile = profiles.entry(id).or_insert_with(|| self.hub.store.profile(id).ok()).as_ref();
                let limit =
                    profile.and_then(|p| p.max_connections).map_or(DEFAULT_PER_HOST as u32, |n| u32::from(n.max(1)));
                (id, profile.map_or(FULL_LOAD, |p| hub::weigh(p.protocol, t.size)), limit * FULL_LOAD)
            })
            .collect()
        };
        let mut free = |t: &Transfer| {
            let hosts = hosts(t);
            hosts.iter().map(|h| h.1).max().unwrap_or(FULL_LOAD) <= left
                && hosts.iter().all(|(id, load, limit)| busy.get(id).copied().unwrap_or(0) + load <= *limit)
        };
        let ready = state
            .order
            .iter()
            .map(|o| &state.items[o.1])
            .find(|t| state.delayed.get(&t.id).is_none_or(|at| *at <= now) && free(t));
        let id = ready?.id;
        let ((), t) = state.change(id, engine::prepare)?;
        state.delayed.remove(&t.id);
        let (cancel, progress) = (CancellationToken::new(), Arc::new(Progress::default()));
        progress.done.store(t.offset, Ordering::Relaxed);
        let running = Running {
            cancel: cancel.clone(),
            progress: progress.clone(),
            hosts: hosts(&t).into_iter().map(|h| (h.0, h.1)).collect(),
        };
        state.running.insert(t.id, running);
        Some((t, cancel, progress))
    }

    /// Pauses waiting transfers that would fail for the same reason.
    fn hold(&self, failed: &Transfer) {
        let profiles = |t: &Transfer| (t.source.profile, t.target.profile);
        let ids: Vec<_> = {
            let state = lock(&self.state);
            state
                .order
                .iter()
                .map(|o| &state.items[o.1])
                .filter(|t| profiles(t) == profiles(failed))
                .map(|t| t.id)
                .collect()
        };
        let _ = self.edit(&ids, |t| {
            t.state = TransferState::Paused;
            t.error.clone_from(&failed.error);
            true
        });
    }

    async fn perform(&self, mut t: Transfer, cancel: CancellationToken, progress: Arc<Progress>) {
        // Stored first, so an interrupted run is noticed after a crash.
        let _ = self.hub.store.save_transfers(&self.owner, std::slice::from_ref(&t));
        let keep = |t: &Transfer| {
            let _ = self.hub.store.save_transfers(&self.owner, std::slice::from_ref(t));
        };
        let result = engine::run(&self.hub, &mut t, &progress, &cancel, &keep).await;
        t.offset = progress.done.load(Ordering::Relaxed);
        let dropped = lock(&self.state).dropped.contains(&t.id);
        let mut retry = None;
        if dropped && t.state == TransferState::Paused {
            let _ = engine::discard(&self.hub, &mut t).await;
            t.state = TransferState::Cancelled;
            t.error = None;
        } else if let Err(Error::Auth(_) | Error::UnknownHost { .. } | Error::HostChanged { .. } | Error::VaultLocked) =
            &result
        {
            // Repeating the attempt for every file could block the account.
            self.hold(&t);
        } else if t.state == TransferState::Failed && result.is_err_and(|e| e.is_transient()) {
            let settings = *lock(&self.retry);
            retry = lock(&self.state).repeat(&t, settings);
            if retry.is_some() {
                t.state = TransferState::Queued;
            }
        }
        let _ = self.hub.store.save_transfers(&self.owner, std::slice::from_ref(&t));
        if t.state != TransferState::Queued && t.state != TransferState::Paused {
            let _ = self.hub.store.log(&[event(&t)]);
        }
        {
            let mut state = lock(&self.state);
            state.running.remove(&t.id);
            state.dropped.remove(&t.id);
            if retry.is_none() {
                state.troubles.remove(&t.id);
            }
            if let Some(at) = retry {
                state.delayed.insert(t.id, at);
            }
            state.change(t.id, |item| *item = t);
        }
        self.touch();
    }
}

/// Journal entry describing the outcome of a transfer.
fn event(t: &Transfer) -> Event {
    let remote = |l: &Location| l.profile.is_some();
    let (operation, place) = match (remote(&t.source), remote(&t.target)) {
        (false, true) => (Operation::Upload, &t.target),
        (true, false) => (Operation::Download, &t.source),
        (true, true) => (Operation::Between, &t.target),
        (false, false) => (Operation::Local, &t.target),
    };
    Event {
        time: Utc::now(),
        job: Some(t.job),
        profile: place.profile,
        operation,
        path: place.path.clone(),
        size: t.size,
        outcome: t.state,
        detail: t.error.clone().unwrap_or_else(|| t.verification.message()),
    }
}

async fn schedule(queue: std::sync::Weak<Queue>) {
    loop {
        let Some(strong) = queue.upgrade() else { return };
        strong.hub.limit.follow_clock();
        while let Some((t, cancel, progress)) = strong.next() {
            let queue = strong.clone();
            tokio::spawn(async move { queue.perform(t, cancel, progress).await });
            strong.revision.fetch_add(1, Ordering::Relaxed);
            (strong.on_change)();
        }
        // Regular waking serves delayed attempts and a dropped queue.
        let _ = tokio::time::timeout(Duration::from_millis(500), strong.wake.notified()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_gives_new_attempts() {
        let place = |path: &str| Location { profile: None, path: path.into() };
        let mut t = Transfer::new(Uuid::new_v4(), place("/a"), place("/b"), 100);
        let mut state = State::default();
        let retry = Retry { attempts: 2, delay: 1, wait: 0 };
        let mut attempt = |offset| {
            t.offset = offset;
            state.repeat(&t, retry).is_some()
        };
        assert_eq!([0, 0, 0].map(&mut attempt), [true, true, false]);
        assert_eq!([10, 10, 20, 20, 20].map(&mut attempt), [true, true, true, true, false]);
        // A storage without resuming starts again, which is not a progress.
        assert_eq!([5, 5].map(&mut attempt), [false, false]);
    }
}
