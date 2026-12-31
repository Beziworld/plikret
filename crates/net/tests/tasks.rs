//! Encrypted copies of sites and tasks on a real SSH server.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::*;
use plikret_core::Error;
use plikret_core::model::{Environment, Location, Profile};
use plikret_core::tasks::{Database, ORIGIN, Task, What, When, is_left};
use plikret_net::deploy::{self, Run};
use plikret_net::tasks::{self, Desk, Done};
use plikret_net::{archive, local};
use tokio_util::sync::CancellationToken;

const PASSWORD: &str = "długie hasło kopii";

struct Office {
    lab: Lab,
    server: SshServer,
    profile: Profile,
}

impl Office {
    async fn new() -> Self {
        let (server, lab) = (SshServer::start(), Lab::new());
        let profile = server.profile();
        lab.add(&profile, None).await;
        Self { lab, server, profile }
    }

    fn there(&self, name: &str) -> PathBuf {
        self.server.dir.path().join("root").join(name)
    }

    fn here(&self, name: &str) -> PathBuf {
        self.lab.dir.path().join(name)
    }

    fn place(&self, name: &str) -> Location {
        Location { profile: None, path: local::from_native(&self.here(name)) }
    }

    fn site(&self, name: &str) -> Location {
        remote(&self.profile, &format!("{}/{name}", self.server.root()))
    }

    fn save(&self, what: What) -> Task {
        let task = Task::new("nocna", When { days: When::EVERY_DAY, at: 180 }, what);
        self.lab.hub.store.save_task(&task).unwrap();
        self.lab.hub.vault.lock().unwrap().put(&task.secret_id(), PASSWORD).unwrap();
        task
    }

    fn archive(&self, databases: Vec<Database>) -> Task {
        self.save(What::Archive {
            source: self.site("www"),
            directory: self.here("kopie").to_string_lossy().into_owned(),
            databases,
            keep: 2,
            limit: None,
            exclude: vec!["cache".into()],
        })
    }

    async fn run(&self, task: &Task) -> Result<Done, Error> {
        let desk = Desk {
            hub: &self.lab.hub,
            queue: &|_, _| Ok(self.lab.queue.clone()),
            backups: &self.here("backups"),
            work: self.lab.dir.path(),
            cancel: &CancellationToken::new(),
            progress: &|_, _| {},
        };
        tasks::carry_out(&desk, task, true).await
    }

    async fn run_due(&self, task: &Task) -> Result<Done, Error> {
        let desk = Desk {
            hub: &self.lab.hub,
            queue: &|_, _| Ok(self.lab.queue.clone()),
            backups: &self.here("backups"),
            work: self.lab.dir.path(),
            cancel: &CancellationToken::new(),
            progress: &|_, _| {},
        };
        tasks::carry_out(&desk, task, false).await
    }

    async fn restore(&self, into: &str) -> PathBuf {
        let into = self.here(into);
        let none = CancellationToken::new();
        let (_, skipped) =
            archive::restore(&self.here("kopie"), PASSWORD.to_owned().into(), None, into.clone(), &none, quiet())
                .await
                .unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        into
    }
}

