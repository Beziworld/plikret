//! Path handling for remote roots.
//!
//! Remote paths always use `/`. Names received from a server are untrusted, so
//! every join validates them before they may reach the local file system.

use crate::{Error, Result};

/// Normalises an absolute remote path without leaving the root directory.
pub fn normalize(path: &str) -> Result<String> {
    if path.contains(['\0', '\r', '\n']) {
        return Err(Error::invalid(msg!("path.bad_characters")));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or_else(|| Error::Protected(msg!("path.outside", path)))?;
            }
            name => parts.push(name),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

/// Joins a relative path to `root` and guarantees that the result stays inside.
///
/// A root on a Windows drive (`C:/dir`) or network share (`//server/share`)
/// keeps its form.
pub fn join(root: &str, relative: &str) -> Result<String> {
    if relative.split('/').any(|p| p == "..") {
        return Err(Error::Protected(msg!("path.outside", path = relative)));
    }
    let path = normalize(&format!("{root}/{relative}"))?;
    Ok(match root.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => {
            let path = path.trim_start_matches('/');
            if path.len() == 2 { format!("{path}/") } else { path.to_owned() }
        }
        [b'/', b'/', next, ..] if *next != b'/' => format!("/{path}"),
        _ => path,
    })
}

/// Returns the path relative to `root`, or `None` when it lies outside.
pub fn relative<'a>(root: &str, path: &'a str) -> Option<&'a str> {
    let root = root.trim_end_matches('/');
    match path.strip_prefix(root)? {
        "" => Some(""),
        rest => rest.strip_prefix('/'),
    }
}

pub fn parent(path: &str) -> &str {
    match path.trim_end_matches('/').rfind('/') {
        None | Some(0) => "/",
        Some(i) => &path[..i],
    }
}

pub fn file_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// Compares a name with a pattern, ignoring case.
///
/// `*` stands for any characters. A pattern without it matches a part of the name.
pub fn name_matches(pattern: &str, name: &str) -> bool {
    let (pattern, name) = (pattern.to_lowercase(), name.to_lowercase());
    let Some((first, rest)) = pattern.split_once('*') else { return name.contains(&pattern) };
    let Some(mut left) = name.strip_prefix(first) else { return false };
    let mut parts: Vec<_> = rest.split('*').collect();
    let last = parts.pop().unwrap_or_default();
    for part in parts {
        let Some(i) = left.find(part) else { return false };
        left = &left[i + part.len()..];
    }
    left.ends_with(last)
}

/// Rejects names that are not a single safe path component.
pub fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0', '\r', '\n']) {
        return Err(Error::Protected(msg!("path.bad_name", name = format!("{name:?}"))));
    }
    Ok(())
}

/// Checks whether a name can be created on Windows without being altered.
///
/// Characters such as `:` address alternate data streams, trailing dots are
/// silently removed and device names open hardware instead of a file.
pub fn check_windows_name(name: &str) -> Result<()> {
    check_name(name)?;
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit()));
    if device
        || name.ends_with(['.', ' '])
        || name.contains(['<', '>', ':', '"', '\\', '|', '?', '*'])
        || name.contains(char::is_control)
    {
        return Err(Error::Protected(msg!("path.bad_windows_name", name = format!("{name:?}"))));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_patterns() {
        for (pattern, name, expected) in [
            ("*.php", "Index.PHP", true),
            ("index", "my-index.html", true),
            ("a*b*c", "a1b2c", true),
            ("a*b*c", "a1c", false),
            ("ab*b", "ab", false),
            ("*.php", "index.php.bak", false),
        ] {
            assert_eq!(name_matches(pattern, name), expected, "{pattern} {name}");
        }
    }

    #[test]
    fn keeps_paths_inside_the_root() {
        assert_eq!(normalize("/srv//sklep/./a/../b/").unwrap(), "/srv/sklep/b");
        assert!(normalize("/../etc/passwd").is_err());
        assert!(join("/srv/sklep", "a/../../x").is_err());
        assert_eq!(join("/", "a b/ż").unwrap(), "/a b/ż");
        assert_eq!(join("C:/", "").unwrap(), "C:/");
        assert_eq!(join("C:/a", "b").unwrap(), "C:/a/b");
        assert_eq!(join("//nas/dane", "b").unwrap(), "//nas/dane/b");
        assert!(join("C:/a", "../b").is_err());
        assert_eq!(relative("/srv/sklep", "/srv/sklep2/a"), None);
        assert_eq!(relative("/", "/a"), Some("a"));
        assert_eq!(parent("/a"), "/");
        assert_eq!(parent("/a/b"), "/a");
    }

    #[test]
    fn rejects_names_windows_would_reinterpret() {
        for name in ["a:b", "NUL", "com1.txt", "koniec.", "x\\y", "..", ""] {
            assert!(check_windows_name(name).is_err(), "{name}");
        }
        for name in [".env", "zdjęcie (1).webp", "console.log", "COM10"] {
            assert!(check_windows_name(name).is_ok(), "{name}");
        }
    }
}
