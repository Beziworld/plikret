//! Proxies, modes of FTP data connections and types of FTP transfers.

mod common;

use std::sync::Arc;

use common::relay::{Kind, Relay};
use common::*;
use libunftp::options::ActivePassiveMode;
use plikret_core::Error;
use plikret_core::connection::{self, FtpMode, FtpProxy, FtpProxyKind, Proxy, ProxyKind, Reach};
use plikret_core::model::{Protocol, TransferState, Verification};
use plikret_net::Backend;
use plikret_net::hub::Access;
use plikret_net::proxy::Network;

fn through(relay: &Relay, kind: ProxyKind, password: &str) -> Network {
    Network {
        proxy: Proxy { kind, host: "127.0.0.1".into(), port: relay.port, user: "brama".into() },
        password: Some(password.to_owned().into()),
        ..Network::default()
    }
}

const KINDS: [(Kind, ProxyKind); 3] =
    [(Kind::Http, ProxyKind::Http), (Kind::Socks4, ProxyKind::Socks4), (Kind::Socks5, ProxyKind::Socks5)];

#[tokio::test(flavor = "multi_thread")]
async fn every_protocol_goes_through_every_proxy() {
    let (ssh, ftp, web) = (SshServer::start(), FtpServer::start().await, HttpServer::webdav().await);
    let data = content(700_001);
    let cases = [
        (ssh.profile(), None, format!("{}/plik", ssh.root())),
        (ftp.profile(), Some("tajne"), "/plik".into()),
        (web.profile(Protocol::WebDav), Some("tajne"), "/plik".into()),
    ];
    for (server, client) in KINDS {
        let relay = Relay::start(server).await;
        for (profile, secret, path) in &cases {
            let lab = Lab::new();
            lab.hub.vault.lock().unwrap().put(Proxy::SECRET, "klucz").unwrap();
            let mut proxy = through(&relay, client, "").proxy;
            if client == ProxyKind::Socks4 && profile.protocol == Protocol::WebDav {
                lab.hub.store.set_setting(connection::PROXY, &proxy).unwrap();
                lab.hub.store.save_profile(profile).unwrap();
                lab.hub.vault.lock().unwrap().put(&profile.secret_id(), "tajne").unwrap();
                let refused = lab.hub.open(Some(profile.id), Access::Read).await.err();
                assert!(matches!(refused, Some(Error::Unsupported(_))), "{refused:?}");
                proxy.user.clear();
            }
            lab.hub.store.set_setting(connection::PROXY, &proxy).unwrap();
            let before = relay.uses();
            lab.add(profile, *secret).await;
            let done = lab.run(lab.file("x", &data), remote(profile, path), |t| t.overwrite = REPLACE).await;
            assert_eq!(done.state, TransferState::Done, "{:?}", done.error);
            let backend = lab.hub.open(Some(profile.id), Access::Read).await.unwrap();
            assert_eq!(get(&backend, path, 0).await.unwrap(), data);
            // FTP opens separate connections for data.
            let least = if secret.is_some() && profile.protocol == Protocol::Ftps { 3 } else { 1 };
            assert!(relay.uses() >= before + least, "{:?}", relay.targets.lock().unwrap());
        }
    }
}

const REPLACE: plikret_core::model::Overwrite = plikret_core::model::Overwrite::Replace;

