use std::path::Path;

use super::*;
use crate::model::{Auth, Location, Profile, Project, Protocol, Target};
use crate::store::TrustedHost;

const SECRET: &str = "hasło kopii 1";

struct Computer {
    _dir: tempfile::TempDir,
    data: DataDir,
    store: Store,
    vault: Vault,
}

impl Computer {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data = DataDir::open(dir.path().join("data")).unwrap();
        let mut vault = Vault::open(&data.vault()).unwrap();
        vault.set_password("hasło główne").unwrap();
        Self { store: Store::open(&data.database()).unwrap(), vault, data, _dir: dir }
    }

    fn joined(cloud: &Path, scope: Scope) -> Self {
        let mut c = Self::new();
        c.sync().enable(cloud, "komputer", scope, SECRET).unwrap();
        c
    }

    fn sync(&mut self) -> Sync<'_> {
        Sync { data: &self.data, store: &self.store, vault: &mut self.vault }
    }

    /// One exchange that must not need a decision.
    fn exchange(&mut self) -> usize {
        let merge = self.sync().prepare().unwrap();
        assert!(merge.conflicts.is_empty() && merge.skipped.is_empty(), "{:?} {:?}", merge.conflicts, merge.skipped);
        let count = merge.changes.len();
        self.sync().apply(merge).unwrap();
        count
    }

    fn add(&mut self, name: &str) -> Profile {
        let mut p = Profile::new(name, Protocol::Sftp, "h.example");
        p.local_root = format!("C:\\{name}");
        self.store.save_profile(&p).unwrap();
        self.vault.put(&p.secret_id(), "tajne").unwrap();
        p
    }

    fn rename(&self, id: Uuid, name: &str) {
        let mut p = self.store.profile(id).unwrap();
        p.name = name.into();
        self.store.save_profile(&p).unwrap();
    }
}

#[test]
fn second_computer_receives_everything_needed_to_connect() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    let p = a.add("sklep");
    let project = Project {
        id: Uuid::new_v4(),
        name: "Sklep".into(),
        local_root: "C:\\praca".into(),
        template: None,
        targets: [(
            "test".to_owned(),
            Target { profile: p.id, root: "/www".into(), rules: Default::default(), steps: Default::default() },
        )]
        .into(),
    };
    a.store.save_project(&project).unwrap();
    let host = TrustedHost { host: "[h.example]:22".into(), key: "K".into(), fingerprint: "SHA256:K".into() };
    a.store.trust_host(&host).unwrap();
    let place = Location { profile: Some(p.id), path: "/www".into() };
    a.store.set_setting(BOOKMARKS, &vec![("WWW", place)]).unwrap();
    a.exchange();

    let mut b = Computer::joined(cloud.path(), Scope::default());
    assert!(b.exchange() >= 5);
    let received = b.store.profile(p.id).unwrap();
    assert_eq!((received.name.as_str(), received.local_root.as_str()), ("sklep", ""));
    assert_eq!(b.vault.get(&p.secret_id()).unwrap().unwrap().as_str(), "tajne");
    assert_eq!(b.store.find_project("Sklep").unwrap().targets, project.targets);
    assert_eq!(b.store.trusted_hosts().unwrap(), [host]);
    assert_eq!(b.store.setting::<Vec<(String, Location)>>(BOOKMARKS).unwrap().unwrap().len(), 1);
    assert_eq!((a.exchange(), b.exchange(), a.exchange()), (0, 0, 0), "the exchange has to settle");
    assert_eq!(a.store.profile(p.id).unwrap(), p, "own directories stay");
}

#[test]
fn files_and_the_database_hold_no_readable_secrets() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    a.add("sklep");
    a.exchange();
    for file in files(cloud.path()).unwrap() {
        let text = std::fs::read_to_string(file).unwrap();
        assert!(!text.contains("tajne") && !text.contains("sklep") && !text.contains("h.example"));
    }
    let state = a.store.setting::<serde_json::Value>(STATE).unwrap().unwrap().to_string();
    let plain = hex::encode(Sha256::digest(b"\"tajne\""));
    assert!(!state.contains("tajne") && !state.contains(&plain));
}

