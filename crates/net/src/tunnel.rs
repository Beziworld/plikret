//! Ports of this computer that lead to addresses reachable from a server.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use plikret_core::i18n::Message;
use plikret_core::{Error, Result, msg};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;

use crate::backend::Backend;
use crate::hub::{Access, Hub, lock};

/// Open tunnel; dropping it ends all of its connections.
pub struct Tunnel {
    pub profile: Uuid,
    /// Address on this computer, never visible to the network.
    pub address: SocketAddr,
    pub host: String,
    pub port: u16,
    state: Arc<State>,
    _stop: DropGuard,
}

#[derive(Default)]
struct State {
    active: AtomicUsize,
    problem: Mutex<Option<Message>>,
}

impl Tunnel {
    pub fn active(&self) -> usize {
        self.state.active.load(Ordering::Relaxed)
    }

    /// Reason why the latest connection failed.
    pub fn problem(&self) -> Option<Message> {
        lock(&self.state.problem).clone()
    }
}

/// Reads `[local port:]host:port`; without the first part any free port is used.
pub fn parse(text: &str) -> Result<(u16, String, u16)> {
    let bad = || Error::invalid(msg!("tunnel.bad_address", text));
    let (rest, port) = text.trim().rsplit_once(':').ok_or_else(bad)?;
    let (local, host) = match rest.split_once(':') {
        Some((local, host)) if !rest.starts_with('[') => (local.parse().map_err(|_| bad())?, host),
        _ => (0, rest),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = port.parse().ok().filter(|p| *p != 0).ok_or_else(bad)?;
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad());
    }
    Ok((local, host.to_owned(), port))
}

impl Hub {
    /// Opens a tunnel. It gives access to services of the server, so read-only
    /// profiles refuse it like a terminal.
    pub async fn tunnel(self: &Arc<Self>, profile: Uuid, local: u16, host: &str, port: u16) -> Result<Tunnel> {
        // The first connection reports wrong passwords and unknown keys at once.
        let first = self.open(Some(profile), Access::Write).await?.share();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, local)).await.map_err(|e| match e.kind() {
            std::io::ErrorKind::AddrInUse => Error::Conflict(msg!("tunnel.port_taken", port = local)),
            _ => e.into(),
        })?;
        let address = listener.local_addr()?;
        let stop = CancellationToken::new();
        let state = Arc::new(State::default());
        let work = accept(self.clone(), profile, (host.to_owned(), port), listener, first, state.clone(), stop.clone());
        tokio::spawn(work);
        Ok(Tunnel { profile, address, host: host.into(), port, state, _stop: stop.drop_guard() })
    }
}

async fn accept(
    hub: Arc<Hub>,
    profile: Uuid,
    target: (String, u16),
    listener: TcpListener,
    mut backend: Arc<dyn Backend>,
    state: Arc<State>,
    stop: CancellationToken,
) {
    loop {
        let socket = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((socket, _)) => socket,
                Err(_) => {
                    // The system may be short of resources for a moment.
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    continue;
                }
            },
            () = stop.cancelled() => return,
        };
        let opened = tokio::select! {
            opened = open(&hub, profile, &mut backend, &target) => opened,
            () = stop.cancelled() => return,
        };
        match opened {
            Ok(channel) => {
                *lock(&state.problem) = None;
                tokio::spawn(carry(socket, channel, backend.clone(), state.clone(), stop.clone()));
            }
            Err(e) => *lock(&state.problem) = Some(e.message()),
        }
    }
}

type Channel = russh::Channel<russh::client::Msg>;

/// Connects through the server, once more on a new connection if the old one ended.
async fn open(hub: &Hub, profile: Uuid, backend: &mut Arc<dyn Backend>, target: &(String, u16)) -> Result<Channel> {
    if backend.is_alive() {
        match backend.forward(&target.0, target.1).await {
            Err(Error::Connection(_)) if !backend.is_alive() => {}
            other => return other,
        }
    }
    *backend = hub.open(Some(profile), Access::Write).await?.share();
    backend.forward(&target.0, target.1).await
}

async fn carry(
    mut socket: TcpStream,
    channel: Channel,
    // The connection stays open as long as the tunnel uses it.
    _backend: Arc<dyn Backend>,
    state: Arc<State>,
    stop: CancellationToken,
) {
    state.active.fetch_add(1, Ordering::Relaxed);
    let mut stream = channel.into_stream();
    tokio::select! {
        _ = tokio::io::copy_bidirectional(&mut socket, &mut stream) => {}
        () = stop.cancelled() => {}
    }
    state.active.fetch_sub(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_an_optional_local_port() {
        let ok = |text| parse(text).unwrap();
        assert_eq!(ok("3307:127.0.0.1:3306"), (3307, "127.0.0.1".into(), 3306));
        assert_eq!(ok("db.local:5432"), (0, "db.local".into(), 5432));
        assert_eq!(ok("[::1]:5432"), (0, "::1".into(), 5432));
        for text in ["", "3306", "a:b", ":3306", "x:db:1", "db:0", "a b:1", "70000:db:1"] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
