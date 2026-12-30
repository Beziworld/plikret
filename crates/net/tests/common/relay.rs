//! Proxy servers that record what passes through them.

use std::sync::{Arc, Mutex};

use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Http,
    Socks4,
    Socks5,
    /// Server that logs in to other FTP servers.
    Ftp,
}

/// Proxy that accepts only the user `brama` with the password `klucz`.
pub struct Relay {
    pub port: u16,
    /// Bytes sent by clients to the target servers.
    pub sent: Arc<Mutex<Vec<u8>>>,
    /// Targets as clients named them.
    pub targets: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Relay {
    pub async fn start(kind: Kind) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent, targets) = (Arc::new(Mutex::default()), Arc::new(Mutex::default()));
        let (bytes, names) = (sent.clone(), targets.clone());
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (bytes, names) = (bytes.clone(), names.clone());
                tokio::spawn(async move {
                    let _ = match kind {
                        Kind::Http => http(client, &bytes, &names).await,
                        Kind::Socks4 => socks4(client, &bytes, &names).await,
                        Kind::Socks5 => socks5(client, &bytes, &names).await,
                        Kind::Ftp => ftp(client, &bytes, &names).await,
                    };
                });
            }
        });
        Self { port, sent, targets, task }
    }

    pub fn sent(&self) -> String {
        String::from_utf8_lossy(&self.sent.lock().unwrap()).into_owned()
    }

    pub fn uses(&self) -> usize {
        self.targets.lock().unwrap().len()
    }
}

async fn join(client: TcpStream, server: TcpStream, sent: &Mutex<Vec<u8>>) -> std::io::Result<()> {
    let ((mut from, mut to), (mut back, mut out)) = (client.into_split(), server.into_split());
    let forward = async {
        let mut part = [0; 16 * 1024];
        loop {
            let n = from.read(&mut part).await?;
            if n == 0 {
                return out.shutdown().await;
            }
            sent.lock().unwrap().extend_from_slice(&part[..n]);
            out.write_all(&part[..n]).await?;
        }
    };
    tokio::try_join!(forward, async {
        tokio::io::copy(&mut back, &mut to).await?;
        to.shutdown().await
    })?;
    Ok(())
}

async fn http(mut client: TcpStream, sent: &Mutex<Vec<u8>>, targets: &Mutex<Vec<String>>) -> std::io::Result<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(client.read_u8().await?);
    }
    let head = String::from_utf8(head).unwrap();
    let login = base64::engine::general_purpose::STANDARD.encode("brama:klucz");
    if !head.contains(&format!("Basic {login}")) {
        return client.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n").await;
    }
    let Some(target) = head.strip_prefix("CONNECT ").and_then(|h| h.split(' ').next()).map(str::to_owned) else {
        // Unencrypted requests of HTTP carry the full address instead.
        let target = head.split("http://").nth(1).and_then(|h| h.split('/').next()).unwrap().to_owned();
        targets.lock().unwrap().push(target.clone());
        let mut server = TcpStream::connect(&target).await?;
        server.write_all(head.as_bytes()).await?;
        return join(client, server, sent).await;
    };
    targets.lock().unwrap().push(target.clone());
    let Ok(server) = TcpStream::connect(&target).await else {
        return client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
    };
    client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
    join(client, server, sent).await
}

async fn text(client: &mut TcpStream) -> std::io::Result<String> {
    let mut out = Vec::new();
    loop {
        match client.read_u8().await? {
            0 => return Ok(String::from_utf8(out).unwrap()),
            b => out.push(b),
        }
    }
}

async fn socks4(mut client: TcpStream, sent: &Mutex<Vec<u8>>, targets: &Mutex<Vec<String>>) -> std::io::Result<()> {
    assert_eq!(client.read_u16().await?, 0x0401);
    let port = client.read_u16().await?;
    let mut ip = [0; 4];
    client.read_exact(&mut ip).await?;
    let user = text(&mut client).await?;
    let host = if ip[..3] == [0, 0, 0] { text(&mut client).await? } else { std::net::Ipv4Addr::from(ip).to_string() };
    if !["", "brama"].contains(&user.as_str()) {
        return client.write_all(&[0, 0x5d, 0, 0, 0, 0, 0, 0]).await;
    }
    targets.lock().unwrap().push(format!("{host}:{port}"));
    let Ok(server) = TcpStream::connect((host.as_str(), port)).await else {
        return client.write_all(&[0, 0x5b, 0, 0, 0, 0, 0, 0]).await;
    };
    client.write_all(&[0, 0x5a, 0, 0, 0, 0, 0, 0]).await?;
    join(client, server, sent).await
}

async fn socks5(mut client: TcpStream, sent: &Mutex<Vec<u8>>, targets: &Mutex<Vec<String>>) -> std::io::Result<()> {
    assert_eq!(client.read_u8().await?, 5);
    let mut methods = vec![0; client.read_u8().await?.into()];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&2) {
        return client.write_all(&[5, 0xff]).await;
    }
    client.write_all(&[5, 2]).await?;
    assert_eq!(client.read_u8().await?, 1);
    let mut login = Vec::new();
    for _ in 0..2 {
        let mut part = vec![0; client.read_u8().await?.into()];
        client.read_exact(&mut part).await?;
        login.push(String::from_utf8(part).unwrap());
    }
    if login != ["brama", "klucz"] {
        return client.write_all(&[1, 1]).await;
    }
    client.write_all(&[1, 0]).await?;
    let mut request = [0; 4];
    client.read_exact(&mut request).await?;
    assert_eq!(request[..3], [5, 1, 0]);
    let host = match request[3] {
        1 => {
            let mut ip = [0; 4];
            client.read_exact(&mut ip).await?;
            std::net::Ipv4Addr::from(ip).to_string()
        }
        3 => {
            let mut name = vec![0; client.read_u8().await?.into()];
            client.read_exact(&mut name).await?;
            String::from_utf8(name).unwrap()
        }
        other => panic!("unexpected address type {other}"),
    };
    let port = client.read_u16().await?;
    targets.lock().unwrap().push(format!("{host}:{port}"));
    let Ok(server) = TcpStream::connect((host.as_str(), port)).await else {
        return client.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await;
    };
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    join(client, server, sent).await
}

async fn ftp(client: TcpStream, sent: &Mutex<Vec<u8>>, targets: &Mutex<Vec<String>>) -> std::io::Result<()> {
    let mut client = BufReader::new(client);
    client.write_all(b"220 brama\r\n").await?;
    let mut known = false;
    loop {
        let mut line = String::new();
        if client.read_line(&mut line).await? == 0 {
            return Ok(());
        }
        match line.trim_end() {
            "USER brama" => client.write_all(b"331 haslo\r\n").await?,
            "PASS klucz" => {
                known = true;
                client.write_all(b"230 ok\r\n").await?;
            }
            other if known && other.starts_with("USER ") => {
                let (user, target) = other[5..].rsplit_once('@').unwrap();
                targets.lock().unwrap().push(target.to_owned());
                let mut server = BufReader::new(TcpStream::connect(target).await?);
                server.read_line(&mut String::new()).await?;
                server.write_all(format!("USER {user}\r\n").as_bytes()).await?;
                return join(client.into_inner(), server.into_inner(), sent).await;
            }
            _ => client.write_all(b"530 brak dostepu\r\n").await?,
        }
    }
}
