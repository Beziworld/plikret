//! Way in which connections reach servers.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Settings under which the values below are stored.
pub const PROXY: &str = "proxy";
pub const FTP_PROXY: &str = "ftp-proxy";
pub const FTP_ACTIVE: &str = "ftp-active";
pub const FTP_REACH: &str = "ftp-active-reach";

/// Way in which servers reach this computer in the active mode of FTP.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reach {
    /// Address announced to servers, used behind address translation.
    pub address: Option<IpAddr>,
    /// First and last port opened for data connections.
    pub ports: Option<(u16, u16)>,
}

impl Reach {
    pub fn is_default(&self) -> bool {
        self.address.is_none() && self.ports.is_none()
    }

    /// Reads values typed by the user. Empty ones mean the usual behaviour.
    pub fn parse(address: &str, ports: &str) -> Result<Self> {
        let (address, ports) = (address.trim(), ports.trim());
        let address = match address {
            "" => None,
            text => Some(text.parse().map_err(|_| Error::invalid(msg!("proxy.bad_address", text)))?),
        };
        let wrong = || Error::invalid(msg!("proxy.bad_ports", text = ports));
        let ports = if ports.is_empty() {
            None
        } else {
            let (first, last) = ports.split_once('-').unwrap_or((ports, ports));
            let number = |t: &str| t.trim().parse::<u16>().ok().filter(|p| *p >= 1024).ok_or_else(wrong);
            let range = (number(first)?, number(last)?);
            Some(range).filter(|r| r.0 <= r.1).ok_or_else(wrong)?.into()
        };
        Ok(Self { address, ports })
    }

    pub fn ports_text(&self) -> String {
        self.ports.map_or_else(String::new, |(first, last)| format!("{first}-{last}"))
    }
}

/// Side that opens data connections of FTP.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FtpMode {
    /// Follows the setting of the program.
    #[default]
    Default,
    Active,
    Passive,
}

impl FtpMode {
    pub const ALL: [Self; 3] = [Self::Default, Self::Active, Self::Passive];

    pub fn label(self) -> String {
        match self {
            Self::Default => t!("proxy.mode_default"),
            Self::Active => t!("proxy.mode_active"),
            Self::Passive => t!("proxy.mode_passive"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProxyKind {
    #[default]
    None,
    Http,
    Socks4,
    Socks5,
}

impl ProxyKind {
    pub const ALL: [Self; 4] = [Self::None, Self::Http, Self::Socks4, Self::Socks5];

    pub fn label(self) -> String {
        match self {
            Self::None => t!("proxy.none"),
            Self::Http => "HTTP/1.1 (CONNECT)".into(),
            Self::Socks4 => "SOCKS 4".into(),
            Self::Socks5 => "SOCKS 5".into(),
        }
    }

    pub fn default_port(self) -> u16 {
        if self == Self::Http { 8080 } else { 1080 }
    }
}

fn check_address(host: &str, port: u16) -> Result<()> {
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '/' | '@')) {
        return Err(Error::invalid(msg!("proxy.bad_host")));
    }
    if port == 0 {
        return Err(Error::invalid(msg!("profile.bad_port")));
    }
    Ok(())
}

/// Server that forwards connections of every protocol. Its password is kept
/// in the vault under [`Proxy::SECRET`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proxy {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub user: String,
}

impl Proxy {
    pub const SECRET: &str = "proxy";

    pub fn validate(&self) -> Result<()> {
        if self.kind == ProxyKind::None {
            return Ok(());
        }
        if self.user.contains(char::is_control) {
            return Err(Error::invalid(msg!("profile.control_characters")));
        }
        check_address(&self.host, self.port)
    }
}

/// Way of asking an FTP proxy for a connection to the server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FtpProxyKind {
    #[default]
    None,
    /// `USER user@host`
    User,
    /// `SITE host`
    Site,
    /// `OPEN host`
    Open,
    Custom,
}

impl FtpProxyKind {
    pub const ALL: [Self; 5] = [Self::None, Self::User, Self::Site, Self::Open, Self::Custom];

    pub fn label(self) -> String {
        match self {
            Self::None => t!("proxy.none"),
            Self::User => "USER@HOST".into(),
            Self::Site => "SITE".into(),
            Self::Open => "OPEN".into(),
            Self::Custom => t!("proxy.custom"),
        }
    }
}

