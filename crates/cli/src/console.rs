//! Communication with the person at the terminal.
//!
//! Results go to the standard output, everything else to the error output, so
//! a script can process results without filtering.

use std::io::{BufRead, IsTerminal, Write};

use async_trait::async_trait;
use plikret_core::i18n::Message;
use plikret_core::model::Profile;
pub use plikret_core::text::{printable, size};
use plikret_core::{Error, Result, msg, t};
use plikret_net::backend::{Operator, Question};
use serde_json::Value;
use zeroize::Zeroizing;

#[derive(Clone, Copy)]
pub struct Console {
    pub json: bool,
    /// Whether questions may be asked.
    pub interactive: bool,
}

impl Console {
    pub fn new(json: bool, non_interactive: bool) -> Self {
        let terminal = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        Self { json, interactive: terminal && !non_interactive }
    }

    /// Prints a result as JSON or as text.
    pub fn result(&self, json: &Value, text: impl FnOnce() -> String) {
        let out = if self.json { format!("{json:#}") } else { text() };
        if out.trim().is_empty() {
            return self.note(t!("cli.empty"));
        }
        // A closed pipe, for example `| head`, is not a failure.
        let _ = writeln!(std::io::stdout().lock(), "{}", out.trim_end());
    }

    pub fn note(&self, text: impl std::fmt::Display) {
        let _ = writeln!(std::io::stderr().lock(), "{text}");
    }

    /// Replaces the current line; used only for progress on a terminal.
    pub fn progress(&self, text: &str) {
        if self.interactive {
            let _ = write!(std::io::stderr().lock(), "\r\x1b[2K{text}");
        }
    }

    fn line(&self, question: &str) -> Option<String> {
        let mut err = std::io::stderr().lock();
        write!(err, "{question} ").and_then(|()| err.flush()).ok()?;
        let mut line = String::new();
        let read = std::io::stdin().lock().read_line(&mut line).ok()?;
        (read > 0).then(|| line.trim().to_owned())
    }

    /// Asks for agreement; the default is refusal.
    pub fn confirm(&self, question: &Message) -> Result<()> {
        self.require(question)?;
        let answer =
            self.line(&format!("{question} [{}/{}]", t!("cli.yes"), t!("cli.no"))).unwrap_or_default().to_lowercase();
        if answer == t!("cli.yes") { Ok(()) } else { Err(Error::Consent(msg!("cli.refused"))) }
    }

    /// Asks to retype a name, so that a habit does not replace a decision.
    pub fn confirm_by_name(&self, question: &Message, name: &str) -> Result<()> {
        self.require(question)?;
        if self.line(&question.to_string()).as_deref() == Some(name) {
            Ok(())
        } else {
            Err(Error::Consent(msg!("cli.refused")))
        }
    }

    pub fn password(&self, question: &Message) -> Result<Zeroizing<String>> {
        self.require(question)?;
        Ok(Zeroizing::new(rpassword::prompt_password(format!("{question}: "))?))
    }

    /// New password typed twice.
    pub fn new_password(&self, question: &Message) -> Result<Zeroizing<String>> {
        let first = self.password(question)?;
        if first == self.password(&msg!("cli.repeat"))? {
            Ok(first)
        } else {
            Err(Error::invalid(msg!("cli.different_passwords")))
        }
    }

    fn require(&self, question: &Message) -> Result<()> {
        if self.interactive { Ok(()) } else { Err(Error::Consent(question.clone())) }
    }
}

#[async_trait]
impl Operator for Console {
    async fn ask(&self, _: &Profile, title: &str, questions: Vec<Question>) -> Option<Vec<Zeroizing<String>>> {
        if !self.interactive {
            return None;
        }
        let (console, title) = (*self, title.to_owned());
        let ask = move || {
            console.note(&title);
            questions
                .iter()
                .map(|q| {
                    let text = q.text.trim().trim_end_matches(':');
                    if q.visible {
                        console.line(&format!("{text}:")).map(Zeroizing::new)
                    } else {
                        console.password(&text.into()).ok()
                    }
                })
                .collect()
        };
        tokio::task::spawn_blocking(ask).await.ok()?
    }
}

/// Aligns columns by their longest value.
pub fn table(rows: &[Vec<String>]) -> String {
    let mut widths = Vec::new();
    for row in rows {
        widths.resize(widths.len().max(row.len()), 0);
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |row: &Vec<String>| {
        let cells: String = row
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{}{}", printable(c), " ".repeat(w - c.chars().count() + 2)))
            .collect();
        cells.trim_end().to_owned()
    };
    rows.iter().map(line).collect::<Vec<_>>().join("\n")
}
