//! Connections made directly or through a proxy.

use std::net::Ipv4Addr;
use std::time::Duration;

use base64::Engine as _;
use plikret_core::connection::{self, FtpProxy, FtpProxyKind, Proxy, ProxyKind, Reach};
use plikret_core::model::Profile;
use plikret_core::store::Store;
use plikret_core::vault::Vault;
use plikret_core::{Error, Result, msg};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use zeroize::Zeroizing;

/// Limit for connecting, including the conversation with the proxy.
const LIMIT: Duration = Duration::from_secs(30);
/// Longest accepted answer of an HTTP proxy.
const MAX_ANSWER: usize = 16 * 1024;

/// Settings of the program that decide how servers are reached.
#[derive(Clone, Default)]
pub struct Network {
    pub proxy: Proxy,
    pub password: Option<Zeroizing<String>>,
    pub ftp_proxy: FtpProxy,
    pub ftp_password: Option<Zeroizing<String>>,
    /// FTP servers open data connections unless a profile says otherwise.
    pub ftp_active: bool,
    pub reach: Reach,
}

impl Network {
    pub fn load(store: &Store, vault: &Vault) -> Result<Self> {
        let proxy: Proxy = store.setting(connection::PROXY)?.unwrap_or_default();
        let ftp_proxy: FtpProxy = store.setting(connection::FTP_PROXY)?.unwrap_or_default();
        let secret = |used: bool, id: &str| {
            if !used || !vault.contains(id) {
                return Ok(None);
            }
            if vault.is_locked() { Err(Error::VaultLocked) } else { vault.get(id) }
        };
        Ok(Self {
            password: secret(proxy.kind != ProxyKind::None && !proxy.user.is_empty(), Proxy::SECRET)?,
            ftp_password: secret(ftp_proxy.kind != FtpProxyKind::None && !ftp_proxy.user.is_empty(), FtpProxy::SECRET)?,
            proxy,
            ftp_proxy,
            ftp_active: store.setting(connection::FTP_ACTIVE)?.unwrap_or(false),
            reach: store.setting(connection::FTP_REACH)?.unwrap_or_default(),
        })
    }

    /// Settings that apply to one profile.
    pub fn of(&self, profile: &Profile) -> Self {
        let mut own = self.clone();
        if profile.bypass_proxy {
            (own.proxy, own.ftp_proxy) = (Proxy::default(), FtpProxy::default());
        }
        own
    }

    pub fn is_direct(&self) -> bool {
        self.proxy.kind == ProxyKind::None
    }

    /// Opens a connection to a server, through the proxy when one is set.
    pub async fn dial(&self, host: &str, port: u16) -> Result<TcpStream> {
        let work = async {
            if self.is_direct() {
                return tcp(host, port).await.map_err(|e| Error::Connection(format!("{host}:{port}: {e}").into()));
            }
            self.proxy.validate()?;
            let place = format!("{}:{}", self.proxy.host, self.proxy.port);
            let mut stream = tcp(&self.proxy.host, self.proxy.port)
                .await
                .map_err(|error| Error::Connection(msg!("proxy.unreachable", host = place, error)))?;
            let host = host.trim_start_matches('[').trim_end_matches(']');
            let password = self.password.as_ref().map_or("", |p| p.as_str());
            match self.proxy.kind {
                ProxyKind::None => {}
                ProxyKind::Http => http(&mut stream, &self.proxy.user, password, host, port).await?,
                ProxyKind::Socks4 => socks4(&mut stream, &self.proxy.user, host, port).await?,
                ProxyKind::Socks5 => socks5(&mut stream, &self.proxy.user, password, host, port).await?,
            }
            Ok(stream)
        };
        tokio::time::timeout(LIMIT, work).await.unwrap_or_else(|_| Err(Error::Connection(msg!("net.timeout"))))
    }

    /// Applies the proxy to a client of HTTP.
    pub(crate) fn apply(&self, client: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
        let bad = || Error::invalid(msg!("proxy.bad_host"));
        let scheme = match self.proxy.kind {
            ProxyKind::None => return Ok(client),
            ProxyKind::Http => "http",
            ProxyKind::Socks4 => "socks4a",
            ProxyKind::Socks5 => "socks5h",
        };
        self.proxy.validate()?;
        if self.proxy.kind == ProxyKind::Socks4 && !self.proxy.user.is_empty() {
            // The HTTP client always introduces itself with an empty name.
            return Err(Error::Unsupported(msg!("proxy.socks4_user")));
        }
        let host = &self.proxy.host;
        let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.clone() };
        let mut url = reqwest::Url::parse(&format!("{scheme}://{host}:{}", self.proxy.port)).map_err(|_| bad())?;
        if !self.proxy.user.is_empty() {
            url.set_username(&self.proxy.user).map_err(|()| bad())?;
            url.set_password(self.password.as_ref().map(|p| p.as_str())).map_err(|()| bad())?;
        }
        Ok(client.proxy(reqwest::Proxy::all(url).map_err(|_| bad())?))
    }
}

