//! The same behaviour is required from every protocol.

mod common;

use std::sync::Arc;

use common::*;
use plikret_core::Error;
use plikret_core::model::{Auth, EntryKind, Protocol};
use plikret_net::Backend;
use plikret_net::backend::Credentials;
use plikret_net::ftp::Ftp;
use plikret_net::local::{self, Local};
use plikret_net::s3::S3;
use plikret_net::sftp::Sftp;
use plikret_net::webdav::WebDav;

/// `empty_dirs` is false for a test server that cannot report them.
async fn contract(b: &dyn Backend, root: &str, empty_dirs: bool) {
    let caps = b.capabilities();
    let dir = format!("{root}/katalog żółty 'x'");
    b.mkdir(&dir).await.unwrap();
    if empty_dirs {
        assert_eq!(b.stat(&dir).await.unwrap().unwrap().kind, EntryKind::Dir);
        assert!(b.list(&dir).await.unwrap().is_empty());
    }

    let data = content(3_000_017);
    let file = format!("{dir}/plik ąę #1 100%.bin");
    assert!(b.stat(&file).await.unwrap().is_none());
    put(b, &file, &data, 0).await.unwrap();
    let entry = b.stat(&file).await.unwrap().unwrap();
    assert_eq!((entry.kind, entry.size), (EntryKind::File, data.len() as u64));
    let list = b.list(&dir).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].name.as_str(), list[0].size), ("plik ąę #1 100%.bin", data.len() as u64));
    assert!(get(b, &file, 0).await.unwrap() == data);
    assert!(get(b, &file, 1_234_567).await.unwrap() == data[1_234_567..]);

    if caps.resume_upload {
        let part = format!("{dir}/część");
        put(b, &part, &data.slice(..1_000_000), 0).await.unwrap();
        put(b, &part, &data, 1_000_000).await.unwrap();
        assert!(get(b, &part, 0).await.unwrap() == data);
        b.remove_file(&part).await.unwrap();
    }

    let other = format!("{dir}/inny");
    let empty = bytes::Bytes::new();
    put(b, &other, &empty, 0).await.unwrap();
    assert_eq!(b.stat(&other).await.unwrap().unwrap().size, 0);
    assert!(get(b, &other, 0).await.unwrap().is_empty());
    assert!(matches!(b.rename(&file, &other, false).await, Err(Error::Conflict(_))));
    assert_eq!(b.stat(&file).await.unwrap().unwrap().size, data.len() as u64);
    b.rename(&file, &other, true).await.unwrap();
    assert!(b.stat(&file).await.unwrap().is_none());
    assert_eq!(b.stat(&other).await.unwrap().unwrap().size, data.len() as u64);

    if caps.set_modified {
        let time = chrono::DateTime::from_timestamp(1_600_000_000, 0).unwrap();
        b.set_modified(&other, time).await.unwrap();
        assert_eq!(b.stat(&other).await.unwrap().unwrap().modified, Some(time));
    }
    if let Some(sum) = b.sha256(&other).await.unwrap() {
        assert_eq!(sum, hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&data)));
    }

    assert!(b.remove_dir(&dir).await.is_err(), "a directory with content must not be removed");
    b.remove_file(&other).await.unwrap();
    if empty_dirs {
        b.remove_dir(&dir).await.unwrap();
    }
    assert!(b.stat(&dir).await.unwrap().is_none());
    assert!(matches!(b.list(&dir).await, Err(Error::NotFound(_))));
    assert!(b.is_alive());
}

#[tokio::test]
async fn local_disk() {
    let dir = temp();
    contract(&Local, &local::from_native(dir.path()), true).await;
}

#[tokio::test]
async fn sftp() {
    let server = SshServer::start();
    let trust = Arc::new(Trust::default());
    let context = context(trust.clone());
    let profile = server.profile();
    let none = Credentials::default();
    trust.accept(Sftp::connect(&profile, &none, None, &context).await.err().unwrap());
    let sftp = Sftp::connect(&profile, &none, None, &context).await.unwrap();
    contract(&sftp, &server.root(), true).await;
    let file = format!("{}/suma", server.root());
    put(&sftp, &file, &content(10), 0).await.unwrap();
    assert_eq!(
        sftp.sha256(&file).await.unwrap(),
        Local.sha256(&local::from_native(&server.dir.path().join("root/suma"))).await.unwrap()
    );
}

