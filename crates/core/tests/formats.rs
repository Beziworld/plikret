//! Files written by earlier versions stay readable.
//!
//! The data were created by the released programs, so they must not be
//! generated again with the current code.

use plikret_core::connection::FtpMode;
use plikret_core::exchange::{Format, Import};
use plikret_core::model::{Auth, Environment, Profile, Protocol};
use plikret_core::store::Store;

const DATABASE: &str = include_str!("data/database-0.1.sql");
const PROFILES: &str = include_str!("data/profiles-0.1.json");

fn check(profiles: &[Profile]) {
    let find = |name: &str| profiles.iter().find(|p| p.name == name).unwrap();
    assert_eq!(profiles.len(), 3);
    let (shop, files, behind) = (find("Shop"), find("Files"), find("Behind"));
    assert_eq!((shop.folder.as_str(), shop.environment, shop.port), ("Acme", Environment::Test, 22));
    assert!(matches!(&shop.auth, Auth::Key { path } if path == "C:\\keys\\id"));
    assert_eq!((files.protocol, files.ftp_mode, files.limit_kib), (Protocol::Ftps, FtpMode::Active, 500));
    assert!(behind.read_only && behind.jump == Some(shop.id));
}

#[test]
fn a_database_of_the_first_release_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plikret.db");
    rusqlite::Connection::open(&path).unwrap().execute_batch(DATABASE).unwrap();
    let store = Store::open(&path).unwrap();
    check(&store.profiles().unwrap());
    let project = store.find_project("Site").unwrap();
    let target = &project.targets["test"];
    assert_eq!((target.root.as_str(), target.rules.protect.len()), ("/srv/www/site", 8));
    assert!(target.steps.is_empty());
    assert_eq!(store.setting::<String>("updates").unwrap().as_deref(), Some("notify"));
    // The data stay valid after a write by the current version.
    store.save_project(&project).unwrap();
    assert_eq!(store.find_project("Site").unwrap(), project);
}

#[test]
fn a_database_of_a_newer_version_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plikret.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(&DATABASE.replace("user_version = 1", "user_version = 9000")).unwrap();
    assert!(Store::open(&path).is_err());
    let left: i64 = db.query_row("SELECT count(*) FROM profiles", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 3);
}

#[test]
fn profiles_exported_by_the_first_release_are_imported() {
    let format = Format::detect(PROFILES.as_bytes()).unwrap();
    let import = Import::parse(format, PROFILES.as_bytes(), false).unwrap();
    check(&import.items.into_iter().map(|i| i.profile).collect::<Vec<_>>());
}