#[test]
fn changes_and_removals_travel_in_both_directions() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    let (x, y) = (a.add("x"), a.add("y"));
    a.exchange();
    b.exchange();
    a.rename(x.id, "x2");
    b.store.delete_profile(y.id).unwrap();
    b.vault.remove(&y.secret_id()).unwrap();
    a.exchange();
    b.exchange();
    a.exchange();
    for c in [&a, &b] {
        let names: Vec<_> = c.store.profiles().unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["x2"]);
        assert!(!c.vault.contains(&y.secret_id()));
    }
}

#[test]
fn simultaneous_edits_lose_nothing_and_ask_once() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    let p = a.add("x");
    a.exchange();
    b.exchange();
    a.rename(p.id, "z-a");
    b.rename(p.id, "z-b");
    a.exchange();
    let mut merge = b.sync().prepare().unwrap();
    assert_eq!(merge.conflicts.len(), 1);
    assert_eq!(b.store.profile(p.id).unwrap().name, "z-b");
    let device = Sync::config(&b.store).unwrap().unwrap().device;
    let key = merge.conflicts[0].key.clone();
    merge.settle(&key, true, device);
    b.sync().apply(merge).unwrap();
    assert_eq!(b.store.profile(p.id).unwrap().name, "z-a");
    a.exchange();
    b.exchange();
    assert_eq!(a.store.profile(p.id).unwrap().name, "z-a");
}

#[test]
fn undecided_conflict_is_reported_again() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    let p = a.add("x");
    a.exchange();
    b.exchange();
    a.rename(p.id, "z-a");
    b.rename(p.id, "z-b");
    a.exchange();
    let merge = b.sync().prepare().unwrap();
    b.sync().apply(merge).unwrap();
    assert_eq!(b.store.profile(p.id).unwrap().name, "z-b");
    assert_eq!(b.sync().prepare().unwrap().conflicts.len(), 1);
}

#[test]
fn changed_server_identity_needs_a_decision() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    let host = |key: &str| TrustedHost { host: "[h]:22".into(), key: key.into(), fingerprint: key.into() };
    a.store.trust_host(&host("A")).unwrap();
    a.exchange();
    b.exchange();
    a.store.forget_host("[h]:22").unwrap();
    a.store.trust_host(&host("B")).unwrap();
    a.exchange();
    let merge = b.sync().prepare().unwrap();
    assert_eq!(merge.conflicts.len(), 1);
    b.sync().apply(merge).unwrap();
    assert_eq!(b.store.trusted_host("[h]:22").unwrap().unwrap().key, "A");
    a.exchange();
    assert_eq!(a.store.trusted_host("[h]:22").unwrap().unwrap().key, "B", "the refusal must not travel back");
    let mut merge = b.sync().prepare().unwrap();
    assert_eq!(merge.conflicts.len(), 1, "the question has to return");
    let device = Sync::config(&b.store).unwrap().unwrap().device;
    merge.settle("host/[h]:22", true, device);
    b.sync().apply(merge).unwrap();
    assert_eq!(b.store.trusted_host("[h]:22").unwrap().unwrap().key, "B");
}

#[test]
fn unfinished_file_is_skipped_and_read_later() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    let p = a.add("x");
    a.exchange();
    let file = files(cloud.path()).unwrap().remove(0);
    let whole = std::fs::read(&file).unwrap();
    std::fs::write(&file, &whole[..whole.len() / 2]).unwrap();
    let mut b = Computer::joined(cloud.path(), Scope::default());
    let merge = b.sync().prepare().unwrap();
    assert_eq!(merge.skipped.len(), 1);
    b.sync().apply(merge).unwrap();
    std::fs::write(&file, &whole).unwrap();
    b.exchange();
    assert!(b.store.profile(p.id).is_ok());
}

