//! Plans, consent, copies and restoring.

mod common;

use std::path::PathBuf;

use common::*;
use plikret_core::Error;
use plikret_core::git::Changes;
use plikret_core::model::{Deployment, Environment, Location, Profile, Project, Target, TransferState};
use plikret_core::plan::{ActionKind, Mode, Options, Plan, Revision};
use plikret_core::rules::{Rule, RuleSet};
use plikret_core::steps::{Check, Releases, Stage, Steps};
use plikret_net::deploy::{self, Pair, Run};
use plikret_net::{Backend, local, ops};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Local project and its server.
struct Site {
    lab: Lab,
    server: SshServer,
    profile: Profile,
    pair: Pair,
}

impl Site {
    async fn new() -> Self {
        let (server, lab) = (SshServer::start(), Lab::new());
        let profile = server.profile();
        lab.add(&profile, None).await;
        let source = lab.dir.path().join("projekt");
        std::fs::create_dir(&source).unwrap();
        let pair = Pair {
            label: "test".into(),
            project: None,
            source: Location { profile: None, path: local::from_native(&source) },
            target: remote(&profile, &format!("{}/www", server.root())),
            rules: RuleSet::default(),
            only: None,
            range: None,
            steps: Default::default(),
        };
        Self { lab, server, profile, pair }
    }

