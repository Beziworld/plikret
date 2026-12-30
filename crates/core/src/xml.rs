//! Minimal read-only XML tree for untrusted documents.
//!
//! Document types are ignored and only predefined or numeric entities are
//! resolved, so external entities and entity expansion are impossible.

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::{Error, Result};

const MAX_SIZE: usize = 64 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, Default)]
pub struct Node {
    /// Element name without its namespace prefix.
    pub name: String,
    pub attributes: Vec<(String, String)>,
    /// Text directly inside the element, without text of children.
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    pub fn parse(input: &[u8]) -> Result<Self> {
        if input.len() > MAX_SIZE {
            return Err(Error::invalid(msg!("xml.large")));
        }
        let bad = |e: &dyn std::fmt::Display| Error::invalid(msg!("xml.invalid", error = e));
        let mut reader = Reader::from_reader(input);
        let mut stack = vec![Self::default()];
        loop {
            match reader.read_event().map_err(|e| bad(&e))? {
                Event::Start(e) => {
                    if stack.len() > MAX_DEPTH {
                        return Err(Error::invalid(msg!("xml.deep")));
                    }
                    stack.push(Self::open(&e)?);
                }
                Event::Empty(e) => {
                    let node = Self::open(&e)?;
                    if let Some(top) = stack.last_mut() {
                        top.children.push(node);
                    }
                }
                Event::End(_) => {
                    if let (Some(node), Some(parent)) = (stack.pop(), stack.last_mut()) {
                        parent.children.push(node);
                    }
                }
                Event::Text(e) => {
                    let text = e.decode().map_err(|e| bad(&e))?;
                    if let Some(top) = stack.last_mut() {
                        top.text.push_str(&text);
                    }
                }
                Event::CData(e) => {
                    let text = e.decode().map_err(|e| bad(&e))?;
                    if let Some(top) = stack.last_mut() {
                        top.text.push_str(&text);
                    }
                }
                Event::GeneralRef(e) => {
                    let c = match e.resolve_char_ref().map_err(|e| bad(&e))? {
                        Some(c) => c,
                        None => match e.decode().map_err(|e| bad(&e))?.as_ref() {
                            "lt" => '<',
                            "gt" => '>',
                            "amp" => '&',
                            "quot" => '"',
                            "apos" => '\'',
                            other => return Err(Error::invalid(msg!("xml.entity", name = other))),
                        },
                    };
                    if let Some(top) = stack.last_mut() {
                        top.text.push(c);
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        match (stack.pop(), stack.is_empty()) {
            (Some(mut root), true) if !root.children.is_empty() => Ok(root.children.remove(0)),
            _ => Err(Error::invalid(msg!("xml.incomplete"))),
        }
    }

    fn open(e: &BytesStart<'_>) -> Result<Self> {
        let mut attributes = Vec::new();
        for a in e.attributes() {
            let a = a.map_err(|e| Error::invalid(msg!("xml.invalid", error = e)))?;
            let value = a.unescape_value().map_err(|e| Error::invalid(msg!("xml.invalid", error = e)))?;
            attributes.push((String::from_utf8_lossy(a.key.local_name().as_ref()).into_owned(), value.into_owned()));
        }
        let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
        Ok(Self { name, attributes, ..Self::default() })
    }

    pub fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|c| c.name == name)
    }

    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// Trimmed text of a direct child, when it is not empty.
    pub fn value(&self, name: &str) -> Option<&str> {
        self.child(name).map(|c| c.text.trim()).filter(|t| !t.is_empty())
    }

    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

/// Escapes text for element content and attribute values.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' | '\t' => out.push(c),
            // Other control characters are not representable in XML 1.0.
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_namespaces_and_entities() {
        let n = Node::parse(b"<?xml version=\"1.0\"?><d:a xmlns:d=\"DAV:\" x=\"1&amp;2\"><d:b>A &amp; &#66;<![CDATA[<c>]]></d:b><e/></d:a>").unwrap();
        assert_eq!((n.name.as_str(), n.attribute("x")), ("a", Some("1&2")));
        assert_eq!(n.value("b"), Some("A & B<c>"));
    }

    #[test]
    fn refuses_custom_entities_and_truncated_input() {
        let doc = b"<!DOCTYPE a [<!ENTITY x SYSTEM \"file:///c:/windows/win.ini\">]><a>&x;</a>";
        assert!(Node::parse(doc).is_err());
        assert!(Node::parse(b"<a><b>").is_err());
        assert!(Node::parse(b"").is_err());
        assert!(Node::parse("<a>".repeat(100_000).as_bytes()).is_err());
    }
}