#[test]
fn wrong_password_cannot_join_the_group() {
    let cloud = tempfile::tempdir().unwrap();
    Computer::joined(cloud.path(), Scope::default()).exchange();
    let mut b = Computer::new();
    let refused = b.sync().enable(cloud.path(), "b", Scope::default(), "inne hasło 1");
    assert!(matches!(refused, Err(Error::Auth(_))));
    assert!(Sync::config(&b.store).unwrap().is_none());
}

#[test]
fn narrower_scope_removes_nothing_from_others() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    let mut p = a.add("prywatny");
    p.folder = "Dom".into();
    a.store.save_profile(&p).unwrap();
    a.exchange();
    let mut b = Computer::joined(cloud.path(), Scope::default());
    b.exchange();
    let mut config = Sync::config(&a.store).unwrap().unwrap();
    config.scope.folders = vec!["Praca".into()];
    a.store.set_setting(CONFIG, &Some(config)).unwrap();
    a.exchange();
    b.exchange();
    a.exchange();
    assert!(a.store.profile(p.id).is_ok() && b.store.profile(p.id).is_ok());
}

#[test]
fn key_file_arrives_only_when_chosen() {
    for keys in [false, true] {
        let cloud = tempfile::tempdir().unwrap();
        let scope = Scope { keys, ..Scope::default() };
        let mut a = Computer::joined(cloud.path(), scope.clone());
        let key = a.data.root().join("id");
        std::fs::write(&key, "KLUCZ").unwrap();
        let mut p = a.add("x");
        p.auth = Auth::Key { path: key.display().to_string() };
        a.store.save_profile(&p).unwrap();
        a.exchange();
        std::fs::remove_file(&key).unwrap();
        let mut b = Computer::joined(cloud.path(), scope);
        b.exchange();
        let Auth::Key { path } = b.store.profile(p.id).unwrap().auth else { panic!() };
        assert_eq!(std::fs::read_to_string(&path).ok(), keys.then(|| "KLUCZ".to_owned()));
        b.exchange();
        a.exchange();
        assert_eq!(a.store.profile(p.id).unwrap().auth, p.auth);
    }
}

#[test]
fn profile_removed_elsewhere_stays_when_a_project_needs_it() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    let p = a.add("x");
    a.exchange();
    b.exchange();
    let target = Target { profile: p.id, root: "/".into(), rules: Default::default(), steps: Default::default() };
    let project = Project {
        id: Uuid::new_v4(),
        name: "P".into(),
        local_root: String::new(),
        template: None,
        targets: [("t".to_owned(), target)].into(),
    };
    b.store.save_project(&project).unwrap();
    a.store.delete_profile(p.id).unwrap();
    a.vault.remove(&p.secret_id()).unwrap();
    a.exchange();
    b.exchange();
    a.exchange();
    for c in [&a, &b] {
        assert!(c.store.profile(p.id).is_ok());
        assert_eq!(c.store.find_project("P").unwrap().targets, project.targets);
        assert_eq!(c.vault.get(&p.secret_id()).unwrap().unwrap().as_str(), "tajne");
    }
}