/// Server that speaks FTP and logs in to other FTP servers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FtpProxy {
    pub kind: FtpProxyKind,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub user: String,
    /// Commands of the custom kind. `%h` is the server, `%u` and `%p` are the
    /// login to it, `%s` and `%w` are the login to the proxy.
    #[serde(default)]
    pub commands: String,
}

impl Default for FtpProxy {
    fn default() -> Self {
        Self {
            kind: FtpProxyKind::None,
            host: String::new(),
            port: 21,
            user: String::new(),
            commands: "USER %s\nPASS %w\nUSER %u@%h\nPASS %p".into(),
        }
    }
}

impl FtpProxy {
    pub const SECRET: &str = "ftp-proxy";

    pub fn validate(&self) -> Result<()> {
        if self.kind == FtpProxyKind::None {
            return Ok(());
        }
        if self.user.contains(char::is_control) {
            return Err(Error::invalid(msg!("profile.control_characters")));
        }
        if self.kind == FtpProxyKind::Custom && self.commands.trim().is_empty() {
            return Err(Error::invalid(msg!("proxy.no_commands")));
        }
        check_address(&self.host, self.port)
    }

    /// Commands that log in to the server through the proxy.
    ///
    /// Lines that need a missing login to the proxy are left out.
    pub fn login(&self, password: &str, server: (&str, u16), user: &str, secret: &str) -> Vec<String> {
        let host = match server {
            (host, 21) => host.to_owned(),
            (host, port) => format!("{host}:{port}"),
        };
        let own = "USER %s\nPASS %w\n";
        let template = match self.kind {
            FtpProxyKind::None => "USER %u\nPASS %p".to_owned(),
            FtpProxyKind::User => format!("{own}USER %u@%h\nPASS %p"),
            FtpProxyKind::Site => format!("{own}SITE %h\nUSER %u\nPASS %p"),
            FtpProxyKind::Open => format!("{own}OPEN %h\nUSER %u\nPASS %p"),
            FtpProxyKind::Custom => self.commands.clone(),
        };
        let mut out = Vec::new();
        for line in template.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if (line.contains("%s") && self.user.is_empty()) || (line.contains("%w") && self.user.is_empty()) {
                continue;
            }
            // Values are inserted in a single pass, so their own `%` stays.
            let mut text = String::new();
            let mut rest = line.chars();
            while let Some(c) = rest.next() {
                if c != '%' {
                    text.push(c);
                    continue;
                }
                match rest.next() {
                    Some('h') => text.push_str(&host),
                    Some('u') => text.push_str(user),
                    Some('p') => text.push_str(secret),
                    Some('s') => text.push_str(&self.user),
                    Some('w') => text.push_str(password),
                    Some('%') | None => text.push('%'),
                    Some(other) => text.extend(['%', other]),
                }
            }
            out.push(text);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ftp_proxies_receive_their_own_sequence() {
        let mut p = FtpProxy { kind: FtpProxyKind::User, host: "p".into(), ..FtpProxy::default() };
        assert_eq!(p.login("", ("h", 21), "jan", "a%hb"), ["USER jan@h", "PASS a%hb"]);
        p.user = "biuro".into();
        assert_eq!(p.login("x", ("h", 2121), "jan", "s"), ["USER biuro", "PASS x", "USER jan@h:2121", "PASS s"]);
        p.kind = FtpProxyKind::Open;
        assert_eq!(p.login("x", ("h", 21), "jan", "s")[2..], ["OPEN h", "USER jan", "PASS s"]);
        (p.kind, p.commands) = (FtpProxyKind::Custom, "USER %u@%h@%s\n\nPASS %p@%w".into());
        assert_eq!(p.login("x", ("h", 21), "jan", "s"), ["USER jan@h@biuro", "PASS s@x"]);
    }

    #[test]
    fn incomplete_proxies_are_refused() {
        assert!(Proxy::default().validate().is_ok());
        let p = Proxy { kind: ProxyKind::Socks5, host: "a b".into(), port: 1080, user: String::new() };
        assert!(p.validate().is_err());
        assert!(Proxy { host: "a".into(), port: 0, ..p.clone() }.validate().is_err());
        assert!(Proxy { host: "a".into(), ..p }.validate().is_ok());
    }
}