    fn here(&self, name: &str) -> PathBuf {
        self.lab.dir.path().join("projekt").join(name)
    }
    fn there(&self, name: &str) -> PathBuf {
        self.server.dir.path().join("root/www").join(name)
    }
    fn write(&self, path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    fn backups(&self) -> PathBuf {
        self.lab.dir.path().join("backups")
    }

    async fn plan(&self, mode: Mode) -> Plan {
        deploy::prepare(&self.lab.hub, &self.pair, Options::new(mode), &CancellationToken::new(), &|_| {})
            .await
            .unwrap()
            .plan
    }

    fn approve(&self, plan: &Plan) -> Uuid {
        let digest = self.lab.hub.store.save_plan(plan, "test").unwrap();
        self.lab.hub.store.decide_plan(plan.plan_id, &digest, true).unwrap();
        plan.plan_id
    }

    async fn execute(&self, id: Uuid, cancel: &CancellationToken) -> Result<Deployment, Error> {
        let backups = self.backups();
        deploy::execute(
            &Run { hub: &self.lab.hub, queue: &self.lab.queue, backups: &backups, verify: true, cancel },
            id,
        )
        .await
    }

    async fn apply(&self, plan: &Plan) -> Result<Deployment, Error> {
        self.execute(self.approve(plan), &CancellationToken::new()).await
    }

    async fn restore(&self, job: Uuid, withdraw: bool) -> Plan {
        deploy::prepare_restore(&self.lab.hub, &self.backups(), job, &[], withdraw).await.unwrap()
    }
}

fn kinds(plan: &Plan) -> Vec<(&str, ActionKind)> {
    plan.actions.iter().map(|a| (a.path.as_str(), a.kind)).collect()
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn deployment_can_be_restored_completely() {
    let site = Site::new().await;
    site.write(site.here("index.php"), "nowa wersja");
    site.write(site.here("lib/nowy.php"), "nowy");
    site.write(site.there("index.php"), "stara");
    site.write(site.there("zbedny.php"), "zbędny");

    let mut options = Options::new(Mode::Mirror);
    (options.max_deletes, options.max_delete_percent) = (5, 100);
    let plan =
        deploy::prepare(&site.lab.hub, &site.pair, options, &CancellationToken::new(), &|_| {}).await.unwrap().plan;
    assert!(deploy::needs_consent(&plan, Some(&site.profile)));
    let done = site.apply(&plan).await.unwrap();
    assert_eq!((done.code, done.items.len()), (0, 3), "{done:?}");
    assert_eq!(done.items.last().unwrap().kind, ActionKind::Delete, "deletions come last");
    assert_eq!(read(site.there("index.php")), "nowa wersja");
    assert_eq!(read(site.there("lib/nowy.php")), "nowy");
    assert!(!site.there("zbedny.php").exists());

    let plan = site.restore(done.id, false).await;
    assert_eq!(
        kinds(&plan),
        [("index.php", ActionKind::Replace), ("lib/nowy.php", ActionKind::Skip), ("zbedny.php", ActionKind::Create)]
    );
    let plan = site.restore(done.id, true).await;
    let back = site.apply(&plan).await.unwrap();
    assert_eq!(back.code, 0, "{back:?}");
    assert_eq!((read(site.there("index.php")), read(site.there("zbedny.php"))), ("stara".into(), "zbędny".into()));
    assert!(!site.there("lib/nowy.php").exists());

    // Restoring is a deployment as well, so it can be reverted.
    let plan = site.restore(back.id, true).await;
    assert_eq!(site.apply(&plan).await.unwrap().code, 0);
    assert_eq!(read(site.there("index.php")), "nowa wersja");
    assert!(site.there("lib/nowy.php").exists() && !site.there("zbedny.php").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn later_changes_are_never_overwritten() {
    let site = Site::new().await;
    site.write(site.here("a.php"), "nowa");
    site.write(site.here("b.php"), "nowa");
    site.write(site.there("a.php"), "stara wersja");
    site.write(site.there("b.php"), "stara wersja");
    let plan = site.plan(Mode::Update).await;

    // A change between the comparison and the execution stops everything.
    site.write(site.there("b.php"), "cudza zmiana w pliku");
    let done = site.apply(&plan).await.unwrap();
    assert_eq!(done.code, 4, "{done:?}");
    assert_eq!(read(site.there("a.php")), "stara wersja", "no file is changed before all copies exist");
    assert!(site.lab.hub.store.backups_of(done.id).unwrap().is_empty());

    let done = site.apply(&site.plan(Mode::Update).await).await.unwrap();
    assert_eq!(done.code, 0, "{done:?}");
    site.write(site.there("a.php"), "poprawka klienta");
    let plan = site.restore(done.id, true).await;
    assert_eq!(kinds(&plan), [("a.php", ActionKind::Conflict), ("b.php", ActionKind::Replace)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn consent_is_exact_and_used_once() {
    let site = Site::new().await;
    site.write(site.here("a.php"), "a");
    let plan = site.plan(Mode::Update).await;
    assert!(!deploy::needs_consent(&plan, Some(&site.profile)), "a new file on a test server");
    let prod = Profile { environment: Environment::Prod, ..site.profile.clone() };
    assert!(deploy::needs_consent(&plan, Some(&prod)));

    let cancel = CancellationToken::new();
    let digest = site.lab.hub.store.save_plan(&plan, "test").unwrap();
    assert!(matches!(site.execute(plan.plan_id, &cancel).await, Err(Error::Consent(_))));
    assert!(site.lab.hub.store.decide_plan(plan.plan_id, "inny", true).is_err());
    site.lab.hub.store.decide_plan(plan.plan_id, &digest, true).unwrap();
    assert_eq!(site.execute(plan.plan_id, &cancel).await.unwrap().code, 0);
    assert!(site.execute(plan.plan_id, &cancel).await.is_err(), "a plan runs once");

    // Turning a test server into production invalidates the consent.
    site.write(site.here("b.php"), "b");
    let plan = site.plan(Mode::Update).await;
    let id = site.approve(&plan);
    site.lab.hub.store.save_profile(&prod).unwrap();
    assert!(matches!(site.execute(id, &cancel).await, Err(Error::Conflict(_))));
    // A read-only profile accepts no plan at all.
    site.lab.hub.store.save_profile(&Profile { read_only: true, ..site.profile.clone() }).unwrap();
    let id = site.approve(&site.plan(Mode::Update).await);
    assert!(matches!(site.execute(id, &cancel).await, Err(Error::Protected(_))));
    assert!(!site.there("b.php").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn project_rules_protect_the_server() {
    let site = Site::new().await;
    site.write(site.here(".env"), "lokalny");
    site.write(site.here("a.php"), "a");
    site.write(site.there(".env"), "serwer");
    let mut project = Project {
        id: Uuid::new_v4(),
        name: "Sklep".into(),
        local_root: site.lab.dir.path().join("projekt").to_string_lossy().into_owned(),
        template: None,
        targets: Default::default(),
    };
    let rules = RuleSet { protect: vec![Rule::new(".env*", "sekrety")], exclude: Vec::new() };
    project.targets.insert(
        "test".into(),
        Target { profile: site.profile.id, root: site.pair.target.path.clone(), rules, steps: Default::default() },
    );
    site.lab.hub.store.save_project(&project).unwrap();
    // A copy made outside the project obeys the same rules.
    let (source, target) = (site.pair.source.clone(), site.pair.target.clone());
    let names = vec![".env".to_owned()];
    let cancel = CancellationToken::new();
    let mut copy = deploy::prepare_files(&site.lab.hub, source, target, names, &cancel, &|_| {}).await.unwrap();
    assert_eq!(kinds(&copy), [(".env", ActionKind::Skip)]);
    copy.actions[0].kind = ActionKind::Replace;
    assert!(matches!(site.apply(&copy).await, Err(Error::Protected(_))));
    assert_eq!(read(site.there(".env")), "serwer");

    let mut site = site;
    site.pair = Pair::of_project(&project, "test", &site.profile).unwrap();

    let mut plan = site.plan(Mode::Update).await;
    assert_eq!(kinds(&plan), [(".env", ActionKind::Skip), ("a.php", ActionKind::Create)]);
    // Even an altered plan cannot touch a protected file.
    plan.actions[0].kind = ActionKind::Replace;
    assert!(matches!(site.apply(&plan).await, Err(Error::Protected(_))));
    assert_eq!(read(site.there(".env")), "serwer");

    let plan = site.plan(Mode::Update).await;
    assert_eq!(site.apply(&plan).await.unwrap().code, 0);
    let listed = site.lab.hub.store.deployments(Some(project.id), Some("test"), 5).unwrap();
    assert_eq!((listed.len(), listed[0].items.len()), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_travel_in_both_directions() {
    let site = Site::new().await;
    site.write(site.here("a.txt"), "a");
    site.write(site.there("b.txt"), "b");
    let done = site.apply(&site.plan(Mode::TwoWay).await).await.unwrap();
    assert_eq!(done.code, 0, "{done:?}");
    assert_eq!((read(site.there("a.txt")), read(site.here("b.txt"))), ("a".into(), "b".into()));
    assert!(site.plan(Mode::TwoWay).await.actions.iter().all(|a| a.kind == ActionKind::Skip));

    site.write(site.there("a.txt"), "zmiana na serwerze");
    let plan = site.plan(Mode::TwoWay).await;
    assert_eq!(kinds(&plan)[0], ("a.txt", ActionKind::ReplaceBack));
    assert_eq!(site.apply(&plan).await.unwrap().code, 0);
    assert_eq!(read(site.here("a.txt")), "zmiana na serwerze");
    site.write(site.here("a.txt"), "lokalnie 1");
    site.write(site.there("a.txt"), "zdalnie nr 2");
    assert_eq!(kinds(&site.plan(Mode::TwoWay).await)[0].1, ActionKind::Conflict);
}

#[tokio::test(flavor = "multi_thread")]
async fn chosen_files_and_a_missing_directory() {
    let mut site = Site::new().await;
    site.write(site.here("a.txt"), "a");
    site.write(site.here("b.txt"), "b");
    site.write(site.here("kat/c.txt"), "c");
    site.pair.only = Some(vec!["a.txt".into(), "kat".into()]);
    let prepared =
        deploy::prepare(&site.lab.hub, &site.pair, Options::new(Mode::Update), &CancellationToken::new(), &|_| {})
            .await
            .unwrap();
    assert!(prepared.creates_root);
    assert_eq!(site.apply(&prepared.plan).await.unwrap().code, 0);
    assert!(site.there("a.txt").exists() && site.there("kat/c.txt").exists() && !site.there("b.txt").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_deployment_continues_with_a_new_plan() {
    let site = Site::new().await;
    std::fs::write(site.here("duzy.bin"), content(64 << 20)).unwrap();
    site.write(site.there("zbedny.txt"), "x");
    let mut options = Options::new(Mode::Mirror);
    (options.max_deletes, options.max_delete_percent) = (5, 100);
    let plan =
        deploy::prepare(&site.lab.hub, &site.pair, options, &CancellationToken::new(), &|_| {}).await.unwrap().plan;
    let id = site.approve(&plan);
    let cancel = CancellationToken::new();
    let stop = async {
        // Waits until some of the content is on the server.
        loop {
            let partial = std::fs::read_dir(site.there(""))
                .unwrap()
                .flatten()
                .find(|e| e.file_name().to_string_lossy().contains("plikret-part"));
            if partial.is_some_and(|e| e.metadata().is_ok_and(|m| m.len() > 1 << 20)) {
                break cancel.cancel();
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    };
    let (done, ()) = tokio::join!(site.execute(id, &cancel), stop);
    let done = done.unwrap();
    assert_ne!(done.code, 0);
    assert!(done.items.iter().all(|i| i.state != TransferState::Done), "{done:?}");
    assert!(site.there("zbedny.txt").exists() && !site.there("duzy.bin").exists());

    let plan =
        deploy::prepare(&site.lab.hub, &site.pair, options, &CancellationToken::new(), &|_| {}).await.unwrap().plan;
    let done = site.apply(&plan).await.unwrap();
    assert_eq!(done.code, 0, "{done:?}");
    assert!(!site.there("zbedny.txt").exists());
    let target = site.lab.hub.open(Some(site.profile.id), plikret_net::hub::Access::Read).await.unwrap();
    assert_eq!(target.stat(&format!("{}/duzy.bin", site.pair.target.path)).await.unwrap().unwrap().size, 64 << 20);
}

#[tokio::test(flavor = "multi_thread")]
async fn single_operations_are_reversible_and_respect_protection() {
    let site = Site::new().await;
    let hub = &site.lab.hub;
    site.write(site.there("a/b/one.txt"), "1");
    site.write(site.there("a/two.txt"), "2");
    site.write(site.there(".env"), "x");
    let www = site.pair.target.clone();
    let mut project = Project {
        id: Uuid::new_v4(),
        name: "p".into(),
        local_root: String::new(),
        template: None,
        targets: std::collections::BTreeMap::new(),
    };
    let rules = RuleSet { protect: vec![Rule::new(".env", "")], exclude: Vec::new() };
    project.targets.insert(
        "t".into(),
        Target { profile: site.profile.id, root: www.path.clone(), rules, steps: Default::default() },
    );
    hub.store.save_project(&project).unwrap();

    ops::make_dir(hub, &www, "new").await.unwrap();
    ops::rename(hub, &www, "new", "renamed").await.unwrap();
    assert!(site.there("renamed").is_dir());
    assert!(ops::rename(hub, &www, "renamed", "a").await.is_err());
    assert!(matches!(ops::rename(hub, &www, ".env", "env").await, Err(Error::Protected(_))));
    assert!(matches!(ops::rename(hub, &www, "a", ".env").await, Err(Error::Protected(_))));
    let above = Location { path: site.server.root(), ..www.clone() };
    assert!(matches!(ops::rename(hub, &above, "www", "other").await, Err(Error::Protected(_))));

    let cancel = CancellationToken::new();
    let delete = async |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|n| (*n).to_owned()).collect();
        let plan = deploy::prepare_deletion(hub, &www, &names, &cancel, &|_| {}).await?;
        let done = site.execute(site.approve(&plan), &cancel).await?;
        assert_eq!(done.code, 0, "{:?}", done.error);
        ops::clear(hub, &www, &names).await?;
        Ok::<_, Error>(done)
    };
    assert!(matches!(delete(&["a", ".env"]).await, Err(Error::Protected(_))));
    assert!(site.there("a/two.txt").exists());
    let done = delete(&["a", "renamed"]).await.unwrap();
    assert!(!site.there("a").exists() && !site.there("renamed").exists());

    let plan = deploy::prepare_restore(hub, &site.backups(), done.id, &[], false).await.unwrap();
    assert_eq!(site.execute(site.approve(&plan), &cancel).await.unwrap().code, 0);
    assert_eq!(std::fs::read_to_string(site.there("a/b/one.txt")).unwrap(), "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mirror_can_also_change_this_computer() {
    let mut site = Site::new().await;
    site.write(site.there("a.txt"), "serwer");
    site.write(site.here("kat/stary.txt"), "stary");
    (site.pair.source, site.pair.target) = (site.pair.target.clone(), site.pair.source.clone());
    let options = Options { max_deletes: 1, max_delete_percent: 100, ..Options::new(Mode::Mirror) };
    let plan = deploy::prepare(&site.lab.hub, &site.pair, options, &CancellationToken::new(), &|_| {}).await.unwrap();
    assert_eq!(kinds(&plan.plan), [("a.txt", ActionKind::Create), ("kat/stary.txt", ActionKind::Delete)]);
    let done = site.apply(&plan.plan).await.unwrap();
    assert_eq!(done.code, 0, "{done:?}");
    assert!(!site.here("kat/stary.txt").exists());
    assert_eq!(site.apply(&site.restore(done.id, false).await).await.unwrap().code, 0);
    assert_eq!(read(site.here("kat/stary.txt")), "stary");
}

/// Site answering with the given status and text.
async fn page(status: u16, text: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/up", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = stream.read(&mut [0; 4096]).await;
            let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", text.len());
            let _ = stream.write_all((head + text).as_bytes()).await;
        }
    });
    address
}

/// Saves a project with steps and returns its pair of directories.
fn project_with(site: &Site, steps: Steps) -> (Project, Pair) {
    let mut project = Project {
        id: Uuid::new_v4(),
        name: "sklep".into(),
        local_root: site.pair.source.path.clone(),
        template: None,
        targets: Default::default(),
    };
    let rules = RuleSet::default();
    let target = Target { profile: site.profile.id, root: site.pair.target.path.clone(), rules, steps };
    project.targets.insert("prod".into(), target);
    site.lab.hub.store.save_project(&project).unwrap();
    let pair = Pair::of_project(&project, "prod", &site.profile).unwrap();
    (project, pair)
}

fn stages(done: &Deployment) -> Vec<(Stage, bool)> {
    done.steps.iter().map(|s| (s.stage, s.error.is_none())).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn cleaning_leaves_the_copies_of_the_last_deployment() {
    let site = Site::new().await;
    site.write(site.there("a.txt"), "0");
    let mut jobs = Vec::new();
    for text in ["11", "222"] {
        site.write(site.here("a.txt"), text);
        let mut plan = site.plan(Mode::Update).await;
        plan = plan.with_decisions(&[("a.txt".to_owned(), ActionKind::Replace)].into());
        let id = site.approve(&plan);
        jobs.push(site.execute(id, &CancellationToken::new()).await.unwrap().id);
    }
    let store = &site.lab.hub.store;
    assert_eq!(deploy::clean(store, &site.backups(), chrono::DateTime::UNIX_EPOCH).unwrap(), (0, 0));
    let later = chrono::Utc::now() + chrono::Duration::days(1);
    assert_eq!(deploy::clean(store, &site.backups(), later).unwrap(), (1, 1));
    assert!(!site.backups().join(jobs[0].to_string()).exists());
    assert!(store.backups_of(jobs[0]).unwrap().is_empty() && store.backups_of(jobs[1]).unwrap().len() == 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_and_the_check_surround_a_deployment() {
    let mut site = Site::new().await;
    site.write(site.here("a.php"), "nowa");
    site.write(site.there("a.php"), "stara");
    let steps = Steps {
        before: vec!["cat a.php # before".into()],
        after: vec!["cat a.php; echo; echo problem >&2".into()],
        check: Some(Check { url: page(200, "Sklep działa").await, status: None, contains: "działa".into() }),
        releases: None,
    };
    let (mut project, pair) = project_with(&site, steps.clone());
    site.pair = pair;
    let plan = site.plan(Mode::Update).await;
    assert!(deploy::needs_consent(&plan, Some(&site.profile)));
    let done = site.apply(&plan).await.unwrap();
    assert_eq!((done.code, done.error.clone()), (0, None), "{:?}", done.steps);
    let output: Vec<_> = done.steps.iter().map(|s| (s.stage, s.output.trim())).collect();
    assert_eq!(output, [(Stage::Before, "stara"), (Stage::After, "nowa\nproblem"), (Stage::Check, "HTTP 200")]);
    assert_eq!(site.lab.hub.store.deployment(done.id).unwrap(), done);

    // A failing command stops the work before anything is changed.
    site.write(site.here("a.php"), "jeszcze nowsza");
    project.targets.get_mut("prod").unwrap().steps.before = vec!["echo ups; exit 3".into()];
    let old = site.plan(Mode::Update).await;
    site.lab.hub.store.save_project(&project).unwrap();
    assert!(matches!(site.apply(&old).await, Err(Error::Conflict(_))), "the consent covers other commands");
    site.pair = Pair::of_project(&project, "prod", &site.profile).unwrap();
    let done = site.apply(&site.plan(Mode::Update).await).await.unwrap();
    assert_eq!((done.code, done.items.len(), stages(&done)), (9, 0, vec![(Stage::Before, false)]));
    assert_eq!(done.steps[0].output, "ups\n");
    assert_eq!(read(site.there("a.php")), "nowa");

    // A wrong answer of the site is reported, although the files are in place.
    let check = Check { url: page(500, "").await, ..Check::default() };
    project.targets.get_mut("prod").unwrap().steps = Steps { check: Some(check), ..Steps::default() };
    site.lab.hub.store.save_project(&project).unwrap();
    site.pair = Pair::of_project(&project, "prod", &site.profile).unwrap();
    let done = site.apply(&site.plan(Mode::Update).await).await.unwrap();
    assert_eq!((done.code, stages(&done)), (9, vec![(Stage::Check, false)]));
    assert_eq!(read(site.there("a.php")), "jeszcze nowsza");
    let back = site.apply(&site.restore(done.id, false).await).await.unwrap();
    assert_eq!((back.code, read(site.there("a.php"))), (0, "nowa".into()));
}

#[tokio::test(flavor = "multi_thread")]
async fn releases_switch_at_once_and_can_return() {
    let mut site = Site::new().await;
    site.write(site.here("index.php"), "1");
    site.write(site.here("lib/stay.php"), "zostaje");
    site.write(site.here("config/local.php"), "lokalny");
    let releases = Releases { keep: 2, shared: vec!["config/local.php".into(), "storage".into()], live: vec![] };
    let steps = Steps { after: vec!["test -L storage".into()], releases: Some(releases), ..Steps::default() };
    let (project, pair) = project_with(&site, steps);
    site.pair = pair;
    let kept = site.there("releases");
    let release = |id: &str, name: &str| kept.join(id).join(name);

    let done = site.apply(&site.plan(Mode::Update).await).await.unwrap();
    assert_eq!(done.code, 2, "the common paths do not exist yet: {done:?}");
    assert!(std::fs::read_dir(site.there("releases")).is_err());
    site.write(site.there("shared/config/local.php"), "serwerowy");
    site.write(site.there("shared/storage/f.txt"), "plik");

    let mut ids = Vec::new();
    let mut last = None;
    for text in ["1", "druga", "trzecia wersja"] {
        site.write(site.here("index.php"), text);
        // Releases are named after the time in seconds.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let plan = site.plan(Mode::Update).await;
        let expected = if ids.is_empty() { 2 } else { 1 };
        assert_eq!(plan.summary().writes, expected, "{:?}", kinds(&plan));
        let done = site.apply(&plan).await.unwrap();
        assert_eq!(done.code, 0, "{done:?}");
        let id = done.release.clone().unwrap().id;
        assert_eq!(
            (read(release(&id, "index.php")), read(release(&id, "lib/stay.php"))),
            (text.into(), "zostaje".into())
        );
        ids.push(id);
        last = Some(done);
    }
    let (hub, profile, root) = (site.lab.hub.clone(), site.profile.id, site.pair.target.path.clone());
    let serving =
        async || plikret_net::steps::current(&hub, profile, &root, &CancellationToken::new()).await.unwrap().unwrap();
    assert_eq!(serving().await, ids[2]);
    assert!(!release(&ids[0], "index.php").exists(), "only two releases are kept");
    assert_eq!(read(site.there("shared/config/local.php")), "serwerowy");

    // A failure before the change leaves the site as it was.
    let mut broken = project.clone();
    broken.targets.get_mut("prod").unwrap().steps.after = vec!["false".into()];
    site.lab.hub.store.save_project(&broken).unwrap();
    site.write(site.here("index.php"), "zepsuta");
    let pair = Pair::of_project(&broken, "prod", &site.profile).unwrap();
    site.pair = pair;
    let done = site.apply(&site.plan(Mode::Update).await).await.unwrap();
    assert_eq!((done.code, serving().await), (9, ids[2].clone()));
    assert!(!release(&done.release.unwrap().id, "index.php").exists());
    site.lab.hub.store.save_project(&project).unwrap();
    site.pair = Pair::of_project(&project, "prod", &site.profile).unwrap();

    let plan = site.restore(last.unwrap().id, false).await;
    assert!(deploy::needs_consent(&plan, Some(&site.profile)) && plan.changes_something());
    assert_eq!(site.apply(&plan).await.unwrap().code, 0);
    assert_eq!(serving().await, ids[1]);
    let forward = deploy::prepare_return(&site.lab.hub, &project, "prod", Some(&ids[2])).await.unwrap();
    assert_eq!(site.apply(&forward).await.unwrap().code, 0);
    assert_eq!(serving().await, ids[2]);
    // The state left by the return is compared from the beginning.
    let plan = site.plan(Mode::Update).await;
    assert_eq!((plan.summary().writes, plan.summary().conflicts), (1, 0), "{:?}", kinds(&plan));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_in_use_is_never_removed_and_an_unfinished_one_never_serves() {
    let mut site = Site::new().await;
    site.write(site.here("index.php"), "1");
    let releases = Releases { keep: 3, shared: vec![], live: vec![] };
    let steps = Steps { releases: Some(releases), ..Steps::default() };
    let (project, pair) = project_with(&site, steps);
    site.pair = pair;
    let kept = site.there("releases");
    let pause = || tokio::time::sleep(std::time::Duration::from_millis(1100));

    // Two plans prepared in the same second have the same release.
    let first = site.plan(Mode::Update).await;
    let mut second = site.plan(Mode::Update).await;
    second.release.clone_from(&first.release);
    second.target.clone_from(&first.target);
    second.policy.clone_from(&first.policy);
    assert_eq!(site.apply(&first).await.unwrap().code, 0);
    let id = first.release.clone().unwrap().id;
    assert_ne!(site.apply(&second).await.unwrap().code, 0);
    assert_eq!(read(kept.join(&id).join("index.php")), "1", "the release that serves the site stays");
    assert!(!kept.join(format!(".new-{id}")).exists());

    // Remains of an interrupted deployment.
    pause().await;
    let broken = chrono::Utc::now().format("%Y%m%d%H%M%S").to_string();
    site.write(kept.join(&broken).join("index.php"), "polowa");
    site.write(kept.join(format!(".new-{broken}")), "inne-wdrozenie");
    pause().await;
    let (hub, profile, root) = (site.lab.hub.clone(), site.profile.id, site.pair.target.path.clone());
    assert_eq!(plikret_net::steps::releases(&hub, profile, &root).await.unwrap(), std::slice::from_ref(&id));
    assert!(deploy::prepare_return(&hub, &project, "prod", Some(&broken)).await.is_err());
    site.write(site.here("index.php"), "druga");
    let done = site.apply(&site.plan(Mode::Update).await).await.unwrap();
    assert_eq!(done.code, 0, "{done:?}");
    assert!(!kept.join(&broken).exists() && !kept.join(format!(".new-{broken}")).exists());
    let back = deploy::prepare_return(&hub, &project, "prod", None).await.unwrap();
    assert_eq!(back.release.unwrap().id, id);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_files_of_a_commit_range_are_compared() {
    let mut site = Site::new().await;
    site.write(site.here("a.php"), "nowa");
    site.write(site.here("inny.php"), "poza zakresem");
    site.write(site.there("usuniety.php"), "stary");
    site.write(site.there("inny.php"), "stary");
    let paths = ["a.php", "usuniety.php"].map(String::from).into();
    site.pair.range = Some(Changes { commit: "abc".into(), paths });
    let plan = site.plan(Mode::Update).await;
    assert_eq!(kinds(&plan), [("a.php", ActionKind::Create), ("usuniety.php", ActionKind::Skip)]);
    assert_eq!(plan.revision, Some(Revision::Commit("abc".into())));

    let options = Options { max_deletes: 1, ..Options::new(Mode::Mirror) };
    let plan =
        deploy::prepare(&site.lab.hub, &site.pair, options, &CancellationToken::new(), &|_| {}).await.unwrap().plan;
    assert_eq!(site.apply(&plan).await.unwrap().code, 0);
    assert!(!site.there("usuniety.php").exists());
    assert_eq!(read(site.there("inny.php")), "stary");
}