#[test]
fn narrower_scope_keeps_jump_hosts_and_projects_of_others() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    let (jump, mut work, home) = (a.add("brama"), a.add("praca"), a.add("dom"));
    (work.folder, work.jump) = ("Praca".into(), Some(jump.id));
    a.store.save_profile(&work).unwrap();
    let target =
        |p: &Profile| Target { profile: p.id, root: "/".into(), rules: Default::default(), steps: Default::default() };
    let project = Project {
        id: Uuid::new_v4(),
        name: "P".into(),
        local_root: String::new(),
        template: None,
        targets: [("a".to_owned(), target(&work)), ("b".to_owned(), target(&home))].into(),
    };
    a.store.save_project(&project).unwrap();
    a.exchange();
    b.exchange();
    b.sync().set_scope(Scope { folders: vec!["Praca".into()], ..Scope::default() }).unwrap();
    b.exchange();
    a.exchange();
    let mut c = Computer::joined(cloud.path(), Scope { folders: vec!["Praca".into()], ..Scope::default() });
    c.exchange();
    a.exchange();
    for computer in [&a, &b] {
        assert_eq!(computer.store.find_project("P").unwrap().targets, project.targets);
        assert_eq!(computer.store.profile(work.id).unwrap().jump, Some(jump.id));
    }
    let received: BTreeSet<_> = c.store.profiles().unwrap().into_iter().map(|p| p.name).collect();
    assert_eq!(received, ["brama".to_owned(), "praca".to_owned()].into());
    assert!(c.store.projects().unwrap().is_empty());
}

#[test]
fn failed_write_is_repeated() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    a.exchange();
    let p = a.add("x");
    let own = cloud.path().join(own_file(Sync::config(&a.store).unwrap().unwrap().device));
    let old = std::fs::read(&own).unwrap();
    a.exchange();
    // The result of a write that never reached the directory.
    std::fs::write(&own, old).unwrap();
    a.exchange();
    b.exchange();
    assert!(b.store.profile(p.id).is_ok());
}

#[test]
fn restored_older_database_does_not_lose_new_changes() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    let p = a.add("x");
    a.exchange();
    let state: State = a.store.setting(STATE).unwrap().unwrap();
    a.rename(p.id, "z1");
    a.exchange();
    a.rename(p.id, "z2");
    a.exchange();
    b.exchange();
    a.store.set_setting(STATE, &state).unwrap();
    a.rename(p.id, "nowa");
    let merge = a.sync().prepare().unwrap();
    assert_eq!(merge.conflicts.len(), 1);
    assert_eq!(a.store.profile(p.id).unwrap().name, "nowa");
}

#[test]
fn copied_data_directory_gets_its_own_identifier() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    a.add("x");
    a.exchange();
    let mut config = Sync::config(&a.store).unwrap().unwrap();
    let device = config.device;
    config.host = "inny".into();
    a.store.set_setting(CONFIG, &Some(config)).unwrap();
    a.exchange();
    assert_ne!(Sync::config(&a.store).unwrap().unwrap().device, device);
    assert_eq!(files(cloud.path()).unwrap().len(), 2);
}

#[test]
fn automatic_copies_follow_changes_and_keep_the_chosen_number() {
    let mut a = Computer::new();
    assert!(a.sync().set_copies(Copies { enabled: true, kept: 2 }, None).is_err());
    a.sync().set_copies(Copies { enabled: true, kept: 2 }, Some(SECRET)).unwrap();
    for name in ["a", "b", "c"] {
        a.add(name);
        assert!(a.sync().copy_changes().unwrap());
        assert!(!a.sync().copy_changes().unwrap());
    }
    assert_eq!(Sync::copies(&a.data).unwrap().len(), 2);
}

#[test]
fn copy_restores_the_previous_state() {
    let mut a = Computer::new();
    let p = a.add("x");
    let file = a.data.root().join("kopia.plikret");
    assert_eq!(a.sync().export(&file, &Scope::default(), SECRET).unwrap(), 1);
    a.rename(p.id, "zmieniony");
    let extra = a.add("nowy");
    let merge = a.sync().open_copy(&file, SECRET, true).unwrap();
    a.sync().load_copy(merge, SECRET).unwrap();
    assert_eq!(a.store.profiles().unwrap(), std::slice::from_ref(&p));
    // The state before loading can be restored as well.
    let copy = Sync::copies(&a.data).unwrap().remove(0);
    let merge = a.sync().open_copy(&copy, SECRET, true).unwrap();
    a.sync().load_copy(merge, SECRET).unwrap();
    assert_eq!(a.store.profile(p.id).unwrap().name, "zmieniony");
    assert_eq!(a.vault.get(&extra.secret_id()).unwrap().unwrap().as_str(), "tajne");
}

