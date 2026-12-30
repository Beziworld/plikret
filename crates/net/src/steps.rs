//! Steps of a deployment other than sending files.

use std::time::{Duration, Instant};

use chrono::Utc;
use plikret_core::i18n::Message;
use plikret_core::model::{Event, Operation, TransferState};
use plikret_core::plan::Plan;
use plikret_core::steps::{CURRENT, Check, Outcome, RELEASES, SHARED, Stage, Switch, is_release};
use plikret_core::text::printable;
use plikret_core::{Error, Result, msg};
use reqwest::Url;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::backend::Backend;
use crate::command::{Call, Finished, quote, refusal};
use crate::http;
use crate::hub::{Access, Hub};
use crate::proxy::Network;

/// Attempts of opening the site, because a server may need time to start it.
const ATTEMPTS: u32 = 4;
const PAUSE: Duration = Duration::from_secs(3);
/// Part of a page searched for the expected text.
const PAGE: usize = 4 * 1024 * 1024;
/// Output kept in the history.
const KEPT: usize = 16 * 1024;
/// Link prepared next to the current one, so the change is a single operation.
const NEXT: &str = ".plikret-current";

/// Beginning of the name of a file that marks an unfinished release. It holds
/// the identifier of the deployment that creates the release.
const UNFINISHED: &str = ".new-";
/// The same mark after the deployment gave the release up.
const GIVEN_UP: &str = ".old-";

/// Release that currently serves the site.
pub async fn current(hub: &Hub, profile: Uuid, root: &str, cancel: &CancellationToken) -> Result<Option<String>> {
    let link = quote(&format!("{}/{CURRENT}", root.trim_end_matches('/')));
    let command = format!("if [ -L {link} ]; then readlink {link}; elif [ -e {link} ]; then echo /; fi");
    let text = hub.examine(profile, &command, 4096, cancel).await?;
    let text = text.trim_end_matches('\n');
    if text.is_empty() {
        return Ok(None);
    }
    let name = text.strip_prefix(RELEASES).and_then(|t| t.strip_prefix('/')).filter(|n| is_release(n));
    name.map(|n| Some(n.to_owned())).ok_or_else(|| Error::Conflict(msg!("steps.foreign_link", root)))
}

/// Complete releases on the server, newest first.
pub async fn releases(hub: &Hub, profile: Uuid, root: &str) -> Result<Vec<String>> {
    Ok(all_releases(hub, profile, root).await?.0)
}

/// Complete and unfinished releases, both from the newest one.
async fn all_releases(hub: &Hub, profile: Uuid, root: &str) -> Result<(Vec<String>, Vec<String>)> {
    let backend = hub.open(Some(profile), Access::Read).await?;
    let directory = format!("{}/{RELEASES}", root.trim_end_matches('/'));
    if backend.stat(&directory).await?.is_none() {
        return Ok(Default::default());
    }
    let list: Vec<_> = backend.list(&directory).await?.into_iter().map(|e| e.name).collect();
    let mark = |n: &str| n.strip_prefix(UNFINISHED).or_else(|| n.strip_prefix(GIVEN_UP)).map(str::to_owned);
    let mut unfinished: Vec<_> = list.iter().filter_map(|n| mark(n)).filter(|n| is_release(n)).collect();
    let mut names: Vec<_> = list.into_iter().filter(|n| is_release(n) && !unfinished.contains(n)).collect();
    for list in [&mut names, &mut unfinished] {
        list.sort_unstable_by(|a, b| b.cmp(a));
    }
    Ok((names, unfinished))
}

/// Carries out the steps of one plan and notes their results.
pub(crate) struct Runner<'a> {
    pub hub: &'a Hub,
    pub plan: &'a Plan,
    pub job: Uuid,
    pub cancel: &'a CancellationToken,
    pub done: Vec<Outcome>,
}

