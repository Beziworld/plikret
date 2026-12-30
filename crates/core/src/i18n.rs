//! Translations of texts shown to the user.
//!
//! Texts live in `locales/*.toml`. [`Message`] keeps a key with arguments
//! instead of a finished sentence, so stored errors, plans and journal entries
//! follow the language selected at the time of display.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Language {
    #[default]
    Pl,
    En,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::Pl, Self::En];

    /// Name of the language in that language.
    pub fn name(self) -> &'static str {
        match self {
            Self::Pl => "Polski",
            Self::En => "English",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Pl => "pl",
            Self::En => "en",
        }
    }

    pub fn by_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.code().eq_ignore_ascii_case(code))
    }

    /// Grammatical form used with a number.
    fn form(self, n: u64) -> &'static str {
        match self {
            _ if n == 1 => "one",
            Self::En => "many",
            Self::Pl if matches!(n % 10, 2..=4) && !matches!(n % 100, 12..=14) => "few",
            Self::Pl => "many",
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Setting with the selected language.
pub const LANGUAGE: &str = "language";

pub fn set(language: Language) {
    CURRENT.store(language as u8, Ordering::Relaxed);
}

pub fn current() -> Language {
    Language::ALL.get(usize::from(CURRENT.load(Ordering::Relaxed))).copied().unwrap_or_default()
}

/// A sentence, or its forms for different numbers.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Text {
    Plain(String),
    Counted(BTreeMap<String, String>),
}

type Table = HashMap<String, Text>;

static TABLES: LazyLock<[Table; 2]> =
    LazyLock::new(|| [parse(include_str!("../locales/pl.toml")), parse(include_str!("../locales/en.toml"))]);

fn parse(source: &str) -> Table {
    let sections: HashMap<String, HashMap<String, Text>> = toml::from_str(source).unwrap_or_else(|e| {
        tracing::error!("Invalid translation file: {e}");
        HashMap::new()
    });
    sections
        .into_iter()
        .flat_map(|(section, texts)| texts.into_iter().map(move |(name, text)| (format!("{section}.{name}"), text)))
        .collect()
}

fn template(language: Language, key: &str, args: &[(Cow<'static, str>, Arg)]) -> Option<&'static str> {
    match TABLES[language as usize].get(key)? {
        Text::Plain(text) => Some(text),
        Text::Counted(forms) => {
            let count = args.iter().find(|(name, _)| name == "count").and_then(|(_, a)| a.to_string().parse().ok());
            forms.get(language.form(count.unwrap_or(0))).map(String::as_str)
        }
    }
}

/// Value placed in a sentence; a nested message is translated together with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Arg {
    Text(String),
    Message(Box<Message>),
}

impl fmt::Display for Arg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.write_str(text),
            Self::Message(message) => message.fmt(f),
        }
    }
}

/// Text identified by a key, or a verbatim text such as a server reply.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    /// Empty for a verbatim text, which is then the only argument.
    #[serde(default, skip_serializing_if = "str::is_empty")]
    key: Cow<'static, str>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<(Cow<'static, str>, Arg)>,
}

impl Message {
    pub fn new(key: impl Into<Cow<'static, str>>) -> Self {
        Self { key: key.into(), args: Vec::new() }
    }

    pub fn with(mut self, name: &'static str, value: impl fmt::Display) -> Self {
        self.args.push((name.into(), Arg::Text(value.to_string())));
        self
    }

    pub fn nest(mut self, name: &'static str, value: Message) -> Self {
        self.args.push((name.into(), Arg::Message(Box::new(value))));
        self
    }

    pub fn is(&self, key: &str) -> bool {
        self.key == key
    }

    pub fn is_empty(&self) -> bool {
        self.key.is_empty() && self.args.is_empty()
    }

    /// Applies `change` to every value, for example to hide secrets.
    pub fn map(mut self, change: &impl Fn(&str) -> String) -> Self {
        for (_, arg) in &mut self.args {
            *arg = match std::mem::replace(arg, Arg::Text(String::new())) {
                Arg::Text(text) => Arg::Text(change(&text)),
                Arg::Message(message) => Arg::Message(Box::new(message.map(change))),
            };
        }
        self
    }

    pub fn render(&self, language: Language) -> String {
        if self.key.is_empty() {
            return self.args.first().map(|(_, a)| a.to_string()).unwrap_or_default();
        }
        let text = template(language, &self.key, &self.args).or_else(|| template(Language::Pl, &self.key, &self.args));
        fill(text.unwrap_or(&self.key), &self.args)
    }
}

/// Replaces `{name}` in one pass, so values are never interpreted.
fn fill(text: &str, args: &[(Cow<'static, str>, Arg)]) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find('}') else { break };
        match args.iter().find(|(name, _)| *name == rest[1..end]) {
            Some((_, value)) => out.push_str(&value.to_string()),
            None => out.push_str(&rest[..=end]),
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render(current()))
    }
}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Self { key: Cow::Borrowed(""), args: vec![("text".into(), Arg::Text(text))] }
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

/// Creates a [`Message`]: `msg!("transfer.exists", path = t.target.path)`.
#[macro_export]
macro_rules! msg {
    ($key:literal $(, $name:ident $(= $value:expr)?)* $(,)?) => {
        $crate::i18n::Message::new($key)$(.with(stringify!($name), $crate::msg!(@value $name $(, $value)?)))*
    };
    (@value $name:ident) => { &$name };
    (@value $name:ident, $value:expr) => { &$value };
}

/// Translates a text immediately; accepts the same arguments as [`msg!`].
#[macro_export]
macro_rules! t {
    ($($args:tt)*) => { $crate::msg!($($args)*).to_string() };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_messages_follow_the_language() {
        let inner = msg!("transfer.exists", path = "/a {name}");
        let m = Message::new("reason.unknown").nest("reason", inner);
        let stored = serde_json::to_string(&m).unwrap();
        let m: Message = serde_json::from_str(&stored).unwrap();
        assert_eq!(m.render(Language::Pl), "Stan nieznany: /a {name} już istnieje");
        assert_eq!(Message::from("dosłownie {x}").render(Language::En), "dosłownie {x}");
        assert_eq!(serde_json::from_str::<Message>("{}").unwrap(), Message::default());
    }

    #[test]
    fn numbers_choose_the_right_form() {
        let text = |n: u64, l| msg!("plan.too_many_deletes", count = n, limit = 0).render(l);
        assert!(text(1, Language::Pl).contains("1 plik,"));
        assert!(text(3, Language::Pl).contains("3 pliki,"));
        assert!(text(13, Language::Pl).contains("13 plików,"));
        assert!(text(22, Language::Pl).contains("22 pliki,"));
        assert!(text(1, Language::En).contains("1 file "));
        assert!(text(2, Language::En).contains("2 files "));
    }
}
