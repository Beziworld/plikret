//! Single commands started on servers available over SSH.

use std::time::Duration;

use bytes::Bytes;
use plikret_core::{Error, Result, msg};
use russh::client::Msg;
use russh::{Channel, ChannelMsg};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::backend::Backend;
use crate::hub::{Access, Hub};

/// Part of the output kept by default.
pub const OUTPUT: usize = 64 * 1024;
/// Longest text of an error passed on.
const REASON: usize = 400;

/// Text passed to a shell as a single argument.
pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Command waiting to be started.
pub struct Call<'a> {
    pub command: &'a str,
    /// Text for the standard input. Secrets are passed this way, because the
    /// list of processes shows every argument to all accounts of a server.
    pub input: Option<Zeroizing<String>>,
    pub limit: usize,
    /// Longest time without any output.
    pub patience: Duration,
}

impl<'a> Call<'a> {
    pub fn new(command: &'a str) -> Self {
        Self { command, input: None, limit: OUTPUT, patience: Duration::from_secs(600) }
    }
}

/// Result of a finished command.
#[derive(Debug, Default)]
pub struct Finished {
    /// Missing when the command was ended by a signal.
    pub code: Option<u32>,
    pub out: Tail,
    pub err: Tail,
}

/// End of a text of any length.
#[derive(Debug, Default)]
pub struct Tail {
    bytes: Vec<u8>,
    /// The beginning was left out.
    pub cut: bool,
}

impl Tail {
    fn add(&mut self, data: &[u8], limit: usize) {
        self.bytes.extend_from_slice(data);
        // Removing the beginning rarely keeps the cost proportional to the data.
        if self.bytes.len() > limit.saturating_mul(2) {
            self.trim(limit);
        }
    }

    fn trim(&mut self, limit: usize) {
        if self.bytes.len() > limit {
            self.bytes.drain(..self.bytes.len() - limit);
            self.cut = true;
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

impl Finished {
    pub fn succeeded(&self) -> bool {
        self.code == Some(0)
    }

    /// Output of a command that has to succeed.
    pub fn check(self) -> Result<String> {
        if self.succeeded() {
            return if self.out.cut { Err(Error::invalid(msg!("net.large_answer"))) } else { Ok(self.out.text()) };
        }
        let text = if self.err.bytes.is_empty() { self.out.text() } else { self.err.text() };
        Err(Error::Step(refusal(self.code, &text)))
    }
}

/// Explains why a command did not succeed.
pub(crate) fn refusal(code: Option<u32>, text: &str) -> plikret_core::i18n::Message {
    let text = text.trim();
    let start = text.char_indices().rev().nth(REASON).map_or(0, |(i, _)| i);
    match code {
        Some(code) => msg!("command.failed", code, error = text[start..].trim()),
        None => msg!("command.killed", error = text[start..].trim()),
    }
}

/// Requests a command and waits until the server accepts it.
pub(crate) async fn request(mut channel: Channel<Msg>, command: Vec<u8>) -> Result<(Channel<Msg>, Vec<ChannelMsg>)> {
    let lost = |e: russh::Error| Error::Connection(format!("SSH: {e}").into());
    channel.exec(true, command).await.map_err(lost)?;
    let mut early = Vec::new();
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok((channel, early)),
            Some(ChannelMsg::Failure | ChannelMsg::Close) | None => {
                return Err(Error::Unsupported(msg!("ssh.no_commands")));
            }
            Some(other) => early.push(other),
        }
    }
}

/// Output of a running command, read piece by piece.
pub struct Running {
    channel: Channel<Msg>,
    early: std::vec::IntoIter<ChannelMsg>,
    code: Option<u32>,
}

pub enum Piece {
    Out(Bytes),
    Err(Bytes),
}

impl Running {
    /// Next part of the output, or `None` after the command ended.
    pub async fn next(&mut self) -> Option<Piece> {
        loop {
            let message = match self.early.next() {
                Some(message) => message,
                None => self.channel.wait().await?,
            };
            match message {
                ChannelMsg::Data { data } => return Some(Piece::Out(data)),
                ChannelMsg::ExtendedData { data, .. } => return Some(Piece::Err(data)),
                ChannelMsg::ExitStatus { exit_status } => self.code = Some(exit_status),
                ChannelMsg::Close => return None,
                _ => {}
            }
        }
    }

    pub fn code(&self) -> Option<u32> {
        self.code
    }
}

impl Hub {
    /// Starts a command. With [`Access::Read`] it has to be a command written
    /// by this program that changes nothing.
    pub async fn start(
        &self,
        profile: Uuid,
        access: Access,
        command: &str,
        input: Option<&str>,
    ) -> Result<(Running, crate::hub::Lease<'_>)> {
        let mut again = true;
        loop {
            let lease = self.open(Some(profile), access).await?;
            let started = match access {
                Access::Read => lease.examine(command).await,
                Access::Write => lease.exec(command).await,
            };
            match started {
                Ok((channel, early)) => {
                    let lost = |e: russh::Error| Error::Connection(format!("SSH: {e}").into());
                    if let Some(input) = input {
                        channel.data(input.as_bytes()).await.map_err(lost)?;
                    }
                    channel.eof().await.map_err(lost)?;
                    return Ok((Running { channel, early: early.into_iter(), code: None }, lease));
                }
                // The server may have closed an unused connection.
                Err(Error::Connection(_)) if again => again = false,
                Err(e) => return Err(e),
            }
        }
    }

    /// Runs a command until it ends.
    pub async fn command(
        &self,
        profile: Uuid,
        access: Access,
        call: Call<'_>,
        cancel: &CancellationToken,
    ) -> Result<Finished> {
        let input = call.input.as_ref().map(|i| i.as_str());
        let (mut running, _lease) = self.start(profile, access, call.command, input).await?;
        let mut done = Finished::default();
        loop {
            let piece = tokio::select! {
                piece = tokio::time::timeout(call.patience, running.next()) => piece,
                () = cancel.cancelled() => return Err(Error::Cancelled),
            };
            match piece {
                Ok(Some(Piece::Out(data))) => done.out.add(&data, call.limit),
                Ok(Some(Piece::Err(data))) => done.err.add(&data, call.limit),
                Ok(None) => break,
                Err(_) => return Err(Error::Step(msg!("command.silent", minutes = call.patience.as_secs() / 60))),
            }
        }
        done.out.trim(call.limit);
        done.err.trim(call.limit);
        done.code = running.code();
        Ok(done)
    }

    /// Output of a command that only reads and has to succeed.
    pub async fn examine(
        &self,
        profile: Uuid,
        command: &str,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let call = Call { limit, ..Call::new(command) };
        self.command(profile, Access::Read, call, cancel).await?.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_of_a_long_output_is_kept() {
        let mut tail = Tail::default();
        for i in 0..100 {
            tail.add(format!("{i:03}").as_bytes(), 9);
        }
        tail.trim(9);
        assert_eq!((tail.text().as_str(), tail.cut), ("097098099", true));
    }

    #[test]
    fn arguments_cannot_add_commands() {
        assert_eq!(quote("a'; reboot; '"), r"'a'\''; reboot; '\'''");
        assert_eq!(quote("$(id) `id`"), "'$(id) `id`'");
    }
}