#[tokio::test]
async fn sftp_refuses_a_changed_host_key_before_login() {
    let mut server = SshServer::start();
    let trust = Arc::new(Trust::default());
    let context = context(trust.clone());
    let profile = server.profile();
    let none = Credentials::default();
    trust.accept(Sftp::connect(&profile, &none, None, &context).await.err().unwrap());
    drop(Sftp::connect(&profile, &none, None, &context).await.unwrap());
    server.restart_with_new_key();
    let error = Sftp::connect(&profile, &none, None, &context).await.err().unwrap();
    let Error::HostChanged { known, presented, .. } = error else { panic!("{error}") };
    assert_ne!(known, presented);
    let log = std::fs::read_to_string(server.dir.path().join("log")).unwrap();
    assert!(!log.contains("Accepted"), "{log}");
}

#[tokio::test]
async fn sftp_through_a_jump_host_with_an_encrypted_key() {
    let (jump, target) = (SshServer::start(), SshServer::start());
    let key = target.dir.path().join("sekret");
    keygen(&key, "hasło klucza", "ecdsa");
    std::fs::copy(target.dir.path().join("sekret.pub"), target.dir.path().join("authorized")).unwrap();
    let trust = Arc::new(Trust::default());
    let context = context(trust.clone());
    let mut profile = target.profile();
    profile.auth = Auth::Key { path: key.to_string_lossy().into_owned() };
    let (through, none, secret) = (jump.profile(), Credentials::default(), password("hasło klucza"));
    for _ in 0..2 {
        trust.accept(Sftp::connect(&profile, &secret, Some((&through, &none)), &context).await.err().unwrap());
    }
    let error = Sftp::connect(&profile, &none, Some((&through, &none)), &context).await.err().unwrap();
    assert!(matches!(error, Error::Auth(_)), "{error}");
    let sftp = Sftp::connect(&profile, &secret, Some((&through, &none)), &context).await.unwrap();
    assert!(sftp.list(&target.root()).await.unwrap().is_empty());
}

#[tokio::test]
async fn ftps_with_mandatory_session_reuse() {
    let server = FtpServer::start().await;
    let trust = Arc::new(Trust::default());
    let context = context(trust.clone());
    let profile = server.profile();
    trust.accept(Ftp::connect(&profile, &password("tajne"), &context).await.err().unwrap());
    let error = Ftp::connect(&profile, &password("złe"), &context).await.err().unwrap();
    assert!(matches!(error, Error::Auth(_)), "{error}");
    let ftp = Ftp::connect(&profile, &password("tajne"), &context).await.unwrap();
    contract(&ftp, "", true).await;
    // Many uploads in a row would use up the tickets of the login.
    for i in 0..20 {
        put(&ftp, &format!("/plik{i}"), &content(1000 * i), 0).await.unwrap();
        assert!(ftp.is_alive(), "ran out of session tickets after {i} uploads");
    }
    assert_eq!(ftp.list("/").await.unwrap().len(), 20);
}

#[tokio::test]
async fn webdav() {
    let server = HttpServer::webdav().await;
    let context = context(Arc::new(Trust::default()));
    let profile = server.profile(Protocol::WebDav);
    let error = WebDav::connect(&profile, &password("złe"), &context).await.err().unwrap();
    assert!(matches!(error, Error::Auth(_)), "{error}");
    let dav = WebDav::connect(&profile, &password("tajne"), &context).await.unwrap();
    contract(&dav, "", true).await;
    dav.mkdir("/pełny").await.unwrap();
    put(&dav, "/pełny/a", &content(10), 0).await.unwrap();
    assert!(dav.remove_file("/pełny").await.is_err(), "a file operation must not delete a directory");
    assert!(dav.copy("/pełny/a", "/b").await.unwrap());
    assert!(get(&dav, "/b", 0).await.unwrap() == content(10));
}

#[tokio::test]
async fn s3() {
    let server = HttpServer::s3().await;
    let context = context(Arc::new(Trust::default()));
    let profile = server.profile(Protocol::S3);
    let error = S3::connect(&profile, &password("złe"), &context).await.err().unwrap();
    assert!(matches!(error, Error::Auth(_)), "{error}");
    let s3 = S3::connect(&profile, &password("tajne"), &context).await.unwrap();
    contract(&s3, "", false).await;
    let large = content(20_000_003);
    put(&s3, "/duży plik", &large, 0).await.unwrap();
    assert!(get(&s3, "/duży plik", 0).await.unwrap() == large);
    // An abandoned upload must not become visible.
    let mut sink = s3.write("/porzucony", 0, 20_000_003).await.unwrap();
    sink.write(large.clone()).await.unwrap();
    drop(sink);
    assert!(s3.stat("/porzucony").await.unwrap().is_none());
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let link = s3.presign("/duży plik", std::time::Duration::from_secs(60)).await.unwrap();
    let answer = reqwest::get(&link).await.unwrap();
    assert_eq!(answer.status(), 200);
    assert!(answer.bytes().await.unwrap() == large);
}
