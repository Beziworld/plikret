//! Completeness of translation files.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn load(name: &str) -> BTreeMap<String, toml::Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales").join(name);
    let table: toml::Table = std::fs::read_to_string(path).unwrap().parse().unwrap();
    let mut out = BTreeMap::new();
    for (section, texts) in table {
        for (key, value) in texts.as_table().unwrap() {
            out.insert(format!("{section}.{key}"), value.clone());
        }
    }
    out
}

fn forms(value: &toml::Value) -> Vec<(String, String)> {
    match value {
        toml::Value::String(s) => vec![(String::new(), s.clone())],
        other => other.as_table().unwrap().iter().map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned())).collect(),
    }
}

fn placeholders(text: &str) -> BTreeSet<String> {
    text.split('{').skip(1).filter_map(|p| p.split_once('}')).map(|(name, _)| name.to_owned()).collect()
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for item in std::fs::read_dir(dir).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("tests.rs") {
            out.push(path);
        }
    }
}

/// Source code of the program without comments and unit tests.
fn code() -> Vec<(PathBuf, String)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for item in std::fs::read_dir(crates).unwrap() {
        sources(&item.unwrap().path().join("src"), &mut files);
    }
    files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
            let text = text.split("#[cfg(test)]\nmod tests").next().unwrap();
            let text = text.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
            (path, text)
        })
        .collect()
}

#[test]
fn both_languages_have_the_same_texts() {
    let (pl, en) = (load("pl.toml"), load("en.toml"));
    assert_eq!(pl.keys().collect::<Vec<_>>(), en.keys().collect::<Vec<_>>());
    for (key, value) in &pl {
        let expected = placeholders(&forms(value)[0].1);
        for (form, text) in forms(value).iter().chain(&forms(&en[key])) {
            assert_eq!(placeholders(text), expected, "{key} {form}");
            assert!(!text.contains('\u{2014}'), "{key}");
        }
        let names = |v| forms(v).into_iter().map(|f| f.0).filter(|f| !f.is_empty()).collect::<BTreeSet<_>>();
        if !names(value).is_empty() {
            assert_eq!(names(value), ["few", "many", "one"].map(str::to_owned).into(), "{key}");
            assert_eq!(names(&en[key]), ["many", "one"].map(str::to_owned).into(), "{key}");
        }
    }
}

/// Command descriptions are built from command names, so the command line
/// program checks the `help` section itself.
#[test]
fn every_used_key_exists_and_every_key_is_used() {
    let texts = load("pl.toml");
    let mut used = BTreeSet::new();
    let mut missing = Vec::new();
    for (path, code) in code() {
        used.extend(code.split('"').filter(|part| texts.contains_key(*part)).map(str::to_owned));
        for name in ["msg!(\"", "t!(\"", "Message::new(\""] {
            for part in code.replace("format!(", "").split(name).skip(1) {
                let key = part.split('"').next().unwrap();
                if !texts.contains_key(key) {
                    missing.push(format!("{}: {key}", path.display()));
                }
            }
        }
    }
    assert!(missing.is_empty(), "{missing:#?}");
    let unused: Vec<_> = texts.keys().filter(|k| !k.starts_with("help.") && !used.contains(*k)).collect();
    assert!(unused.is_empty(), "{unused:#?}");
}

#[test]
fn source_code_contains_no_polish_texts() {
    let mut found = Vec::new();
    for (path, code) in code() {
        for line in code.lines().filter(|l| l.contains(|c| "ąćęłńóśźżĄĆĘŁŃÓŚŹŻ„”".contains(c))) {
            // Matches the prompt of a server, not a text of the program.
            if !line.contains("text.contains(") {
                found.push(format!("{}: {}", path.display(), line.trim()));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}
