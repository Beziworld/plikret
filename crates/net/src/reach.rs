//! Data connections of the active FTP mode with a chosen address and ports.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use plikret_core::connection::Reach;
use plikret_core::{Error, Result, msg};
use rustls::pki_types::ServerName;
use suppaftp::tokio::AsyncRustlsFtpStream;
use suppaftp::{FtpError, Status};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;

/// Longest wait for a data connection opened by the server.
const WAIT: Duration = Duration::from_secs(20);

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// Connection opened by the server.
pub type Answer = Box<dyn Stream>;

pub struct Listening {
    /// Address given to the server.
    announced: IpAddr,
    local: IpAddr,
    server: IpAddr,
    ports: Option<(u16, u16)>,
    /// Port from which the search starts, so a closed one can cool down.
    next: AtomicU16,
    tls: Option<(TlsConnector, ServerName<'static>)>,
}

impl Listening {
    pub fn new(
        reach: &Reach,
        local: IpAddr,
        server: IpAddr,
        tls: Option<Arc<rustls::ClientConfig>>,
        host: &str,
    ) -> Result<Self> {
        let name = || {
            let host = host.trim_start_matches('[').trim_end_matches(']').to_owned();
            ServerName::try_from(host).map_err(|e| Error::invalid(e.to_string()))
        };
        Ok(Self {
            announced: reach.address.unwrap_or(local),
            local,
            server: server.to_canonical(),
            ports: reach.ports,
            next: AtomicU16::new(0),
            tls: tls.map(|config| Ok::<_, Error>((TlsConnector::from(config), name()?))).transpose()?,
        })
    }

    async fn listen(&self) -> std::io::Result<TcpListener> {
        let Some((first, last)) = self.ports else { return TcpListener::bind((self.local, 0)).await };
        let count = u32::from(last - first) + 1;
        let start = u32::from(self.next.fetch_add(1, Ordering::Relaxed));
        let mut problem = std::io::Error::from(std::io::ErrorKind::AddrInUse);
        for i in 0..count {
            let port = first + ((start + i) % count) as u16;
            match TcpListener::bind((self.local, port)).await {
                Ok(listener) => return Ok(listener),
                Err(e) => problem = e,
            }
        }
        let text = msg!("proxy.no_free_port", first, last, error = problem).to_string();
        Err(std::io::Error::new(problem.kind(), text))
    }

    /// Sends a command and accepts the connection on which its data travels.
    pub async fn open(
        &self,
        control: &mut AsyncRustlsFtpStream,
        command: &str,
        offset: u64,
    ) -> Result<Answer, FtpError> {
        let listener = self.listen().await.map_err(FtpError::ConnectionError)?;
        let port = listener.local_addr().map_err(FtpError::ConnectionError)?.port();
        let announcement = match self.announced {
            IpAddr::V4(ip) => {
                let [a, b, c, d] = ip.octets();
                format!("PORT {a},{b},{c},{d},{},{}", port / 256, port % 256)
            }
            IpAddr::V6(ip) => format!("EPRT |2|{ip}|{port}|"),
        };
        control.custom_command(announcement, &[Status::CommandOk]).await?;
        if offset > 0 {
            control.custom_command(format!("REST {offset}"), &[Status::RequestFilePending]).await?;
        }
        control.custom_command(command, &[Status::AboutToSend, Status::AlreadyOpen]).await?;
        let stream = tokio::time::timeout(WAIT, self.accept(&listener))
            .await
            .map_err(|_| {
                let place = SocketAddr::new(self.announced, port);
                let text = msg!("proxy.not_reached", place).to_string();
                FtpError::ConnectionError(std::io::Error::new(std::io::ErrorKind::TimedOut, text))
            })?
            .map_err(FtpError::ConnectionError)?;
        match &self.tls {
            None => Ok(Box::new(stream)),
            Some((connector, name)) => {
                let secured = connector.connect(name.clone(), stream).await;
                Ok(Box::new(secured.map_err(|e| FtpError::SecureError(e.to_string()))?))
            }
        }
    }

    /// Anyone can connect to an open port, so only the server is accepted.
    async fn accept(&self, listener: &TcpListener) -> std::io::Result<TcpStream> {
        loop {
            let (stream, peer) = listener.accept().await?;
            if peer.ip().to_canonical() == self.server {
                return Ok(stream);
            }
        }
    }
}
