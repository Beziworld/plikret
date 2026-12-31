//! Behaviour of transfers when something goes wrong.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use plikret_core::model::{Location, Overwrite, Protocol, Transfer, TransferState, Verification};
use plikret_core::store::Store;
use plikret_core::{Error, path as paths};
use plikret_net::backend::Nobody;
use plikret_net::hub::{Access, Hub};
use plikret_net::queue::Queue;
use plikret_net::{Backend, local, scan};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn parts(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().contains("plikret"))
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_replaces_only_what_was_seen() {
    let (server, lab) = (SshServer::start(), Lab::new());
    let profile = server.profile();
    lab.add(&profile, None).await;
    let disk = server.dir.path().join("root");
    let target = remote(&profile, &format!("{}/a/b/plik.txt", server.root()));

    let t = lab.run(lab.file("x", b"pierwsza"), target.clone(), |t| t.verify_content = true).await;
    assert_eq!((t.state, t.verification), (TransferState::Done, Verification::Checksum), "{:?}", t.error);
    assert_eq!(std::fs::read(disk.join("a/b/plik.txt")).unwrap(), "pierwsza".as_bytes());

    let t = lab.run(lab.file("x", b"druga"), target.clone(), |_| {}).await;
    assert_eq!(t.state, TransferState::Conflict, "an existing file needs a decision");
    let t = lab.run(lab.file("x", b"druga"), target.clone(), |t| t.overwrite = Overwrite::Skip).await;
    assert_eq!(t.state, TransferState::Skipped);
    assert_eq!(std::fs::read(disk.join("a/b/plik.txt")).unwrap(), "pierwsza".as_bytes());

    // The plan was based on a state that somebody changed in the meantime.
    let seen = lab
        .hub
        .open(Some(profile.id), Access::Read)
        .await
        .unwrap()
        .stat(&target.path)
        .await
        .unwrap()
        .unwrap()
        .signature();
    std::fs::write(disk.join("a/b/plik.txt"), b"cudza zmiana").unwrap();
    let t = lab.run(lab.file("x", b"druga"), target.clone(), |t| t.target_state = Some(Some(seen))).await;
    assert_eq!(t.state, TransferState::Conflict);
    assert_eq!(std::fs::read(disk.join("a/b/plik.txt")).unwrap(), b"cudza zmiana");

    let t = lab.run(lab.file("x", b"druga"), target, |t| t.overwrite = Overwrite::Replace).await;
    assert_eq!((t.state, t.verification), (TransferState::Done, Verification::Size));
    assert_eq!(std::fs::read(disk.join("a/b/plik.txt")).unwrap(), b"druga");
    assert_eq!(parts(&disk.join("a/b")), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_survives_a_restart_of_the_server() {
    let (mut server, lab) = (SshServer::start(), Lab::new());
    let mut profile = server.profile();
    // Slow enough to be interrupted even when ending the processes takes seconds.
    profile.limit_kib = 2_000;
    lab.add(&profile, None).await;
    let data = content(30_000_000);
    let target = remote(&profile, &format!("{}/duży", server.root()));
    let t = Transfer::new(Uuid::new_v4(), lab.file("duży", &data), target, 0);
    let t = Transfer { verify_content: true, ..t };
    let job = t.job;
    lab.queue.add(vec![t]).unwrap();
    while lab.queue.snapshot()[0].offset < 2_000_000 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The limit is read again with the next connection.
    profile.limit_kib = 0;
    lab.hub.store.save_profile(&profile).unwrap();
    server.restart_connections();
    let t = lab.queue.wait(job).await.pop().unwrap();
    assert_eq!((t.state, t.verification), (TransferState::Done, Verification::Checksum), "{:?}", t.error);
    assert!(t.attempts > 1, "the connection was not interrupted");
    assert!(std::fs::read(server.dir.path().join("root/duży")).unwrap() == data);
    assert_eq!(parts(&server.dir.path().join("root")), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_transfer_continues_after_the_program_restarts() {
    let (server, lab) = (SshServer::start(), Lab::new());
    let mut profile = server.profile();
    profile.limit_kib = 20_000;
    lab.add(&profile, None).await;
    let data = content(20_000_000);
    let target = remote(&profile, &format!("{}/duży", server.root()));
    let t = Transfer::new(Uuid::new_v4(), lab.file("duży", &data), target, 0);
    let (id, job) = (t.id, t.job);
    lab.queue.add(vec![t]).unwrap();
    while lab.queue.snapshot()[0].offset < 8_000_000 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    lab.queue.pause(&[id]).unwrap();
    let t = lab.queue.wait(job).await.pop().unwrap();
    assert_eq!(t.state, TransferState::Paused);
    assert_eq!(parts(&server.dir.path().join("root")), 1);

    let store = Arc::new(Store::open(&lab.dir.path().join("db")).unwrap());
    let hub = Arc::new(Hub::new(store, lab.hub.vault.clone(), Arc::new(Nobody)));
    let queue = Queue::start(hub, "test", || {}).unwrap();
    queue.resume(&[id]).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(queue.snapshot()[0].offset > 6_000_000, "the file was sent again from the beginning");
    let t = queue.wait(job).await.pop().unwrap();
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert!(std::fs::read(server.dir.path().join("root/duży")).unwrap() == data);
}

#[tokio::test(flavor = "multi_thread")]
async fn damaged_part_file_is_not_continued() {
    let (server, lab) = (SshServer::start(), Lab::new());
    let profile = server.profile();
    lab.add(&profile, None).await;
    let data = content(5_000_000);
    let id = Uuid::new_v4();
    let root = server.dir.path().join("root");
    std::fs::write(root.join(format!(".{}.plikret-part", id.simple())), content(3_000_001).slice(1..)).unwrap();
    let t = lab.run(lab.file("x", &data), remote(&profile, &format!("{}/x", server.root())), |t| {
        t.id = id;
        t.attempts = 1;
    });
    let t = t.await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    assert!(std::fs::read(root.join("x")).unwrap() == data);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_travel_between_servers_of_different_kinds() {
    let (ssh, ftp, dav, s3) =
        (SshServer::start(), FtpServer::start().await, HttpServer::webdav().await, HttpServer::s3().await);
    let lab = Lab::new();
    let profiles = [ssh.profile(), ftp.profile(), dav.profile(Protocol::WebDav), s3.profile(Protocol::S3)];
    for (i, p) in profiles.iter().enumerate() {
        lab.add(p, (i > 0).then_some("tajne")).await;
    }
    let data = content(12_000_001);
    let root = |i: usize| if i == 0 { ssh.root() } else { String::new() };
    let t = lab.run(lab.file("start", &data), remote(&profiles[0], &format!("{}/plik", root(0))), |_| {}).await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    let mut jobs = Vec::new();
    for from in 1..4 {
        let source = remote(&profiles[0], &format!("{}/plik", root(0)));
        let t = lab
            .run(source, remote(&profiles[from], &format!("{}/plik", root(from))), |t| t.verify_content = true)
            .await;
        assert_eq!((t.state, t.verification), (TransferState::Done, Verification::Checksum), "{:?}", t.error);
        for to in 0..4 {
            let source = remote(&profiles[from], &format!("{}/plik", root(from)));
            let target = remote(&profiles[to], &format!("{}/kopie/z{from}", root(to)));
            jobs.push(Transfer { verify_content: true, ..Transfer::new(Uuid::nil(), source, target, 0) });
        }
    }
    lab.queue.add(jobs).unwrap();
    for t in lab.queue.wait(Uuid::nil()).await {
        assert_eq!(
            (t.state, t.verification),
            (TransferState::Done, Verification::Checksum),
            "{:?} {:?}",
            t.target,
            t.error
        );
    }
    for dir in
        [ssh.dir.path().join("root"), ftp.dir.path().join("root"), dav.dir.path().into(), s3.dir.path().join("sklep")]
    {
        for from in 1..4 {
            assert!(std::fs::read(dir.join(format!("kopie/z{from}"))).unwrap() == data, "{}", dir.display());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_removes_the_part_file_and_read_only_profiles_stay_untouched() {
    let (server, lab) = (SshServer::start(), Lab::new());
    let mut profile = server.profile();
    profile.limit_kib = 5_000;
    lab.add(&profile, None).await;
    let source = lab.file("x", &content(20_000_000));
    let t = Transfer::new(Uuid::new_v4(), source.clone(), remote(&profile, &format!("{}/x", server.root())), 0);
    let (id, job) = (t.id, t.job);
    lab.queue.add(vec![t]).unwrap();
    while lab.queue.snapshot()[0].offset < 1_000_000 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    lab.queue.cancel(&[id]).unwrap();
    assert_eq!(lab.queue.wait(job).await[0].state, TransferState::Cancelled);
    assert_eq!(std::fs::read_dir(server.dir.path().join("root")).unwrap().count(), 0);

    profile.read_only = true;
    lab.hub.store.save_profile(&profile).unwrap();
    let t = lab.run(source, remote(&profile, &format!("{}/y", server.root())), |_| {}).await;
    assert_eq!(t.state, TransferState::Failed);
    let reading = lab.hub.open(Some(profile.id), Access::Read).await.unwrap();
    assert!(matches!(reading.mkdir(&format!("{}/z", server.root())).await, Err(Error::Protected(_))));
    assert_eq!(std::fs::read_dir(server.dir.path().join("root")).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn many_small_files_and_their_inventory() {
    let (server, lab) = (SshServer::start(), Lab::new());
    let profile = server.profile();
    lab.add(&profile, None).await;
    let job = Uuid::new_v4();
    let source = lab.file("mały", b"tekst");
    let jobs = (0..400).map(|i| {
        let path = format!("{}/d{}/e{}/p{i}", server.root(), i % 10, i % 3);
        Transfer::new(job, source.clone(), remote(&profile, &path), 0)
    });
    lab.queue.add(jobs.collect()).unwrap();
    let done = lab.queue.wait(job).await;
    let bad: Vec<_> = done.iter().filter(|t| t.state != TransferState::Done).map(|t| &t.error).collect();
    assert!(bad.is_empty(), "{bad:?}");
    let lease = lab.hub.open(Some(profile.id), Access::Read).await.unwrap();
    let all = scan::inventory(&lease, &server.root(), None, &CancellationToken::new(), &|_| {}).await.unwrap();
    assert!(all.is_complete());
    assert_eq!(all.entries.len(), 400 + 10 + 30);
    assert_eq!(lab.hub.store.events("", 1000).unwrap().len(), 400);
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_upload_to_s3_continues_after_confirmed_parts() {
    let (server, lab) = (HttpServer::s3().await, Lab::new());
    let mut profile = server.profile(Protocol::S3);
    profile.limit_kib = 24_000;
    lab.add(&profile, Some("tajne")).await;
    let data = content(60_000_000);
    let source = lab.file("film", &data);
    let t = Transfer::new(Uuid::new_v4(), source.clone(), remote(&profile, "/film"), 0);
    let (job, id) = (t.job, t.id);
    lab.queue.add(vec![t]).unwrap();
    let now = || lab.queue.snapshot().into_iter().find(|t| t.id == id).unwrap();
    // Sent bytes are not yet confirmed ones, so the storage is asked about its parts.
    let s3 = lab.hub.open(Some(profile.id), Access::Read).await.unwrap();
    loop {
        // A crash must not lose the identifier of the upload.
        let upload = lab.hub.store.transfers("test").unwrap()[0].upload.clone();
        if let Some(upload) = upload
            && !s3.parts("/film", &upload, 60_000_000).await.unwrap().is_empty()
        {
            break;
        }
        assert_ne!(now().state, TransferState::Done, "the upload ended before it was paused");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(s3);
    lab.queue.pause(&[id]).unwrap();
    let t = lab.queue.wait(job).await.pop().unwrap();
    assert_eq!(t.state, TransferState::Paused);
    let upload = t.upload.unwrap();
    let s3 = lab.hub.open(Some(profile.id), Access::Read).await.unwrap();
    let kept: u64 = s3.parts("/film", &upload, 60_000_000).await.unwrap().iter().map(|p| p.length).sum();
    assert!(kept >= 8 * 1024 * 1024, "{kept}");
    drop(s3);

    lab.queue.resume(&[id]).unwrap();
    while now().state == TransferState::Queued || (now().state == TransferState::Running && now().offset == 0) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(now().offset >= kept, "the file is not sent from the beginning");
    let t = lab.queue.wait(job).await.pop().unwrap();
    assert_eq!((t.state, t.verification), (TransferState::Done, Verification::Checksum), "{:?}", t.error);
    let s3 = lab.hub.open(Some(profile.id), Access::Read).await.unwrap();
    assert!(get(&s3, "/film", 0).await.unwrap() == data);
    // Storages answer differently about an upload that already ended.
    let left = s3.parts("/film", &upload, 60_000_000).await;
    assert!(matches!(&left, Err(Error::NotFound(_))) || left.is_ok_and(|p| p.is_empty()));
}

#[tokio::test(flavor = "multi_thread")]
async fn parts_of_a_changed_file_are_not_mixed() {
    let (server, lab) = (HttpServer::s3().await, Lab::new());
    let profile = server.profile(Protocol::S3);
    lab.add(&profile, Some("tajne")).await;
    let (old, new) = (content(20_000_000), vec![7; 20_000_000]);
    let s3 = lab.hub.open(Some(profile.id), Access::Write).await.unwrap();
    let upload = s3.begin_parts("/plik", 20_000_000).await.unwrap().unwrap();
    let mut sink = s3.write_parts("/plik", &upload, Vec::new(), 20_000_000).await.unwrap();
    sink.write(old).await.unwrap();
    while s3.parts("/plik", &upload, 20_000_000).await.unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop((sink, s3));

    let source = lab.file("plik", &new);
    let state = lab.hub.open(None, Access::Read).await.unwrap().stat(&source.path).await.unwrap().unwrap().signature();
    let t = lab
        .run(source, remote(&profile, "/plik"), |t| {
            (t.source_state, t.upload, t.attempts) = (Some(state), Some(upload), 1);
        })
        .await;
    assert_eq!(t.state, TransferState::Done, "{:?}", t.error);
    let s3 = lab.hub.open(Some(profile.id), Access::Read).await.unwrap();
    assert!(get(&s3, "/plik", 0).await.unwrap() == new);
}

#[tokio::test(flavor = "multi_thread")]
async fn waiting_transfers_change_their_order() {
    let (server, lab) = (SshServer::start(), Lab::new());
    let mut profile = server.profile();
    profile.limit_kib = 200;
    lab.add(&profile, None).await;
    lab.queue.set_parallel(1);
    let job = Uuid::new_v4();
    let new = |name: &str, size| {
        let source = lab.file(name, &content(size));
        Transfer::new(job, source, remote(&profile, &format!("{}/{name}", server.root())), size as u64)
    };
    let list = vec![new("zajęty", 5_000_000), new("a", 1), new("b", 1), new("c", 1), new("d", 1)];
    let id: Vec<_> = list.iter().map(|t| t.id).collect();
    lab.queue.add(list).unwrap();
    while lab.queue.totals().running == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let order = |mut list: Vec<Transfer>| {
        list.retain(|t| t.state == TransferState::Queued);
        list.sort_by_key(|t| std::cmp::Reverse(t.priority));
        list.iter().map(|t| paths::file_name(&t.target.path).to_owned()).collect::<String>()
    };
    let now = || order(lab.queue.snapshot());
    assert_eq!(now(), "abcd");
    lab.queue.move_before(&[id[4]], Some(id[2])).unwrap();
    assert_eq!(now(), "adbc");
    lab.queue.move_before(&[id[1], id[2]], None).unwrap();
    assert_eq!(now(), "dcab");
    lab.queue.move_before(&[id[2]], Some(id[4])).unwrap();
    assert_eq!(now(), "bdca");
    // The order survives closing the program.
    assert_eq!(order(lab.hub.store.transfers("test").unwrap()), "bdca");
    lab.queue.cancel(&id).unwrap();
    lab.queue.wait(job).await;
}

/// Prints the speed of this computer; it says nothing about a real network.
///
/// `cargo test --release -p plikret-net --test transfers speed -- --ignored --nocapture`
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, not a check"]
async fn speed() {
    const LARGE: usize = 256 << 20;
    const SMALL: usize = 1_000;
    let (server, lab) = (SshServer::start(), Lab::new());
    let profile = server.profile();
    lab.add(&profile, None).await;
    let there = |name: &str| remote(&profile, &format!("{}/{name}", server.root()));
    let here = |name: &str| Location { profile: None, path: local::from_native(&lab.dir.path().join(name)) };
    let report = |what: &str, start: std::time::Instant| {
        let seconds = start.elapsed().as_secs_f64();
        println!("{what}: {seconds:.2} s");
        seconds
    };
    let large = lab.file("large", &content(LARGE));
    let mebibytes = (LARGE >> 20) as f64;

    let start = std::time::Instant::now();
    assert_eq!(lab.run(large, there("large"), |_| {}).await.state, TransferState::Done);
    println!("{:.0} MiB/s", mebibytes / report("upload of 256 MiB", start));
    let start = std::time::Instant::now();
    assert_eq!(lab.run(there("large"), here("back"), |_| {}).await.state, TransferState::Done);
    println!("{:.0} MiB/s", mebibytes / report("download of 256 MiB", start));

    let (job, small) = (Uuid::new_v4(), lab.file("small", &content(2_000)));
    let start = std::time::Instant::now();
    let list = (0..SMALL).map(|i| Transfer::new(job, small.clone(), there(&format!("many/{i}")), 0));
    lab.queue.add(list.collect()).unwrap();
    assert!(lab.queue.wait(job).await.iter().all(|t| t.state == TransferState::Done));
    println!("{:.0} files/s", SMALL as f64 / report("upload of 1000 small files", start));
}
