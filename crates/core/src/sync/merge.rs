//! Merging of versions created on different computers.
//!
//! Every item carries a counter for each computer that changed it. A version
//! that includes all changes of another one replaces it. Two versions that do
//! not include each other were created independently and need a decision.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub type Items = BTreeMap<String, Item>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clock(BTreeMap<Uuid, u64>);

impl Clock {
    pub fn advance(&mut self, device: Uuid) {
        let counter = self.0.entry(device).or_default();
        *counter = counter.saturating_add(1);
    }

    /// Changes made by one computer.
    pub fn count(&self, device: Uuid) -> u64 {
        self.0.get(&device).copied().unwrap_or(0)
    }

    pub fn join(&mut self, other: &Self) {
        for (device, counter) in &other.0 {
            let own = self.0.entry(*device).or_default();
            *own = (*own).max(*counter);
        }
    }

    /// `None` means that neither version includes the other.
    pub fn compare(&self, other: &Self) -> Option<Ordering> {
        let covers = |a: &Self, b: &Self| b.0.iter().all(|(d, n)| a.0.get(d).copied().unwrap_or(0) >= *n);
        match (covers(self, other), covers(other, self)) {
            (true, true) => Some(Ordering::Equal),
            (true, false) => Some(Ordering::Greater),
            (false, true) => Some(Ordering::Less),
            (false, false) => None,
        }
    }
}

/// Value of an item; a missing value records its removal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// Properties of the computer that saved the item, never compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<Value>,
    pub clock: Clock,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub key: String,
    pub mine: Item,
    pub theirs: Item,
    pub device: String,
}

/// Merges `theirs` into `mine` and returns items changed on both sides.
///
/// An item in conflict keeps the own version until the user decides.
pub fn merge(mine: &mut Items, theirs: &Items, device: &str) -> Vec<Conflict> {
    let mut conflicts = Vec::new();
    for (key, other) in theirs {
        let Some(own) = mine.get_mut(key) else {
            mine.insert(key.clone(), other.clone());
            continue;
        };
        match own.clock.compare(&other.clock) {
            Some(Ordering::Less) => *own = other.clone(),
            // The same version may be written differently by another release.
            Some(Ordering::Greater | Ordering::Equal) => {}
            _ if own.value == other.value => own.clock.join(&other.clock),
            _ => conflicts.push(Conflict {
                key: key.clone(),
                mine: own.clone(),
                theirs: other.clone(),
                device: device.to_owned(),
            }),
        }
    }
    conflicts
}

/// Result of a decision, newer than both versions it replaces.
pub fn settle(conflict: &Conflict, take_theirs: bool, device: Uuid) -> Item {
    let (chosen, other) =
        if take_theirs { (&conflict.theirs, &conflict.mine) } else { (&conflict.mine, &conflict.theirs) };
    let mut item = chosen.clone();
    item.clock.join(&other.clock);
    item.clock.advance(device);
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(value: Option<&str>, changes: &[(Uuid, u64)]) -> Item {
        Item { value: value.map(Into::into), local: None, clock: Clock(changes.iter().copied().collect()) }
    }

    fn one(item: Item) -> Items {
        [("k".to_owned(), item)].into()
    }

    #[test]
    fn newer_versions_and_removals_replace_older_ones() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let old = one(item(Some("x"), &[(a, 1)]));
        for newer in [item(Some("y"), &[(a, 1), (b, 1)]), item(None, &[(a, 2)])] {
            let mut mine = old.clone();
            assert!(merge(&mut mine, &one(newer.clone()), "b").is_empty());
            assert_eq!(mine["k"], newer);
            // An old file that arrives late changes nothing.
            assert!(merge(&mut mine, &old, "b").is_empty());
            assert_eq!(mine["k"], newer);
        }
    }

    #[test]
    fn independent_changes_wait_for_a_decision_that_ends_the_conflict() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let mut mine = one(item(Some("a"), &[(a, 2)]));
        let theirs = one(item(None, &[(a, 1), (b, 1)]));
        let conflicts = merge(&mut mine, &theirs, "b");
        assert_eq!(conflicts.len(), 1);
        assert_eq!(mine["k"].value, Some("a".into()), "nothing is lost before the decision");
        for take_theirs in [false, true] {
            let settled = one(settle(&conflicts[0], take_theirs, a));
            let mut other = theirs.clone();
            assert!(merge(&mut other, &settled, "a").is_empty());
            assert_eq!(other, settled);
        }
    }

    #[test]
    fn the_same_change_on_both_sides_is_no_conflict() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let (mut x, mut y) = (one(item(Some("v"), &[(a, 1)])), one(item(Some("v"), &[(b, 1)])));
        let (before_x, before_y) = (x.clone(), y.clone());
        assert!(merge(&mut x, &before_y, "").is_empty() && merge(&mut y, &before_x, "").is_empty());
        assert_eq!(x, y);
    }
}