fn quiet() -> Arc<dyn Fn(u64, u64) + Send + Sync> {
    Arc::new(|_, _| {})
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Moves the date of a file far enough from the time of the copy.
fn age(path: &Path, hours: u64) {
    let time = std::time::SystemTime::now() - std::time::Duration::from_secs(hours * 3600);
    std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_site_with_its_database_comes_back_from_an_encrypted_copy() {
    let office = Office::new().await;
    office.server.program(
        "mysqldump",
        "[ \"$MYSQL_PWD\" = \"ta'jne \\$1\" ] || { echo 'Access denied' >&2; exit 2; }\necho \"-- $*\"",
    );
    for (name, text) in [("www/index.php", "<?php // 1"), ("www/img/logo.svg", "<svg/>"), ("www/cache/x", "x")] {
        write(&office.there(name), text);
        age(&office.there(name), 48);
    }
    let database = Database::parse("mysql://sklep@localhost/sklep_db").unwrap();
    let task = office.archive(vec![database.clone()]);

    // Without the password the dump fails, which does not stop the files.
    let done = office.run(&task).await.unwrap();
    assert!(done.failed && done.text.to_string().contains("Access denied"), "{}", done.text);
    office.lab.hub.vault.lock().unwrap().put(&database.secret_id(), "ta'jne $1").unwrap();

    write(&office.there("www/index.php"), "<?php // 2 nowa");
    let done = office.run(&task).await.unwrap();
    assert!(!done.failed, "{}", done.text);
    // Only the changed file was read again.
    assert!(done.text.to_string().ends_with("1."), "{}", done.text);
    assert!(!office.lab.hub.store.task_state(task.id).unwrap().failed);

    let password = || PASSWORD.to_owned().into();
    let list = archive::versions(&office.here("kopie"), password()).await.unwrap();
    assert_eq!((list.len(), list[0].files, list[0].databases.len()), (2, 2, 1));
    assert!(list[0].missing.is_empty() && list[1].missing.len() == 1);
    let none = CancellationToken::new();
    let (_, damaged) = archive::check(&office.here("kopie"), password(), None, &none, quiet()).await.unwrap();
    assert!(damaged.is_empty());

    let into = office.restore("odtworzone").await;
    assert_eq!(std::fs::read_to_string(into.join("files/index.php")).unwrap(), "<?php // 2 nowa");
    assert_eq!(std::fs::read_to_string(into.join("files/img/logo.svg")).unwrap(), "<svg/>");
    assert!(!into.join("files/cache").exists());
    let dump = std::fs::read_to_string(into.join("databases/sklep_db-mysql-localhost.sql")).unwrap();
    assert!(dump.contains("--user=sklep") && !dump.contains("jne"), "{dump}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_is_not_started_with_a_locked_vault_or_an_empty_source() {
    let office = Office::new().await;
    std::fs::create_dir(office.there("www")).unwrap();
    let task = office.archive(vec![]);
    assert!(matches!(office.run(&task).await, Err(Error::NotFound(_))));
    assert!(office.lab.hub.store.task_state(task.id).unwrap().failed);
    office.lab.hub.vault.lock().unwrap().lock();
    assert!(!tasks::is_ready(&office.lab.hub, &task).unwrap());
    assert!(matches!(office.run(&task).await, Err(Error::VaultLocked)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_copy_leaves_deletions_for_a_person() {
    let office = Office::new().await;
    write(&office.there("www/a.txt"), "nowa treść");
    write(&office.here("kopia/a.txt"), "stara");
    write(&office.here("kopia/obcy.txt"), "zostaje");
    let copy =
        |replace, mirror| What::Copy { source: office.site("www"), target: office.place("kopia"), replace, mirror };
    let mut task = office.save(copy(false, false));
    let read = |name: &str| std::fs::read_to_string(office.here("kopia").join(name)).unwrap();

    // Existing files stay without an agreement to replacing them.
    assert!(!office.run(&task).await.unwrap().failed);
    assert_eq!(read("a.txt"), "stara");
    task.what = copy(true, true);
    let done = office.run(&task).await.unwrap();
    assert_eq!(read("a.txt"), "nowa treść");
    assert_eq!(read("obcy.txt"), "zostaje");

    // The next run replaces the plan that waits, so they do not pile up.
    let first = done.waiting.expect("a plan with the deletion");
    let second = office.run(&task).await.unwrap().waiting.unwrap();
    let pending = office.lab.hub.store.pending_plans().unwrap();
    assert_eq!(pending.iter().map(|p| p.plan.plan_id).collect::<Vec<_>>(), [second]);
    assert_ne!(first, second);
    assert_eq!(pending[0].plan.summary().deletes, 1);

    // A file that is back in the source is not removed by an older plan.
    let store = &office.lab.hub.store;
    write(&office.there("www/obcy.txt"), "wrócił");
    store.decide_plan(second, &pending[0].digest, true).unwrap();
    let (backups, cancel) = (office.here("backups"), CancellationToken::new());
    let run = Run { hub: &office.lab.hub, queue: &office.lab.queue, backups: &backups, verify: false, cancel: &cancel };
    assert_eq!(deploy::execute(&run, second).await.unwrap().code, 4);
    assert_eq!(read("obcy.txt"), "zostaje");

    // A run without deletions and a change of the task withdraw the plan.
    for removal in [false, true] {
        std::fs::remove_file(office.there("www/obcy.txt")).unwrap();
        assert!(office.run(&task).await.unwrap().waiting.is_some());
        write(&office.there("www/obcy.txt"), "wrócił znowu");
        if removal {
            store.delete_task(task.id).unwrap();
        } else {
            assert!(office.run(&task).await.unwrap().waiting.is_none());
        }
        assert!(store.pending_plans().unwrap().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_done_by_another_program_is_not_repeated() {
    let office = Office::new().await;
    write(&office.there("www/a.txt"), "a");
    let mut task = office.save(What::Copy {
        source: office.site("www"),
        target: office.place("kopia"),
        replace: true,
        mirror: false,
    });
    task.created -= chrono::Duration::days(2);
    office.run_due(&task).await.unwrap();
    assert!(office.here("kopia/a.txt").exists());
    write(&office.there("www/b.txt"), "b");
    office.run_due(&task).await.unwrap();
    assert!(!office.here("kopia/b.txt").exists());
    office.run(&task).await.unwrap();
    assert!(office.here("kopia/b.txt").exists(), "a person may repeat it at any time");
}

#[tokio::test(flavor = "multi_thread")]
async fn production_is_never_changed_without_a_person() {
    let mut office = Office::new().await;
    office.profile.environment = Environment::Prod;
    office.lab.hub.store.save_profile(&office.profile).unwrap();
    write(&office.here("strona/a.txt"), "a");
    std::fs::create_dir(office.there("www")).unwrap();
    let task = office.save(What::Copy {
        source: office.place("strona"),
        target: office.site("www"),
        replace: true,
        mirror: false,
    });
    let done = office.run(&task).await.unwrap();
    assert!(done.waiting.is_some() && !office.there("www/a.txt").exists());

    // A person who comes the next day still finds the plan and it can be executed.
    let left = office.lab.hub.store.plan(done.waiting.unwrap()).unwrap();
    assert!(is_left(&left.origin) && !is_left(ORIGIN));
    assert!(left.plan.expires_at > chrono::Utc::now() + chrono::Duration::days(3));
    office.lab.hub.store.decide_plan(left.plan.plan_id, &left.digest, true).unwrap();
    let (backups, cancel) = (office.here("backups"), CancellationToken::new());
    let run = Run { hub: &office.lab.hub, queue: &office.lab.queue, backups: &backups, verify: false, cancel: &cancel };
    assert_eq!(deploy::execute(&run, left.plan.plan_id).await.unwrap().code, 0);
    assert_eq!(std::fs::read_to_string(office.there("www/a.txt")).unwrap(), "a");
}
