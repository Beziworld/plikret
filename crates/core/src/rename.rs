//! Batch renaming with a preview identical to the execution.

use std::collections::{BTreeMap, BTreeSet};

use regex::RegexBuilder;
use serde::{Deserialize, Serialize};

use crate::{Error, Result, path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum Step {
    Prefix {
        text: String,
    },
    /// Inserted before the extension.
    Suffix {
        text: String,
    },
    Replace {
        find: String,
        with: String,
    },
    /// Supports capture groups as `$1` or `${name}`.
    Regex {
        pattern: String,
        with: String,
    },
    /// Appends a counter before the extension.
    Counter {
        start: u32,
        step: u32,
        width: u8,
    },
}

/// Computes new names for `names`; the order defines the counter.
pub fn preview(names: &[String], steps: &[Step]) -> Result<Vec<(String, String)>> {
    let mut current: Vec<String> = names.to_vec();
    for step in steps {
        let regex = match step {
            Step::Regex { pattern, .. } => Some(
                RegexBuilder::new(pattern)
                    .size_limit(1 << 20)
                    .build()
                    .map_err(|e| Error::invalid(msg!("rename.bad_pattern", error = e)))?,
            ),
            _ => None,
        };
        for (i, name) in current.iter_mut().enumerate() {
            let (stem, ext) = split(name);
            *name = match step {
                Step::Prefix { text } => format!("{text}{name}"),
                Step::Suffix { text } => format!("{stem}{text}{ext}"),
                Step::Replace { find, .. } if find.is_empty() => continue,
                Step::Replace { find, with } => name.replace(find.as_str(), with),
                Step::Regex { with, .. } => match &regex {
                    Some(r) => r.replace_all(name, with.as_str()).into_owned(),
                    None => continue,
                },
                Step::Counter { start, step, width } => {
                    let n = u64::from(*start) + i as u64 * u64::from(*step);
                    format!("{stem}{n:0w$}{ext}", w = usize::from(*width))
                }
            };
        }
    }
    Ok(names.iter().cloned().zip(current).collect())
}

fn split(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

/// Orders renames so that no existing file is overwritten.
///
/// `existing` lists all names in the directory. Cycles such as swapping two
/// names go through a temporary name.
pub fn schedule(pairs: &[(String, String)], existing: &BTreeSet<String>) -> Result<Vec<(String, String)>> {
    let mut pending: BTreeMap<String, String> =
        pairs.iter().filter(|(a, b)| a != b).map(|(a, b)| (a.clone(), b.clone())).collect();
    let mut targets = BTreeSet::new();
    for (_, to) in pairs {
        path::check_name(to)?;
        if !targets.insert(to.to_lowercase()) {
            return Err(Error::Conflict(msg!("rename.duplicate", name = to)));
        }
    }
    let mut occupied = existing.clone();
    for to in pending.values() {
        if occupied.contains(to) && !pending.contains_key(to) {
            return Err(Error::Conflict(msg!("rename.taken", name = to)));
        }
    }
    let mut order = Vec::new();
    while !pending.is_empty() {
        let free = pending.iter().find(|(_, to)| !occupied.contains(*to)).map(|(a, b)| (a.clone(), b.clone()));
        let (from, to) = match free {
            Some(pair) => {
                pending.remove(&pair.0);
                pair
            }
            None => {
                // Only cycles remain, so one element steps aside.
                let (from, to) = pending.pop_first().ok_or_else(|| Error::invalid(msg!("rename.empty")))?;
                let aside = format!(".plikret-{}", uuid::Uuid::new_v4().simple());
                pending.insert(aside.clone(), to);
                (from, aside)
            }
        };
        occupied.remove(&from);
        occupied.insert(to.clone());
        order.push((from, to));
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }
    fn apply(mut state: BTreeMap<String, String>, order: &[(String, String)]) -> BTreeMap<String, String> {
        for (a, b) in order {
            let v = state.remove(a).unwrap();
            assert!(state.insert(b.clone(), v).is_none(), "overwrote {b}");
        }
        state
    }

    #[test]
    fn steps_combine_in_order() {
        let steps = [
            Step::Regex { pattern: r"^IMG_(\d+)".into(), with: "foto-$1".into() },
            Step::Suffix { text: "_".into() },
            Step::Counter { start: 1, step: 2, width: 3 },
        ];
        let out = preview(&names(&["IMG_7.jpg", "IMG_8.jpg", ".env"]), &steps).unwrap();
        assert_eq!(
            out.iter().map(|p| p.1.as_str()).collect::<Vec<_>>(),
            ["foto-7_001.jpg", "foto-8_003.jpg", ".env_005"]
        );
        assert!(preview(&names(&["a"]), &[Step::Regex { pattern: "(".into(), with: String::new() }]).is_err());
    }

    #[test]
    fn swap_and_chain_do_not_overwrite() {
        let state: BTreeMap<_, _> = ["a", "b", "c"].iter().map(|n| ((*n).to_owned(), format!("treść {n}"))).collect();
        let existing = state.keys().cloned().collect();
        let pairs = vec![("a".into(), "b".into()), ("b".into(), "a".into()), ("c".into(), "d".into())];
        let end = apply(state, &schedule(&pairs, &existing).unwrap());
        assert_eq!((end["b"].as_str(), end["a"].as_str(), end["d"].as_str()), ("treść a", "treść b", "treść c"));
    }

    #[test]
    fn collisions_block_everything() {
        let existing: BTreeSet<_> = names(&["a", "b", "x"]).into_iter().collect();
        assert!(schedule(&[("a".into(), "z".into()), ("b".into(), "z".into())], &existing).is_err());
        assert!(schedule(&[("a".into(), "x".into())], &existing).is_err());
        assert!(schedule(&[("a".into(), "b/c".into())], &existing).is_err());
    }
}
