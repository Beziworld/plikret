//! Interactive sessions on servers available over SSH.
//!
//! A session uses the connection that already serves the files, so the host
//! key was checked and nobody has to log in for the second time.

use std::sync::Arc;

use bytes::Bytes;
use plikret_core::{Error, Result, msg, path as paths};
use russh::client::Msg;
use russh::{Channel, ChannelMsg};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::backend::Backend;
use crate::hub::{Access, Hub};

/// Type of the terminal reported to the server.
const TERM: &str = "xterm-256color";
/// Portions of output waiting for the window. A full queue slows the server down.
const WAITING: usize = 32;

/// Number of columns and rows.
pub type Size = (u16, u16);

#[derive(Debug)]
pub enum Input {
    Data(Bytes),
    Resize(Size),
}

/// Opened session. It ends when all senders of the input are gone.
pub struct Shell {
    pub input: mpsc::UnboundedSender<Input>,
    pub output: mpsc::Receiver<Bytes>,
}

impl Hub {
    /// Opens a session with the default shell of the account.
    ///
    /// Commands may change anything on the server, so a read-only profile
    /// refuses it like every other change.
    pub async fn shell(&self, profile: Uuid, size: Size) -> Result<Shell> {
        // The server may have closed an unused connection, so a new one is tried once.
        let mut again = true;
        loop {
            let backend = self.open(Some(profile), Access::Write).await?.share();
            match backend.shell(size).await {
                Ok((channel, first)) => return Ok(start(channel, first, backend)),
                Err(Error::Connection(_)) if again => again = false,
                Err(e) => return Err(e),
            }
        }
    }
}

/// Asks for a terminal and a shell. Output that came before the answer is
/// returned as well.
pub(crate) async fn request(channel: Channel<Msg>, (columns, rows): Size) -> Result<(Channel<Msg>, Vec<Bytes>)> {
    let lost = |e: russh::Error| Error::Connection(format!("SSH: {e}").into());
    let mut channel = channel;
    let mut first = Vec::new();
    channel.request_pty(true, TERM, columns.into(), rows.into(), 0, 0, &[]).await.map_err(lost)?;
    accepted(&mut channel, &mut first).await?;
    channel.request_shell(true).await.map_err(lost)?;
    accepted(&mut channel, &mut first).await?;
    Ok((channel, first))
}

async fn accepted(channel: &mut Channel<Msg>, first: &mut Vec<Bytes>) -> Result<()> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => first.push(data),
            Some(ChannelMsg::Failure | ChannelMsg::Close) | None => {
                return Err(Error::Unsupported(msg!("ssh.no_shell")));
            }
            Some(_) => {}
        }
    }
}

fn start(channel: Channel<Msg>, first: Vec<Bytes>, backend: Arc<dyn Backend>) -> Shell {
    let (input, mut typed) = mpsc::unbounded_channel();
    let (sender, output) = mpsc::channel(WAITING);
    let (mut reader, writer) = channel.split();
    // Separate tasks, because a server that waits for its output to be read
    // may not accept any input at that time.
    tokio::spawn(async move {
        while let Some(input) = typed.recv().await {
            let sent = match input {
                Input::Data(data) => writer.data_bytes(data).await,
                Input::Resize((columns, rows)) => writer.window_change(columns.into(), rows.into(), 0, 0).await,
            };
            if sent.is_err() {
                break;
            }
        }
        let _ = writer.close().await;
    });
    tokio::spawn(async move {
        // The connection stays open as long as the session.
        let _connection = backend;
        for data in first {
            if sender.send(data).await.is_err() {
                return;
            }
        }
        while let Some(message) = reader.wait().await {
            match message {
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    // Without a reader the rest is only received, never kept.
                    let _ = sender.send(data).await;
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
    });
    Shell { input, output }
}

/// Command that enters a directory, safe for any name.
///
/// Returns `None` for names with control characters, because a terminal would
/// carry them out instead of passing them to the shell.
pub fn enter(path: &str) -> Option<String> {
    let usable = !path.is_empty() && path != paths::parent(path) && !path.chars().any(char::is_control);
    usable.then(|| format!("cd -- '{}'\r", path.replace('\'', r"'\''")))
}

#[cfg(test)]
mod tests {
    use super::enter;

    #[test]
    fn names_cannot_add_commands() {
        assert_eq!(enter("/var/www").as_deref(), Some("cd -- '/var/www'\r"));
        assert_eq!(enter("/a'; rm -rf x; '").as_deref(), Some("cd -- '/a'\\''; rm -rf x; '\\'''\r"));
        assert_eq!(enter("/a\nreboot"), None);
        assert_eq!(enter("/a\u{3}b"), None);
        assert_eq!(enter("/"), None);
        assert_eq!(enter(""), None);
    }
}