async fn tcp(host: &str, port: u16) -> std::io::Result<TcpStream> {
    let stream = TcpStream::connect((host.trim_start_matches('[').trim_end_matches(']'), port)).await?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

fn refused(host: &str, code: impl std::fmt::Display) -> Error {
    Error::Connection(msg!("proxy.refused", host, code))
}

fn strange() -> Error {
    Error::Connection(msg!("proxy.not_proxy"))
}

/// Refused logins are not reported as [`Error::Auth`], which concerns the
/// password of the server.
fn login() -> Error {
    Error::Denied(msg!("proxy.login"))
}

async fn http(stream: &mut TcpStream, user: &str, password: &str, host: &str, port: u16) -> Result<()> {
    let place = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let mut request = Zeroizing::new(format!("CONNECT {place} HTTP/1.1\r\nHost: {place}\r\n"));
    if !user.is_empty() {
        let pair = Zeroizing::new(format!("{user}:{password}"));
        let login = base64::engine::general_purpose::STANDARD.encode(pair.as_bytes());
        request.push_str(&format!("Proxy-Authorization: Basic {login}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    // Single bytes are read, because the server may speak right after the answer.
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        if answer.len() >= MAX_ANSWER {
            return Err(strange());
        }
        answer.push(stream.read_u8().await.map_err(|_| strange())?);
    }
    let line = answer.split(|b| *b == b'\r').next().unwrap_or_default();
    let line = String::from_utf8_lossy(line);
    let (version, status) = line.split_once(' ').ok_or_else(strange)?;
    if !version.starts_with("HTTP/1.") {
        return Err(strange());
    }
    match status.get(..3).and_then(|c| c.parse::<u16>().ok()) {
        Some(200..=299) => Ok(()),
        Some(407) => Err(login()),
        Some(_) => Err(refused(&place, status.trim())),
        None => Err(strange()),
    }
}

async fn socks4(stream: &mut TcpStream, user: &str, host: &str, port: u16) -> Result<()> {
    let mut request = vec![4, 1];
    request.extend(port.to_be_bytes());
    let address = host.parse::<Ipv4Addr>().ok();
    // An address of the form 0.0.0.x announces a name resolved by the proxy.
    request.extend(address.unwrap_or(Ipv4Addr::new(0, 0, 0, 1)).octets());
    request.extend(user.as_bytes());
    request.push(0);
    if address.is_none() {
        request.extend(host.as_bytes());
        request.push(0);
    }
    stream.write_all(&request).await?;
    let mut answer = [0; 8];
    stream.read_exact(&mut answer).await.map_err(|_| strange())?;
    match answer {
        [0, 90, ..] => Ok(()),
        [0, 92 | 93, ..] => Err(login()),
        [0, code, ..] => Err(refused(host, code)),
        _ => Err(strange()),
    }
}

async fn socks5(stream: &mut TcpStream, user: &str, password: &str, host: &str, port: u16) -> Result<()> {
    let short = |text: &str| u8::try_from(text.len()).map_err(|_| Error::invalid(msg!("proxy.long_text")));
    let methods: &[u8] = if user.is_empty() { &[5, 1, 0] } else { &[5, 2, 0, 2] };
    stream.write_all(methods).await?;
    let mut chosen = [0; 2];
    stream.read_exact(&mut chosen).await.map_err(|_| strange())?;
    match chosen {
        [5, 0] => {}
        [5, 2] if !user.is_empty() => {
            let mut request = Zeroizing::new(vec![1, short(user)?]);
            request.extend(user.as_bytes());
            request.push(short(password)?);
            request.extend(password.as_bytes());
            stream.write_all(&request).await?;
            let mut answer = [0; 2];
            stream.read_exact(&mut answer).await.map_err(|_| login())?;
            if answer[1] != 0 {
                return Err(login());
            }
        }
        [5, _] => return Err(login()),
        _ => return Err(strange()),
    }
    let mut request = vec![5, 1, 0];
    match host.parse() {
        Ok(std::net::IpAddr::V4(a)) => {
            request.push(1);
            request.extend(a.octets());
        }
        Ok(std::net::IpAddr::V6(a)) => {
            request.push(4);
            request.extend(a.octets());
        }
        Err(_) => {
            request.extend([3, short(host)?]);
            request.extend(host.as_bytes());
        }
    }
    request.extend(port.to_be_bytes());
    stream.write_all(&request).await?;
    let mut answer = [0; 4];
    stream.read_exact(&mut answer).await.map_err(|_| strange())?;
    match answer {
        [5, 0, _, _] => {}
        [5, code, _, _] => return Err(refused(host, code)),
        _ => return Err(strange()),
    }
    let length = match answer[3] {
        1 => 4,
        4 => 16,
        3 => usize::from(stream.read_u8().await.map_err(|_| strange())?),
        _ => return Err(strange()),
    };
    let mut bound = vec![0; length + 2];
    stream.read_exact(&mut bound).await.map_err(|_| strange())?;
    Ok(())
}