fn in_folder(folder: &str) -> Scope {
    Scope { folders: vec![folder.into()], ..Scope::default() }
}

fn move_to(c: &Computer, id: Uuid, folder: &str) {
    let mut p = c.store.profile(id).unwrap();
    p.folder = folder.into();
    c.store.save_profile(&p).unwrap();
}

fn project_of(name: &str, profile: Uuid) -> Project {
    let target = Target { profile, root: "/".into(), rules: Default::default(), steps: Default::default() };
    Project {
        id: Uuid::new_v4(),
        name: name.into(),
        local_root: String::new(),
        template: None,
        targets: [("t".to_owned(), target)].into(),
    }
}

/// Changes the content of the only file in the directory.
fn rewrite(cloud: &Path, change: impl FnOnce(&mut Content)) {
    let file = files(cloud).unwrap().remove(0);
    let mut content = envelope::decode(&envelope::read(&file).unwrap(), SECRET).unwrap();
    change(&mut content);
    envelope::write(&file, &content, SECRET).unwrap();
}

#[test]
fn an_item_made_private_is_not_overwritten_and_can_return() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    let (p, gone) = (a.add("sklep"), a.add("usuwany"));
    for id in [p.id, gone.id] {
        move_to(&a, id, "Praca");
    }
    a.exchange();
    let mut b = Computer::joined(cloud.path(), in_folder("Praca"));
    b.exchange();
    for id in [p.id, gone.id] {
        move_to(&b, id, "Dom");
    }
    b.rename(p.id, "prywatny");
    b.exchange();
    b.store.delete_profile(gone.id).unwrap();
    b.vault.remove(&gone.secret_id()).unwrap();
    // A changed file is read again, but it holds only older versions.
    a.add("inny");
    a.exchange();
    assert_eq!(b.exchange(), 0);
    a.exchange();
    let kept = b.store.profile(p.id).unwrap();
    assert_eq!((kept.name.as_str(), kept.folder.as_str()), ("prywatny", "Dom"));
    assert!(b.store.profile(gone.id).is_err());
    assert!(a.store.profile(gone.id).is_ok(), "a removal outside the chosen folders stays private");
    assert_eq!(a.store.profile(p.id).unwrap().name, "sklep");

    b.sync().set_scope(Scope::default()).unwrap();
    b.exchange();
    a.exchange();
    assert_eq!(a.store.profile(p.id).unwrap().name, "prywatny");
    assert!(b.store.profile(gone.id).is_ok(), "with all folders both computers have the same servers");
}

#[test]
fn an_item_moved_to_a_chosen_folder_elsewhere_arrives() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    let p = a.add("x");
    move_to(&a, p.id, "Dom");
    a.exchange();
    let mut b = Computer::joined(cloud.path(), Scope::default());
    b.exchange();
    b.sync().set_scope(in_folder("Praca")).unwrap();
    b.exchange();
    move_to(&a, p.id, "Praca");
    a.exchange();
    b.exchange();
    assert_eq!(b.store.profile(p.id).unwrap().folder, "Praca");
    assert_eq!((a.exchange(), b.exchange(), a.exchange()), (0, 0, 0));
    assert!(b.vault.contains(&p.secret_id()));
}

