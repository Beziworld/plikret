//! What happens to files that already exist in the target.

mod common;

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use common::*;
use libunftp::options::ActivePassiveMode;
use plikret_core::manner::{Existing, Manner, TransferType, Types};
use plikret_core::model::{Deployment, Location, Profile, Protocol};
use plikret_core::plan::{ActionKind, Plan};
use plikret_net::deploy::{self, Run};
use plikret_net::local;
use tokio_util::sync::CancellationToken;

struct Place {
    lab: Lab,
    from: PathBuf,
    disk: PathBuf,
    target: Location,
}

impl Place {
    fn new(lab: Lab, disk: PathBuf, target: Location) -> Self {
        let from = lab.dir.path().join("zrodlo");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&disk).unwrap();
        Self { lab, from, disk, target }
    }

    /// Writes a file changed the given number of minutes ago.
    fn write(&self, here: bool, name: &str, data: &[u8], age: u64) {
        let path = if here { self.from.join(name) } else { self.disk.join(name) };
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, data).unwrap();
        let time = SystemTime::now() - Duration::from_secs(age * 60);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
    }

    fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.disk.join(name)).unwrap()
    }

    async fn plan(&self, names: &[&str], manner: &Manner) -> (Plan, usize) {
        let source = Location { profile: None, path: local::from_native(&self.from) };
        let names = names.iter().map(|n| (*n).to_owned()).collect();
        let cancel = CancellationToken::new();
        let (plan, decisions) =
            deploy::prepare_copy(&self.lab.hub, source, self.target.clone(), names, manner, &cancel, &|_| {})
                .await
                .unwrap();
        (if decisions.is_empty() { plan } else { plan.with_decisions(&decisions) }, decisions.len())
    }

    async fn apply(&self, plan: &Plan) -> Deployment {
        let digest = self.lab.hub.store.save_plan(plan, "test").unwrap();
        self.lab.hub.store.decide_plan(plan.plan_id, &digest, true).unwrap();
        let (backups, cancel) = (self.lab.dir.path().join("backups"), CancellationToken::new());
        let run = Run { hub: &self.lab.hub, queue: &self.lab.queue, backups: &backups, verify: false, cancel: &cancel };
        deploy::execute(&run, plan.plan_id).await.unwrap()
    }
}

fn manner(existing: Existing) -> Manner {
    Manner { existing, types: Types::default() }
}

async fn on_server(profile: &Profile, secret: Option<&str>, disk: PathBuf, root: &str) -> Place {
    let lab = Lab::new();
    lab.add(profile, secret).await;
    Place::new(lab, disk, remote(profile, root))
}

#[tokio::test(flavor = "multi_thread")]
async fn chosen_way_decides_about_every_file() {
    let server = SshServer::start();
    let place =
        on_server(&server.profile(), None, server.dir.path().join("root/www"), &format!("{}/www", server.root())).await;
    let files = [("nowszy", 1, 9, "inny"), ("starszy", 9, 1, "inny"), ("rowny", 1, 9, "abcd")];
    for (name, here, there, old) in files {
        place.write(true, name, b"dcba", here);
        place.write(false, name, old.as_bytes(), there);
    }
    place.write(true, "dluzszy", b"poczatek i koniec", 9);
    place.write(false, "dluzszy", b"poczatek", 1);
    let names = ["dluzszy", "nowszy", "rowny", "starszy"];
    use ActionKind::{Rename, Replace, Resume, Skip};
    let cases = [
        (Existing::Replace, [Replace; 4]),
        (Existing::Skip, [Skip; 4]),
        (Existing::Rename, [Rename; 4]),
        (Existing::Newer, [Skip, Replace, Replace, Skip]),
        (Existing::DifferentSize, [Replace, Skip, Skip, Skip]),
        (Existing::DifferentSizeOrNewer, [Replace, Replace, Replace, Skip]),
        (Existing::Resume, [Resume, Skip, Skip, Skip]),
    ];
    for (existing, expected) in cases {
        let (plan, decided) = place.plan(&names, &manner(existing)).await;
        assert_eq!(plan.actions.iter().map(|a| a.kind).collect::<Vec<_>>(), expected, "{existing:?}");
        assert!(decided == 4 && deploy::is_settled(&plan), "{existing:?}");
    }
    let (plan, decided) = place.plan(&names, &manner(Existing::Ask)).await;
    assert!(decided == 0 && !deploy::is_settled(&plan));
}

