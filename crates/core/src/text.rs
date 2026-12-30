//! Text decoding that preserves the original encoding and line endings.

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1250};
use similar::{ChangeTag, TextDiff};

use crate::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    None,
    Lf,
    CrLf,
    Mixed,
}

impl LineEnding {
    pub fn label(self) -> String {
        match self {
            Self::None => t!("text.single_line"),
            Self::Lf => "LF".to_owned(),
            Self::CrLf => "CRLF".to_owned(),
            Self::Mixed => t!("text.mixed"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Document {
    pub text: String,
    pub encoding: &'static Encoding,
    pub bom: bool,
    pub ending: LineEnding,
}

impl Document {
    /// Decodes file content, or returns `None` for binary data.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (encoding, bom) = match Encoding::for_bom(bytes) {
            Some((e, len)) => (e, len),
            None if bytes.iter().take(8192).any(|b| *b == 0) => return None,
            None if std::str::from_utf8(bytes).is_ok() => (UTF_8, 0),
            None => (WINDOWS_1250, 0),
        };
        let (text, _) = encoding.decode_without_bom_handling(&bytes[bom..]);
        let crlf = text.matches("\r\n").count();
        let ending = match (crlf, text.matches('\n').count() - crlf) {
            (0, 0) => LineEnding::None,
            (0, _) => LineEnding::Lf,
            (_, 0) => LineEnding::CrLf,
            _ => LineEnding::Mixed,
        };
        Some(Self { text: text.into_owned(), encoding, bom: bom > 0, ending })
    }

    /// Encodes edited text; lines that did not change keep their endings.
    pub fn encode(&self, edited: &str) -> Result<Vec<u8>> {
        let text = self.restore_endings(edited);
        let mut out = Vec::with_capacity(text.len() + 3);
        if self.encoding == UTF_16LE || self.encoding == UTF_16BE {
            let little = self.encoding == UTF_16LE;
            let units = self.bom.then_some(0xFEFF).into_iter().chain(text.encode_utf16());
            out.extend(units.flat_map(|u| if little { u.to_le_bytes() } else { u.to_be_bytes() }));
            return Ok(out);
        }
        if self.bom {
            out.extend([0xEF, 0xBB, 0xBF]);
        }
        let (bytes, _, lossy) = self.encoding.encode(&text);
        if lossy {
            return Err(Error::invalid(msg!("text.encoding", name = self.encoding.name())));
        }
        out.extend_from_slice(&bytes);
        Ok(out)
    }

    fn restore_endings(&self, edited: &str) -> String {
        let normalized = edited.replace("\r\n", "\n");
        match self.ending {
            LineEnding::None | LineEnding::Lf => normalized,
            LineEnding::CrLf => normalized.replace('\n', "\r\n"),
            LineEnding::Mixed => {
                let original = self.text.replace("\r\n", "\n");
                let endings: Vec<bool> = self.text.split_inclusive('\n').map(|l| l.ends_with("\r\n")).collect();
                let mut out = String::with_capacity(edited.len() + 64);
                for change in TextDiff::from_lines(&original, &normalized).iter_all_changes() {
                    let line = change.value();
                    let crlf = change.old_index().and_then(|i| endings.get(i)).copied().unwrap_or(false);
                    match change.tag() {
                        ChangeTag::Delete => {}
                        _ if crlf && line.ends_with('\n') => {
                            out.push_str(&line[..line.len() - 1]);
                            out.push_str("\r\n");
                        }
                        _ => out.push_str(line),
                    }
                }
                out
            }
        }
    }
}

/// Names from a server must not control a terminal or the layout of a window.
/// Characters that hide or reorder text could disguise a command.
pub fn printable(text: &str) -> String {
    let hides = |c: char| {
        matches!(c, '\u{061C}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
    };
    text.chars().map(|c| if c.is_control() || hides(c) { '\u{FFFD}' } else { c }).collect()
}

pub fn size(bytes: u64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if value < 1024.0 {
            return if unit == "B" { format!("{bytes} B") } else { format!("{value:.1} {unit}") };
        }
        value /= 1024.0;
    }
    format!("{value:.1} TiB")
}

/// Reads a size such as `500`, `1.5 MB` or `2G`; units are multiples of 1024.
pub fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim().replace(',', ".");
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    let power = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 0,
        "k" | "kb" | "kib" => 1,
        "m" | "mb" | "mib" => 2,
        "g" | "gb" | "gib" => 3,
        "t" | "tb" | "tib" => 4,
        _ => return None,
    };
    let bytes = number.parse::<f64>().ok()? * 1024_f64.powi(power);
    (bytes < 9e18).then_some(bytes as u64)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRow {
    pub left: Option<(usize, String)>,
    pub right: Option<(usize, String)>,
    pub changed: bool,
}

/// Aligns two texts for a side-by-side view.
pub fn side_by_side(left: &str, right: &str) -> Vec<DiffRow> {
    let (left, right) = (left.replace("\r\n", "\n"), right.replace("\r\n", "\n"));
    let diff = TextDiff::from_lines(&left, &right);
    let mut rows = Vec::new();
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    let flush = |removed: &mut Vec<_>, added: &mut Vec<_>, rows: &mut Vec<DiffRow>| {
        let n = removed.len().max(added.len());
        let (mut r, mut a) = (removed.drain(..), added.drain(..));
        rows.extend((0..n).map(|_| DiffRow { left: r.next(), right: a.next(), changed: true }));
    };
    for change in diff.iter_all_changes() {
        let line = change.value().trim_end_matches('\n').to_owned();
        let number = |i: Option<usize>| i.unwrap_or(0) + 1;
        match change.tag() {
            ChangeTag::Delete => removed.push((number(change.old_index()), line)),
            ChangeTag::Insert => added.push((number(change.new_index()), line)),
            ChangeTag::Equal => {
                flush(&mut removed, &mut added, &mut rows);
                rows.push(DiffRow {
                    left: Some((number(change.old_index()), line.clone())),
                    right: Some((number(change.new_index()), line)),
                    changed: false,
                });
            }
        }
    }
    flush(&mut removed, &mut added, &mut rows);
    rows
}

/// Differences in the unified format; line endings alone are not shown.
pub fn unified(left: &str, right: &str, left_name: &str, right_name: &str) -> String {
    let (left, right) = (left.replace("\r\n", "\n"), right.replace("\r\n", "\n"));
    TextDiff::from_lines(&left, &right).unified_diff().context_radius(3).header(left_name, right_name).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_one_line_keeps_bom_and_other_endings() {
        let bytes = b"\xEF\xBB\xBFjeden\r\ndwa\ntrzy\r\n";
        let doc = Document::decode(bytes).unwrap();
        assert_eq!((doc.bom, doc.ending), (true, LineEnding::Mixed));
        assert_eq!(doc.encode(&doc.text).unwrap(), bytes);
        let out = doc.encode(&doc.text.replace("dwa", "DWA")).unwrap();
        assert_eq!(out, b"\xEF\xBB\xBFjeden\r\nDWA\ntrzy\r\n");
    }

    #[test]
    fn legacy_encoding_round_trips_and_refuses_loss() {
        let bytes = WINDOWS_1250.encode("zażółć\r\n").0.into_owned();
        let doc = Document::decode(&bytes).unwrap();
        assert_eq!(doc.text, "zażółć\r\n");
        assert_eq!(doc.encode(&doc.text).unwrap(), bytes);
        assert!(doc.encode("日本").is_err());
        assert!(Document::decode(b"\x00\x01").is_none());
        let utf16 = [0xFF, 0xFE, b'a', 0, b'\n', 0];
        let doc = Document::decode(&utf16).unwrap();
        assert_eq!(doc.encode(&doc.text).unwrap(), utf16);
    }

    #[test]
    fn diff_rows_align() {
        let rows = side_by_side("a\nb\nc\n", "a\nX\nY\nc\n");
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1].left.as_ref().unwrap().1, "b");
        assert_eq!(rows[2], DiffRow { left: None, right: Some((3, "Y".into())), changed: true });
        assert!(!rows[3].changed);
    }

    #[test]
    fn sizes_are_read_with_units() {
        assert_eq!(parse_size(" 500 "), Some(500));
        assert_eq!(parse_size("1,5 MB"), Some(1_572_864));
        assert_eq!(parse_size("2G"), Some(2 << 30));
        for bad in ["", "MB", "-1", "1 x", "1.2.3", "99999999999 TB"] {
            assert_eq!(parse_size(bad), None, "{bad}");
        }
    }
}