#[tokio::test(flavor = "multi_thread")]
async fn proxy_problems_are_told_apart() {
    let ftp = FtpServer::plain(ActivePassiveMode::PassiveOnly).await;
    let port = ftp.address.port();
    for (server, client) in KINDS {
        let relay = Relay::start(server).await;
        let good = through(&relay, client, "klucz");
        good.dial("127.0.0.1", port).await.unwrap();
        // The name is resolved by the proxy.
        good.dial("localhost", port).await.unwrap();
        assert!(relay.targets.lock().unwrap().contains(&format!("localhost:{port}")));

        let mut bad = through(&relay, client, "inne");
        if client == ProxyKind::Socks4 {
            bad.proxy.user = "obcy".into();
        }
        let refused = bad.dial("127.0.0.1", port).await.unwrap_err();
        assert!(matches!(refused, Error::Denied(_)) || client == ProxyKind::Socks4, "{refused:?}");

        let closed = good.dial("127.0.0.1", free_port()).await.unwrap_err();
        assert!(matches!(closed, Error::Connection(_)), "{closed:?}");
    }
    // A server that is not a proxy does not make the program wait forever.
    let mut wrong = through(&Relay::start(Kind::Http).await, ProxyKind::Socks5, "klucz");
    wrong.proxy.port = port;
    assert!(wrong.dial("127.0.0.1", port).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn profile_may_avoid_the_proxy() {
    let (ftp, lab) = (FtpServer::plain(ActivePassiveMode::PassiveOnly).await, Lab::new());
    let dead = Proxy { kind: ProxyKind::Socks5, host: "127.0.0.1".into(), port: free_port(), user: String::new() };
    lab.hub.store.set_setting(connection::PROXY, &dead).unwrap();
    let mut profile = ftp.plain_profile();
    profile.bypass_proxy = true;
    lab.add(&profile, Some("tajne")).await;
    profile.bypass_proxy = false;
    lab.hub.store.save_profile(&profile).unwrap();
    lab.hub.disconnect();
    assert!(matches!(lab.hub.open(Some(profile.id), Access::Read).await, Err(Error::Connection(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_proxy_logs_in_to_the_server() {
    let (ftp, tls) = (FtpServer::plain(ActivePassiveMode::PassiveOnly).await, FtpServer::start().await);
    let relay = Relay::start(Kind::Ftp).await;
    let lab = Lab::new();
    let proxy = FtpProxy {
        kind: FtpProxyKind::User,
        host: "127.0.0.1".into(),
        port: relay.port,
        user: "brama".into(),
        ..FtpProxy::default()
    };
    lab.hub.store.set_setting(connection::FTP_PROXY, &proxy).unwrap();
    lab.hub.vault.lock().unwrap().put(FtpProxy::SECRET, "klucz").unwrap();
    let profile = ftp.plain_profile();
    lab.add(&profile, Some("tajne")).await;
    let done = lab.run(lab.file("x", b"przez brame"), remote(&profile, "/plik"), |_| {}).await;
    assert_eq!(done.state, TransferState::Done, "{:?}", done.error);
    assert_eq!(std::fs::read(ftp.dir.path().join("root/plik")).unwrap(), b"przez brame");
    assert!(relay.targets.lock().unwrap().iter().all(|t| *t == ftp.address.to_string()));

    // The proxy would see the password of an encrypted server.
    let uses = relay.uses();
    let encrypted = tls.profile();
    lab.hub.store.save_profile(&encrypted).unwrap();
    lab.hub.vault.lock().unwrap().put(&encrypted.secret_id(), "tajne").unwrap();
    assert!(lab.hub.open(Some(encrypted.id), Access::Read).await.is_err());
    assert_eq!(relay.uses(), uses);

    lab.hub.vault.lock().unwrap().put(FtpProxy::SECRET, "inne").unwrap();
    lab.hub.disconnect();
    assert!(lab.hub.open(Some(profile.id), Access::Read).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn active_mode_transfers_both_ways() {
    let (active, passive) =
        (FtpServer::plain(ActivePassiveMode::ActiveOnly).await, FtpServer::plain(ActivePassiveMode::PassiveOnly).await);
    let data = content(900_001);
    // The profile decides first, then the setting of the program.
    let cases = [
        (&active, FtpMode::Active, false, true),
        (&active, FtpMode::Default, true, true),
        (&active, FtpMode::Default, false, false),
        (&passive, FtpMode::Passive, true, true),
    ];
    for (server, mode, setting, works) in cases {
        let mut context = context(Arc::new(Trust::default()));
        context.network.ftp_active = setting;
        let mut profile = server.plain_profile();
        profile.ftp_mode = mode;
        let backend = plikret_net::ftp::Ftp::connect(&profile, &password("tajne"), &context).await.unwrap();
        let listed = backend.list("/").await;
        assert_eq!(listed.is_ok(), works, "{mode:?} {setting} {listed:?}");
        if works {
            put(&backend, "/plik", &data, 0).await.unwrap();
            assert_eq!(get(&backend, "/plik", 0).await.unwrap(), data);
            assert_eq!(get(&backend, "/plik", 500_000).await.unwrap(), data[500_000..]);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn active_mode_uses_the_chosen_address_and_ports() {
    let server = FtpServer::plain(ActivePassiveMode::ActiveOnly).await;
    let mut profile = server.plain_profile();
    profile.ftp_mode = FtpMode::Active;
    let data = content(700_001);
    // Two neighbouring ports, of which the first one is taken. They come from
    // outside the range that systems give to other programs on demand.
    let start = 20_000 + (std::process::id() % 5_000) as u16;
    let (taken, first) = (start..32_000)
        .step_by(2)
        .find_map(|port| {
            let one = std::net::TcpListener::bind(("127.0.0.1", port)).ok()?;
            std::net::TcpListener::bind(("127.0.0.1", port + 1)).ok()?;
            Some((one, port))
        })
        .unwrap();
    let connect = async |ports: String| {
        let mut context = context(Arc::new(Trust::default()));
        context.network.reach = Reach::parse("127.0.0.1", &ports).unwrap();
        plikret_net::ftp::Ftp::connect(&profile, &password("tajne"), &context).await.unwrap()
    };
    let backend = connect(format!("{first}-{}", first + 1)).await;
    put(&backend, "/zażółć", &data, 0).await.unwrap();
    assert_eq!(get(&backend, "/zażółć", 0).await.unwrap(), data);
    assert_eq!(get(&backend, "/zażółć", 500_000).await.unwrap(), data[500_000..]);
    assert_eq!(backend.list("/").await.unwrap().iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["zażółć"]);

    let blocked = connect(first.to_string()).await;
    let error = blocked.list("/").await.unwrap_err();
    assert!(error.to_string().contains(&first.to_string()), "{error}");
    drop(taken);
    assert!(connect(first.to_string()).await.list("/").await.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn text_transfer_changes_the_type_only_for_its_file() {
    let (ftp, relay, lab) =
        (FtpServer::plain(ActivePassiveMode::PassiveOnly).await, Relay::start(Kind::Socks4).await, Lab::new());
    lab.hub.store.set_setting(connection::PROXY, &through(&relay, ProxyKind::Socks4, "").proxy).unwrap();
    let mut profile = ftp.plain_profile();
    profile.max_connections = Some(1);
    lab.add(&profile, Some("tajne")).await;
    let text = b"pierwszy\r\ndrugi\r\n";

    let done = lab.run(lab.file("a", text), remote(&profile, "/a.txt"), |t| t.text = true).await;
    assert_eq!((done.state, done.verification), (TransferState::Done, Verification::None), "{:?}", done.error);
    let done = lab.run(lab.file("b", text), remote(&profile, "/b.bin"), |_| {}).await;
    assert_eq!(done.state, TransferState::Done, "{:?}", done.error);
    let sent = relay.sent();
    let types: Vec<_> = sent.match_indices("TYPE ").map(|(i, _)| &sent[i + 5..i + 6]).collect();
    let (first, last) = (types.iter().position(|t| *t == "A"), types.iter().rposition(|t| *t == "I"));
    assert!(first.is_some() && last > first, "{types:?}");
    #[cfg(windows)]
    assert_eq!(std::fs::read(ftp.dir.path().join("root/a.txt")).unwrap(), text);

    let back = lab.file("c", b"");
    let done = lab.run(remote(&profile, "/a.txt"), back, |t| (t.text, t.overwrite) = (true, REPLACE)).await;
    assert_eq!(done.state, TransferState::Done, "{:?}", done.error);
    #[cfg(windows)]
    assert_eq!(std::fs::read(lab.dir.path().join("c")).unwrap(), text);
}
