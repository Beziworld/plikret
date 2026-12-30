//! Differences between the directories shown in both panels.

use std::collections::HashMap;

use chrono::Timelike;
use plikret_core::model::{Entry, EntryKind};
use plikret_core::t;

use crate::icons::Icon;
use crate::theme::Palette;

/// State of an entry in relation to the entry of the same name in the other
/// panel. It comes only from the listings, so it never claims equal content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    OnlyHere,
    Newer,
    Older,
    /// Different sizes without comparable times.
    Different,
    /// Different kinds, for example a file and a directory.
    Kind,
    /// Directories are not compared inside.
    Both,
    Same,
}

impl State {
    pub fn label(self) -> String {
        match self {
            Self::OnlyHere => t!("app.state_only"),
            Self::Newer => t!("app.state_newer"),
            Self::Older => t!("app.state_older"),
            Self::Different => t!("app.state_different"),
            Self::Kind => t!("app.state_kind"),
            Self::Both => t!("app.state_both"),
            Self::Same => t!("app.state_same"),
        }
    }

    pub fn hint(self) -> String {
        match self {
            Self::OnlyHere => t!("app.state_only_hint"),
            Self::Newer => t!("app.state_newer_hint"),
            Self::Older => t!("app.state_older_hint"),
            Self::Different => t!("app.state_different_hint"),
            Self::Kind => t!("app.state_kind_hint"),
            Self::Both => t!("app.state_both_hint"),
            Self::Same => t!("app.state_same_hint"),
        }
    }

    pub fn look(self, p: &Palette) -> (Icon, eframe::egui::Color32) {
        match self {
            Self::OnlyHere => (Icon::CirclePlus, p.accent),
            Self::Newer => (Icon::CircleArrowUp, p.info),
            Self::Older => (Icon::Clock3, p.muted),
            Self::Different | Self::Kind => (Icon::TriangleAlert, p.warn),
            Self::Both => (Icon::CircleDashed, p.faint),
            Self::Same => (Icon::CircleCheck, p.faint),
        }
    }

    pub fn differs(self) -> bool {
        !matches!(self, Self::Both | Self::Same)
    }
}

/// States of all `here` entries, in the same order.
pub fn states(here: &[Entry], there: &[Entry]) -> Vec<State> {
    let there: HashMap<&str, &Entry> = there.iter().map(|e| (e.name.as_str(), e)).collect();
    here.iter().map(|e| there.get(e.name.as_str()).map_or(State::OnlyHere, |other| state(e, other))).collect()
}

fn state(a: &Entry, b: &Entry) -> State {
    if a.kind != b.kind {
        return State::Kind;
    }
    if a.kind != EntryKind::File {
        return State::Both;
    }
    let (Some(x), Some(y)) = (a.modified, b.modified) else {
        return if a.size == b.size { State::Same } else { State::Different };
    };
    // Some servers report whole minutes, others round to two seconds.
    let tolerance = if x.second() == 0 || y.second() == 0 { 60 } else { 2 };
    let distance = (x - y).num_seconds();
    match distance {
        d if d.abs() < tolerance && a.size == b.size => State::Same,
        d if d.abs() < tolerance => State::Different,
        d if d > 0 => State::Newer,
        _ => State::Older,
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};

    use super::*;

    fn entry(name: &str, kind: EntryKind, size: u64, time: Option<i64>) -> Entry {
        let modified = time.and_then(|t| DateTime::<Utc>::from_timestamp(t, 0));
        Entry { name: name.into(), kind, size, modified, mode: None, version: None }
    }

    #[test]
    fn listings_are_compared_without_overstating() {
        let file = |name, size, time| entry(name, EntryKind::File, size, time);
        let start = 1_700_000_007;
        let here = [
            file("same", 5, Some(start)),
            file("newer", 5, Some(start + 100)),
            file("older", 5, Some(start)),
            file("size", 6, Some(start)),
            file("untimed", 5, None),
            file("alone", 5, None),
            file("kind", 5, None),
            entry("dir", EntryKind::Dir, 0, None),
        ];
        let there = [
            file("same", 5, Some(start + 1)),
            file("newer", 5, Some(start)),
            file("older", 5, Some(start + 100)),
            file("size", 5, Some(start)),
            file("untimed", 7, None),
            entry("kind", EntryKind::Dir, 0, None),
            entry("dir", EntryKind::Dir, 0, Some(start)),
        ];
        use State::{Both, Different, Kind, Newer, Older, OnlyHere, Same};
        assert_eq!(states(&here, &there), [Same, Newer, Older, Different, Different, OnlyHere, Kind, Both]);
    }

    #[test]
    fn whole_minutes_are_not_a_difference() {
        let minute = 1_700_000_040;
        let a = [entry("a", EntryKind::File, 5, Some(minute + 33))];
        let b = [entry("a", EntryKind::File, 5, Some(minute))];
        assert_eq!(states(&a, &b), [State::Same]);
    }
}
