//! Files edited in an external editor.

mod common;

use std::path::PathBuf;

use common::*;
use plikret_core::Error;
use plikret_core::model::{Location, Profile};
use plikret_core::plan::{ActionKind, Plan};
use plikret_net::deploy::{self, Run};
use plikret_net::drafts::{self, Draft};
use tokio_util::sync::CancellationToken;

struct Desk {
    lab: Lab,
    server: SshServer,
    profile: Profile,
    place: Location,
    drafts: PathBuf,
}

impl Desk {
    async fn new() -> Self {
        let (server, lab) = (SshServer::start(), Lab::new());
        let profile = server.profile();
        lab.add(&profile, None).await;
        let place = remote(&profile, &format!("{}/www", server.root()));
        let drafts = lab.dir.path().join("drafts");
        std::fs::create_dir_all(&drafts).unwrap();
        let desk = Self { lab, server, profile, place, drafts };
        std::fs::create_dir_all(desk.there("")).unwrap();
        desk
    }

    fn there(&self, name: &str) -> PathBuf {
        self.server.dir.path().join("root/www").join(name)
    }

    async fn open(&self, name: &str, previous: Option<&Draft>) -> Result<Draft, Error> {
        drafts::open(&self.lab.hub, &self.drafts, &self.place, name, previous, &CancellationToken::new()).await
    }

    async fn prepare(&self, draft: &Draft) -> Result<Plan, Error> {
        drafts::prepare(&self.lab.hub, &self.drafts, draft, &CancellationToken::new()).await
    }

    /// Sends the file as after the consent of the user.
    async fn send(&self, draft: &mut Draft, plan: &Plan) -> i32 {
        let store = &self.lab.hub.store;
        let sha256 = drafts::digest(&draft.file(&self.drafts)).unwrap();
        let digest = store.save_plan(plan, "test").unwrap();
        store.decide_plan(plan.plan_id, &digest, true).unwrap();
        let backups = self.lab.dir.path().join("backups");
        let cancel = CancellationToken::new();
        let run = Run { hub: &self.lab.hub, queue: &self.lab.queue, backups: &backups, verify: true, cancel: &cancel };
        let done = deploy::execute(&run, plan.plan_id).await.unwrap();
        if done.code == 0 {
            drafts::sent(store, &self.drafts, draft, sha256).unwrap();
        }
        done.code
    }
}

fn kinds(plan: &Plan) -> Vec<ActionKind> {
    plan.actions.iter().map(|a| a.kind).collect()
}

/// Saves like editors that write a new file and put it in place of the old one.
fn save(draft: &Draft, desk: &Desk, text: &str) {
    let file = draft.file(&desk.drafts);
    let part = file.with_extension("tmp");
    std::fs::write(&part, text).unwrap();
    std::fs::rename(part, file).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn saved_changes_return_to_the_server() {
    let desk = Desk::new().await;
    std::fs::write(desk.there("index.php"), "one").unwrap();
    let mut draft = desk.open("index.php", None).await.unwrap();
    assert_eq!(std::fs::read(draft.file(&desk.drafts)).unwrap(), b"one");
    for text in ["second", "the third version"] {
        save(&draft, &desk, text);
        let plan = desk.prepare(&draft).await.unwrap();
        assert_eq!(kinds(&plan), [ActionKind::Replace]);
        assert!(deploy::needs_consent(&plan, None), "a replacement is never silent by itself");
        assert_eq!(desk.send(&mut draft, &plan).await, 0);
        assert_eq!(std::fs::read_to_string(desk.there("index.php")).unwrap(), text);
    }
    // Nothing is left to send, so the copy disappears at the next start.
    assert!(drafts::load(&desk.lab.hub.store, &desk.drafts).unwrap().is_empty());
    assert_eq!(std::fs::read_dir(&desk.drafts).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_somebody_else_is_a_conflict() {
    let desk = Desk::new().await;
    std::fs::write(desk.there("a.txt"), "one").unwrap();
    let draft = desk.open("a.txt", None).await.unwrap();
    save(&draft, &desk, "mine");
    std::fs::write(desk.there("a.txt"), "somebody else").unwrap();
    let plan = desk.prepare(&draft).await.unwrap();
    assert_eq!(kinds(&plan), [ActionKind::Conflict]);
    let theirs = drafts::theirs(&desk.lab.hub, &desk.drafts, &draft, &CancellationToken::new()).await.unwrap();
    assert_eq!(std::fs::read(theirs).unwrap(), b"somebody else");
    assert_eq!(std::fs::read(draft.file(&desk.drafts)).unwrap(), b"mine");
    assert_eq!(std::fs::read(desk.there("a.txt")).unwrap(), b"somebody else");
}

#[tokio::test(flavor = "multi_thread")]
async fn unsent_changes_survive_a_restart_and_another_opening() {
    let desk = Desk::new().await;
    std::fs::write(desk.there("a.txt"), "one").unwrap();
    let draft = desk.open("a.txt", None).await.unwrap();
    save(&draft, &desk, "work of an hour");
    let left = drafts::load(&desk.lab.hub.store, &desk.drafts).unwrap();
    assert_eq!(left, std::slice::from_ref(&draft));
    let again = desk.open("a.txt", Some(&left[0])).await.unwrap();
    assert_eq!(again, draft);
    assert_eq!(std::fs::read(draft.file(&desk.drafts)).unwrap(), b"work of an hour");
    drafts::discard(&desk.lab.hub.store, &desk.drafts, &draft).unwrap();
    assert_eq!(std::fs::read_dir(&desk.drafts).unwrap().count(), 0);
    assert_eq!(std::fs::read(desk.there("a.txt")).unwrap(), b"one");
}

#[tokio::test(flavor = "multi_thread")]
async fn unsuitable_places_are_refused() {
    let desk = Desk::new().await;
    std::fs::create_dir_all(desk.there("dir")).unwrap();
    assert!(matches!(desk.open("dir", None).await, Err(Error::Unsupported(_))));
    assert!(matches!(desk.open("missing.txt", None).await, Err(Error::NotFound(_))));
    assert_eq!(std::fs::read_dir(&desk.drafts).unwrap().count(), 0, "a failure leaves nothing");

    std::fs::write(desk.there("a.txt"), "one").unwrap();
    let draft = desk.open("a.txt", None).await.unwrap();
    save(&draft, &desk, "two");
    let mut profile = desk.profile.clone();
    profile.read_only = true;
    desk.lab.hub.store.save_profile(&profile).unwrap();
    assert!(desk.prepare(&draft).await.is_err());
    assert_eq!(std::fs::read(desk.there("a.txt")).unwrap(), b"one");
}
