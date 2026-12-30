//! Behaviour of transfers when something goes wrong.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use plikret_core::Error;
use plikret_core::model::{Overwrite, Protocol, Transfer, TransferState, Verification};
use plikret_core::store::Store;
use plikret_net::backend::Nobody;
use plikret_net::hub::{Access, Hub};
use plikret_net::queue::Queue;
use plikret_net::{Backend, scan};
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