#[test]
fn a_replaced_key_arrives_although_the_profile_did_not_change() {
    let cloud = tempfile::tempdir().unwrap();
    let scope = Scope { keys: true, ..Scope::default() };
    let mut a = Computer::joined(cloud.path(), scope.clone());
    let key = a.data.root().join("id");
    std::fs::write(&key, "PIERWSZY").unwrap();
    let mut p = a.add("x");
    p.auth = Auth::Key { path: key.display().to_string() };
    a.store.save_profile(&p).unwrap();
    a.exchange();
    // Another file with the same path must be neither used nor replaced.
    let mut b = Computer::joined(cloud.path(), scope);
    std::fs::write(&key, "OBCY").unwrap();
    b.exchange();
    let content = |c: &Computer| {
        let Auth::Key { path } = c.store.profile(p.id).unwrap().auth else { panic!() };
        std::fs::read_to_string(path).unwrap()
    };
    assert_eq!((content(&b).as_str(), std::fs::read_to_string(&key).unwrap().as_str()), ("PIERWSZY", "OBCY"));
    std::fs::write(&key, "DRUGI").unwrap();
    a.exchange();
    b.exchange();
    assert_eq!(content(&b), "DRUGI");
    assert_eq!((a.exchange(), b.exchange()), (0, 0));
}

#[test]
fn properties_of_a_newer_version_are_not_a_change() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    let p = a.add("x");
    a.exchange();
    let key = format!("profile/{}", p.id);
    rewrite(cloud.path(), |c| {
        c.items.get_mut(&key).unwrap().value.as_mut().unwrap()["invented"] = "x".into();
    });
    let mut b = Computer::joined(cloud.path(), Scope::default());
    b.exchange();
    let clock = |c: &Computer| c.store.setting::<State>(STATE).unwrap().unwrap().items[&key].clock.clone();
    let received = clock(&b);
    b.add("y");
    b.exchange();
    assert_eq!(clock(&b), received);
}

#[test]
fn items_that_cannot_be_used_do_not_stop_the_others() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    let (good, bad) = (a.add("dobry"), a.add("zly"));
    a.store.save_project(&project_of("P", bad.id)).unwrap();
    a.exchange();
    rewrite(cloud.path(), |c| {
        let item = c.items.get_mut(&format!("profile/{}", bad.id)).unwrap();
        item.value.as_mut().unwrap()["protocol"] = "teleport".into();
    });
    let mut b = Computer::joined(cloud.path(), Scope::default());
    let merge = b.sync().prepare().unwrap();
    assert_eq!(merge.skipped.len(), 1);
    b.sync().apply(merge).unwrap();
    assert!(b.store.profile(good.id).is_ok() && b.store.projects().unwrap().is_empty());
    assert!(!b.vault.contains(&bad.secret_id()), "it would later look like a removed password");
    assert_eq!(b.sync().prepare().unwrap().skipped.len(), 1, "the file is read again after an update");
}

#[test]
fn a_server_removed_here_returns_when_a_new_project_needs_it() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    let p = a.add("x");
    a.exchange();
    b.exchange();
    a.store.delete_profile(p.id).unwrap();
    a.vault.remove(&p.secret_id()).unwrap();
    let project = project_of("P", p.id);
    b.store.save_project(&project).unwrap();
    b.exchange();
    a.exchange();
    b.exchange();
    a.exchange();
    for c in [&a, &b] {
        assert_eq!(c.store.find_project("P").unwrap().targets, project.targets);
        assert!(c.store.profile(p.id).is_ok() && c.vault.contains(&p.secret_id()));
    }
}

#[test]
fn a_project_without_its_server_is_left_out_and_reported() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    let (p, other) = (a.add("x"), a.add("y"));
    a.store.save_project(&project_of("P", p.id)).unwrap();
    a.exchange();
    rewrite(cloud.path(), |c| {
        c.items.remove(&format!("profile/{}", p.id));
    });
    let mut b = Computer::joined(cloud.path(), Scope::default());
    let merge = b.sync().prepare().unwrap();
    assert_eq!(merge.skipped.len(), 1);
    b.sync().apply(merge).unwrap();
    assert!(b.store.projects().unwrap().is_empty() && b.store.profile(other.id).is_ok());
}

#[test]
fn a_removed_own_file_is_written_again() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    a.add("x");
    a.exchange();
    std::fs::remove_file(files(cloud.path()).unwrap().remove(0)).unwrap();
    let merge = a.sync().prepare().unwrap();
    assert!(!merge.is_idle());
    a.sync().apply(merge).unwrap();
    assert_eq!(files(cloud.path()).unwrap().len(), 1);
}