impl Runner<'_> {
    fn profile(&self) -> Result<Uuid> {
        self.plan.target.profile.ok_or_else(|| Error::Unsupported(msg!("feature.commands")))
    }

    async fn run(&self, command: &str) -> Result<Finished> {
        let call = Call { limit: KEPT, ..Call::new(command) };
        self.hub.command(self.profile()?, Access::Write, call, self.cancel).await
    }

    fn note(&mut self, stage: Stage, what: String, started: Instant, output: String, error: Option<&Error>) {
        let milliseconds = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
        let error = error.map(|e| if let Error::Step(m) = e { m.clone() } else { e.message() });
        if stage != Stage::Check {
            let _ = self.hub.store.log(&[Event {
                time: Utc::now(),
                job: Some(self.job),
                profile: self.plan.target.profile,
                operation: Operation::Command,
                path: what.clone(),
                size: 0,
                outcome: if error.is_none() { TransferState::Done } else { TransferState::Failed },
                detail: error.clone().unwrap_or_default(),
            }]);
        }
        self.done.push(Outcome { stage, what, output, milliseconds, error });
    }

    /// Runs commands of one stage in the target directory. The first failure
    /// ends the stage.
    pub async fn commands(&mut self, stage: Stage) -> Result<()> {
        let plan = self.plan;
        for (_, text) in plan.steps.commands().filter(|(s, _)| *s == stage) {
            let started = Instant::now();
            // The line break keeps a comment at the end from hiding the bracket.
            let command = format!("cd {} && {{ {text}\n}} 2>&1", quote(&plan.target.path));
            let result = self.run(&command).await;
            let (output, error) = match result {
                Ok(done) if done.succeeded() => (done.out.text(), None),
                Ok(done) => {
                    let all = done.out.text() + &done.err.text();
                    let reason = refusal(done.code, "");
                    (all, Some(Error::Step(reason)))
                }
                Err(e) => (String::new(), Some(e)),
            };
            self.note(stage, text.to_owned(), started, output, error.as_ref());
            if let Some(e) = error {
                return Err(match e {
                    Error::Step(reason) => {
                        Error::Step(msg!("steps.command_failed", command = printable(text)).nest("reason", reason))
                    }
                    e => e,
                });
            }
        }
        Ok(())
    }

    async fn release(&mut self, what: Message, script: String) -> Result<()> {
        let started = Instant::now();
        let result = self.run(&script).await.and_then(explain);
        self.note(Stage::Release, what.to_string(), started, String::new(), result.as_ref().err());
        result
    }

    /// Creates the directory of a new release from the current one.
    pub async fn begin(&mut self, s: &Switch) -> Result<()> {
        let mut script = format!("set -e; mkdir -p {0}; cd {0}; {1}", quote(&s.root), expect(s));
        for path in self.plan.steps.releases.iter().flat_map(|r| &r.shared) {
            let path = quote(&format!("{SHARED}/{path}"));
            script += &format!("[ -e {path} ] || {{ echo {path} >&2; exit 91; }}; ");
        }
        let release = format!("{RELEASES}/{}", s.id);
        // The mark belongs to one deployment and exists before the directory,
        // so nobody takes an unfinished release for a complete one.
        let mark = format!("{RELEASES}/{UNFINISHED}{}", s.id);
        script += &format!(
            "mkdir -p {RELEASES}; (set -C; echo {} > {mark}) 2>/dev/null || {{ echo {release} >&2; exit 94; }}; \
             mkdir {release} || {{ rm -f {mark}; echo {release} >&2; exit 94; }}; ",
            self.job
        );
        if let Some(from) = &s.from {
            script += &format!("cp -a {RELEASES}/{from}/. {release}/; ");
        }
        self.release(msg!("steps.new_release", id = s.id), script).await
    }

    /// Joins the paths common to all releases.
    pub async fn share(&mut self, s: &Switch) -> Result<()> {
        let Some(releases) = self.plan.steps.releases.as_ref().filter(|r| !r.shared.is_empty()) else { return Ok(()) };
        let mut script = format!("set -e; cd {}; ", quote(&s.directory()));
        for path in &releases.shared {
            let up = "../".repeat(path.matches('/').count() + 2);
            let (here, there) = (quote(path), quote(&format!("{up}{SHARED}/{path}")));
            let parent = path.rsplit_once('/').map(|(p, _)| format!("mkdir -p {}; ", quote(p))).unwrap_or_default();
            script += &format!(
                "if [ ! -L {here} ]; then if [ -e {here} ]; then echo {here} >&2; exit 92; fi; {parent}ln -s {there} {here}; fi; "
            );
        }
        self.release(msg!("steps.linked", count = releases.shared.len()), script).await
    }

    /// Makes the release serve the site.
    ///
    /// The change is not interrupted by a cancellation. When the connection
    /// ends before the answer, the link itself tells what happened.
    pub async fn switch(&mut self, s: &Switch) -> Result<()> {
        let release = format!("{RELEASES}/{}", s.id);
        // Without the mark the release cannot be given up any more.
        let finish = if s.back { String::new() } else { format!("rm {RELEASES}/{UNFINISHED}{}; ", s.id) };
        let script = format!(
            "set -e; cd {}; {}[ -d {release} ] || {{ echo {release} >&2; exit 93; }}; \
             rm -f {NEXT}; ln -s {release} {NEXT}; {finish}mv -Tf {NEXT} {CURRENT}",
            quote(&s.root),
            expect(s)
        );
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let (started, profile, whole) = (Instant::now(), self.profile()?, CancellationToken::new());
        let answer = self.hub.command(profile, Access::Write, Call::new(&script), &whole).await;
        let unknown = answer.as_ref().map_or(true, |done| done.code.is_none());
        let mut result = answer.and_then(explain);
        if unknown && matches!(current(self.hub, profile, &s.root, &whole).await, Ok(Some(id)) if id == s.id) {
            result = Ok(());
        }
        let what = msg!("steps.switched", id = s.id).to_string();
        self.note(Stage::Release, what, started, String::new(), result.as_ref().err());
        result
    }

    /// Removes an unfinished release of this deployment.
    ///
    /// Renaming the mark and removing it by [`Self::switch`] exclude each
    /// other, so a release that serves the site is never removed.
    pub async fn abandon(&mut self, s: &Switch) {
        let (mark, gone) = (format!("{UNFINISHED}{}", s.id), format!("{GIVEN_UP}{}", s.id));
        let script = format!(
            "cd {} && [ \"$(cat {mark} 2>/dev/null)\" = {} ] && mv {mark} {gone} && rm -rf -- {} && rm -f {gone}",
            quote(&format!("{}/{RELEASES}", s.root.trim_end_matches('/'))),
            self.job,
            s.id
        );
        // The removal also follows a cancelled deployment.
        let call = Call::new(&script);
        if let Ok(profile) = self.profile() {
            let _ = self.hub.command(profile, Access::Write, call, &CancellationToken::new()).await;
        }
    }

    /// Removes the oldest releases, but never the current and the previous one.
    /// Unfinished releases older than this one can no longer be switched to.
    pub async fn prune(&mut self, s: &Switch) -> Result<()> {
        let Some(keep) = self.plan.steps.releases.as_ref().map(|r| r.keep) else { return Ok(()) };
        let (all, unfinished) = all_releases(self.hub, self.profile()?, &s.root).await?;
        let old = all.iter().skip(keep).filter(|n| **n != s.id && Some(*n) != s.from.as_ref());
        let left: Vec<_> = unfinished.iter().filter(|n| **n < s.id).collect();
        let old: Vec<_> = old.chain(left.iter().copied()).collect();
        if old.is_empty() {
            return Ok(());
        }
        let marks = left.iter().flat_map(|n| [format!("./{UNFINISHED}{n}"), format!("./{GIVEN_UP}{n}")]);
        // A mark goes after its directory, so an interruption leaves it.
        let names: Vec<_> = old.iter().map(|n| format!("./{n}")).chain(marks).collect();
        let script = format!(
            "cd {} && rm -rf -- {}",
            quote(&format!("{}/{RELEASES}", s.root.trim_end_matches('/'))),
            names.join(" ")
        );
        self.release(msg!("steps.pruned", count = old.len()), script).await
    }

    /// Opens the site and compares the answer with the expected one.
    pub async fn check(&mut self) -> Result<()> {
        let Some(check) = self.plan.steps.check.clone() else { return Ok(()) };
        let network = Network::load(&self.hub.store, &crate::hub::lock(&self.hub.vault))?;
        let started = Instant::now();
        let mut result = Ok(String::new());
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                tokio::select! {
                    () = tokio::time::sleep(PAUSE) => {}
                    () = self.cancel.cancelled() => return Err(Error::Cancelled),
                }
            }
            result = tokio::select! {
                result = open(&network, &check) => result,
                () = self.cancel.cancelled() => return Err(Error::Cancelled),
            };
            if result.is_ok() {
                break;
            }
        }
        let output = result.as_ref().cloned().unwrap_or_default();
        self.note(Stage::Check, check.url, started, output, result.as_ref().err());
        result.map(drop)
    }
}