#[tokio::test(flavor = "multi_thread")]
async fn resuming_continues_only_the_same_file() {
    let (ssh, ftp) = (SshServer::start(), FtpServer::plain(ActivePassiveMode::PassiveOnly).await);
    let lab = Lab::new();
    let folder = lab.dir.path().join("cel");
    let here = Location { profile: None, path: local::from_native(&folder) };
    let places = [
        on_server(&ssh.profile(), None, ssh.dir.path().join("root/www"), &format!("{}/www", ssh.root())).await,
        on_server(&ftp.plain_profile(), Some("tajne"), ftp.dir.path().join("root/www"), "/www").await,
        Place::new(lab, folder, here),
    ];
    let data = content(3_000_001);
    for place in &places {
        place.write(true, "film", &data, 9);
        place.write(false, "film", &data[..2_000_000], 1);
        let (plan, _) = place.plan(&["film"], &manner(Existing::Resume)).await;
        assert_eq!(plan.actions[0].kind, ActionKind::Resume);
        assert!(deploy::needs_consent(&plan, None));
        let done = place.apply(&plan).await;
        assert_eq!(done.code, 0, "{done:?}");
        assert!(place.read("film") == data);

        // Another file of the same name stays as it was.
        let other = &content(2_500_000)[500_000..];
        place.write(false, "film", other, 1);
        let (plan, _) = place.plan(&["film"], &manner(Existing::Resume)).await;
        let done = place.apply(&plan).await;
        assert_ne!(done.code, 0, "{:?} {done:?}", plan.actions);
        assert!(matches!(done.items[0].error, Some(ref m) if m.is("error.conflict")), "{:?}", done.items[0].error);
        assert!(place.read("film") == other);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn resuming_is_not_offered_where_it_cannot_work() {
    let web = HttpServer::webdav().await;
    let place = on_server(&web.profile(Protocol::WebDav), Some("tajne"), web.dir.path().join("www"), "/www").await;
    place.write(true, "film", b"poczatek i koniec", 9);
    place.write(false, "film", b"poczatek", 1);
    let (plan, decided) = place.plan(&["film"], &manner(Existing::Resume)).await;
    assert!(decided == 0 && !deploy::is_settled(&plan));
    assert!(!plan.actions[0].choices(plan.mode).contains(&ActionKind::Resume));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_name_keeps_both_files() {
    let server = SshServer::start();
    let place =
        on_server(&server.profile(), None, server.dir.path().join("root/www"), &format!("{}/www", server.root())).await;
    place.write(true, "raport.txt", b"nowy", 1);
    place.write(false, "raport.txt", b"stary raport", 9);
    place.write(false, "Raport (1).txt", b"zajety", 9);
    place.write(true, "dane/.env", b"nowy", 1);
    place.write(false, "dane/.env", b"stary plik", 9);
    let (plan, _) = place.plan(&["dane", "raport.txt"], &manner(Existing::Rename)).await;
    let done = place.apply(&plan).await;
    assert_eq!(done.code, 0, "{done:?}");
    assert_eq!(place.read("raport.txt"), b"stary raport");
    assert_eq!(place.read("Raport (1).txt"), b"zajety");
    assert_eq!(place.read("raport (2).txt"), b"nowy");
    assert_eq!((place.read("dane/.env"), place.read("dane/.env (1)")), (b"stary plik".into(), b"nowy".into()));
    // The next copy finds the names taken by the previous one.
    let (plan, _) = place.plan(&["raport.txt"], &manner(Existing::Rename)).await;
    assert!(plan.actions[0].path == "raport (3).txt" && place.apply(&plan).await.code == 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn replaced_file_has_a_copy_and_types_concern_only_ftp() {
    let (ssh, ftp) = (SshServer::start(), FtpServer::plain(ActivePassiveMode::PassiveOnly).await);
    let places = [
        on_server(&ssh.profile(), None, ssh.dir.path().join("root/www"), &format!("{}/www", ssh.root())).await,
        on_server(&ftp.plain_profile(), Some("tajne"), ftp.dir.path().join("root/www"), "/www").await,
    ];
    let types = Types { mode: TransferType::Auto, ..Types::default() };
    for (place, text) in places.iter().zip([false, true]) {
        place.write(true, "a.txt", b"nowy\r\n", 1);
        place.write(false, "a.txt", b"stary plik\r\n", 9);
        place.write(true, "b.zip", b"nowy", 1);
        let manner = Manner { existing: Existing::Replace, types: types.clone() };
        let (plan, _) = place.plan(&["a.txt", "b.zip"], &manner).await;
        assert_eq!(plan.actions.iter().map(|a| a.text).collect::<Vec<_>>(), [text, false]);
        let done = place.apply(&plan).await;
        assert_eq!(done.code, 0, "{done:?}");
        let backups = place.lab.dir.path().join("backups");
        let back = deploy::prepare_restore(&place.lab.hub, &backups, done.id, &[], false).await.unwrap();
        assert_eq!(place.apply(&back).await.code, 0);
        assert_eq!(place.read("a.txt"), b"stary plik\r\n");
    }
}