#[test]
fn a_change_made_during_the_exchange_is_not_lost() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    let p = a.add("x");
    a.exchange();
    let merge = b.sync().prepare().unwrap();
    // Records that do not take part in the exchange change all the time.
    b.store.set_setting("unrelated", &1).unwrap();
    b.sync().apply(merge).unwrap();
    a.rename(p.id, "z-a");
    a.exchange();
    let merge = b.sync().prepare().unwrap();
    let another = Store::open(&b.data.database()).unwrap();
    let mut mine = another.profile(p.id).unwrap();
    mine.name = "z-b".into();
    another.save_profile(&mine).unwrap();
    assert!(matches!(b.sync().apply(merge), Err(Error::Conflict(_))));
    assert_eq!(b.store.profile(p.id).unwrap().name, "z-b");

    let at = b.store.revision().unwrap();
    another.set_setting("unrelated", &2).unwrap();
    assert!(!b.store.change_sites(&Default::default(), at, || Ok(())).unwrap());
}

#[test]
fn a_password_changed_by_another_program_is_sent() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), Scope::default());
    let p = a.add("x");
    a.exchange();
    let mut other = Vault::open(&a.data.vault()).unwrap();
    other.unlock("hasło główne").unwrap();
    other.put(&p.secret_id(), "nowe").unwrap();
    a.exchange();
    let mut b = Computer::joined(cloud.path(), Scope::default());
    b.exchange();
    assert_eq!(b.vault.get(&p.secret_id()).unwrap().unwrap().as_str(), "nowe");
}

#[test]
fn chosen_folders_hide_identities_of_other_servers() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::joined(cloud.path(), in_folder("Praca"));
    let mut p = a.add("x");
    (p.folder, p.host) = ("Praca".into(), "Work.example".into());
    a.store.save_profile(&p).unwrap();
    let host = |name: &str| TrustedHost {
        host: format!("ssh://[{name}]:{}", p.port),
        key: "K".into(),
        fingerprint: "K".into(),
    };
    for name in ["work.example", "dom.example"] {
        a.store.trust_host(&host(name)).unwrap();
    }
    a.exchange();
    let mut b = Computer::joined(cloud.path(), Scope::default());
    b.exchange();
    assert_eq!(b.store.trusted_hosts().unwrap(), [host("work.example")]);
}

#[test]
fn other_copies_in_the_directory_take_no_part() {
    let cloud = tempfile::tempdir().unwrap();
    let mut a = Computer::new();
    a.add("stary");
    a.sync().export(&cloud.path().join("plikret-servers.plikret"), &Scope::default(), "zupełnie inne").unwrap();
    let mut b = Computer::joined(cloud.path(), Scope::default());
    assert_eq!(b.exchange(), 0);
    assert!(b.store.profiles().unwrap().is_empty());
}

#[test]
fn a_file_without_news_is_read_once() {
    let cloud = tempfile::tempdir().unwrap();
    let (mut a, mut b) =
        (Computer::joined(cloud.path(), Scope::default()), Computer::joined(cloud.path(), Scope::default()));
    a.add("x");
    a.exchange();
    b.exchange();
    a.exchange();
    rewrite(cloud.path(), |c| c.created = Utc::now());
    for c in [&mut a, &mut b] {
        let merge = c.sync().prepare().unwrap();
        if merge.is_idle() {
            let seen = merge.seen.clone();
            c.sync().note_exchange(&merge).unwrap();
            drop(merge);
            let state: State = c.store.setting(STATE).unwrap().unwrap();
            assert!(seen.iter().all(|(name, digest)| state.seen.get(name) == Some(digest)));
            assert_eq!(state.seen.len(), 2, "the own file is remembered as well");
        } else {
            c.sync().apply(merge).unwrap();
        }
    }
}