/// Stops the script when another release serves the site than expected.
fn expect(s: &Switch) -> String {
    match &s.from {
        Some(from) => format!("[ \"$(readlink {CURRENT})\" = {RELEASES}/{from} ] || exit 90; "),
        None => format!("[ ! -e {CURRENT} ] && [ ! -L {CURRENT} ] || exit 90; "),
    }
}

/// Explains the codes used by the scripts of this module.
fn explain(done: Finished) -> Result<()> {
    let what = done.err.text().trim().to_owned();
    match done.code {
        Some(90) => Err(Error::Conflict(msg!("steps.other_release"))),
        Some(91) => Err(Error::NotFound(msg!("steps.no_shared", path = what))),
        Some(92) => Err(Error::Conflict(msg!("steps.shared_taken", path = what))),
        Some(94) => Err(Error::Conflict(msg!("steps.release_taken", path = what))),
        Some(93) => Err(Error::NotFound(msg!("steps.no_release", path = what))),
        _ => done.check().map(drop),
    }
}

async fn open(network: &Network, check: &Check) -> Result<String> {
    let url = Url::parse(&check.url).map_err(|e| Error::invalid(e.to_string()))?;
    let client = http::public(network, reqwest::redirect::Policy::limited(5))?;
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| Error::Step(msg!("steps.no_answer").nest("reason", http::describe(&e).message())))?;
    let status = response.status();
    let expected = check.status.map_or(status.is_success(), |s| s == status.as_u16());
    if !expected {
        return Err(Error::Step(msg!("steps.bad_answer", status = status.as_u16())));
    }
    if !check.contains.is_empty() {
        let mut page = Vec::new();
        while let Some(part) = response.chunk().await.map_err(|e| http::describe(&e))? {
            page.extend_from_slice(&part);
            if page.len() > PAGE {
                break;
            }
        }
        if !String::from_utf8_lossy(&page).contains(&check.contains) {
            return Err(Error::Step(msg!("steps.no_text", text = printable(&check.contains))));
        }
    }
    Ok(format!("HTTP {}", status.as_u16()))
}
