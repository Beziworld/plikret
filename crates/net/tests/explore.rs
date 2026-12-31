//! Searching, sizes, permissions, archives and tunnels on a real SSH server.

mod common;

use std::path::PathBuf;

use common::*;
use plikret_core::Error;
use plikret_core::find::Query;
use plikret_core::model::{Location, Profile, Protocol};
use plikret_net::{explore, ops};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

struct Desk {
    lab: Lab,
    profile: Profile,
    root: Location,
    server: SshServer,
}

impl Desk {
    async fn new() -> Self {
        let (server, lab) = (SshServer::start(), Lab::new());
        let profile = server.profile();
        lab.add(&profile, None).await;
        let root = Location { profile: Some(profile.id), path: profile.remote_root.clone() };
        let desk = Self { lab, profile, root, server };
        for (name, text) in [
            ("sklep/config.php", "$host = 'baza';"),
            ("sklep/it's.php", "$host = 'baza'; // $(id)"),
            ("sklep/img/logo.png", "\0baza"),
            ("sklep/opis.txt", "nic"),
        ] {
            let path = desk.path(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        desk
    }

    fn path(&self, name: &str) -> PathBuf {
        self.server.dir.path().join("root").join(name)
    }

    async fn search(&self, place: &Location, query: Query) -> Vec<String> {
        let result = explore::search(&self.lab.hub, place, &query, &CancellationToken::new(), &|_| {}).await.unwrap();
        assert!(!result.cut && result.skipped == 0);
        result.found.into_iter().map(|f| f.path).collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_found_by_name_and_by_content() {
    let desk = Desk::new().await;
    let named = |name: &str| Query { name: name.into(), ..Query::default() };
    let containing = |text: &str| Query { text: text.into(), ..Query::default() };
    let here = Location { profile: None, path: plikret_net::local::from_native(&desk.path("")) };
    for place in [&desk.root, &here] {
        assert_eq!(desk.search(place, named("*.php")).await, ["sklep/config.php", "sklep/it's.php"]);
        assert_eq!(desk.search(place, containing("'baza'")).await, ["sklep/config.php", "sklep/it's.php"]);
        assert_eq!(desk.search(place, containing("$(id)")).await, ["sklep/it's.php"]);
        assert_eq!(desk.search(place, containing("-e")).await, [""; 0]);
        let both = Query { name: "config".into(), ..containing("baza") };
        assert_eq!(desk.search(place, both).await, ["sklep/config.php"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn archives_never_replace_existing_entries() {
    let desk = Desk::new().await;
    let (hub, cancel) = (&*desk.lab.hub, CancellationToken::new());
    let names = ["sklep".to_owned()];
    explore::pack(hub, &desk.root, &names, "kopia.tar.gz", &cancel).await.unwrap();
    let again = explore::pack(hub, &desk.root, &names, "kopia.tar.gz", &cancel).await;
    assert!(matches!(again, Err(Error::Conflict(_))), "{again:?}");

    explore::unpack(hub, &desk.root, "kopia.tar.gz", "nowy", &cancel).await.unwrap();
    assert_eq!(std::fs::read_to_string(desk.path("nowy/sklep/opis.txt")).unwrap(), "nic");
    let taken = explore::unpack(hub, &desk.root, "kopia.tar.gz", "sklep", &cancel).await;
    assert!(matches!(taken, Err(Error::Conflict(_))), "{taken:?}");

    // A damaged archive and a missing file leave nothing behind.
    std::fs::write(desk.path("zla.tar.gz"), "to nie jest archiwum").unwrap();
    assert!(explore::unpack(hub, &desk.root, "zla.tar.gz", "zla", &cancel).await.is_err());
    assert!(!desk.path("zla").exists());
    assert!(explore::pack(hub, &desk.root, &["brak".into()], "brak.tar.gz", &cancel).await.is_err());
    assert!(!desk.path("brak.tar.gz").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn sizes_space_and_permissions_cover_whole_trees() {
    let desk = Desk::new().await;
    let (hub, cancel) = (&*desk.lab.hub, CancellationToken::new());
    std::fs::write(desk.path("sklep/duzy.bin"), vec![1; 300_000]).unwrap();
    let names = ["sklep".to_owned()];
    let sizes = explore::sizes(hub, &desk.root, &names, &cancel, &|_| {}).await.unwrap();
    assert!(sizes[0].1 >= 290_000 && sizes[0].1 < 2_000_000, "{sizes:?}");
    let here = Location { profile: None, path: plikret_net::local::from_native(&desk.path("")) };
    let exact = explore::sizes(hub, &here, &names, &cancel, &|_| {}).await.unwrap();
    assert_eq!(exact[0].1, 300_000 + 15 + 24 + 5 + 3);
    let space = explore::space(hub, &desk.root, &cancel).await.unwrap();
    assert!(space.total > space.free && space.free > 0, "{space:?}");
    #[cfg(windows)]
    assert!(explore::space(hub, &here, &cancel).await.unwrap().total > 0);

    let modes = (Some(0o644), Some(0o755));
    let count = explore::set_modes(hub, &desk.root, &names, modes, &cancel, &|_| {}).await.unwrap();
    assert_eq!(count, 7);
    let only = explore::set_modes(hub, &desk.root, &names, (None, Some(0o755)), &cancel, &|_| {}).await.unwrap();
    assert_eq!(only, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn many_names_change_together_or_not_at_all() {
    let desk = Desk::new().await;
    let place = Location { path: format!("{}/sklep", desk.root.path), ..desk.root.clone() };
    let pairs = |list: &[(&str, &str)]| list.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect::<Vec<_>>();
    let wrong = pairs(&[("config.php", "a.php"), ("it's.php", "opis.txt")]);
    assert!(matches!(ops::rename_many(&desk.lab.hub, &place, &wrong).await, Err(Error::Conflict(_))));
    assert!(desk.path("sklep/config.php").exists());
    let swap = pairs(&[("config.php", "opis.txt"), ("opis.txt", "config.php")]);
    ops::rename_many(&desk.lab.hub, &place, &swap).await.unwrap();
    assert_eq!(std::fs::read_to_string(desk.path("sklep/config.php")).unwrap(), "nic");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tunnel_reaches_a_service_of_the_server() {
    let desk = Desk::new().await;
    let service = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = service.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = service.accept().await {
            let mut text = [0; 4];
            socket.read_exact(&mut text).await.unwrap();
            text.reverse();
            socket.write_all(&text).await.unwrap();
        }
    });
    let tunnel = desk.lab.hub.tunnel(desk.profile.id, 0, "127.0.0.1", port).await.unwrap();
    assert!(tunnel.address.ip().is_loopback());
    for _ in 0..2 {
        let mut client = tokio::net::TcpStream::connect(tunnel.address).await.unwrap();
        client.write_all(b"abcd").await.unwrap();
        let mut answer = [0; 4];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(&answer, b"dcba");
    }
    let address = tunnel.address;
    let taken = desk.lab.hub.tunnel(desk.profile.id, address.port(), "127.0.0.1", port).await;
    assert!(matches!(taken, Err(Error::Conflict(_))));
    drop(tunnel);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(tokio::net::TcpStream::connect(address).await.is_err());

    let mut reader = desk.profile.clone();
    reader.read_only = true;
    desk.lab.hub.store.save_profile(&reader).unwrap();
    assert!(desk.lab.hub.tunnel(reader.id, 0, "127.0.0.1", port).await.is_err());
    assert_eq!(desk.profile.protocol, Protocol::Sftp);
}
