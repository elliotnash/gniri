// SPDX-License-Identifier: GPL-3.0-or-later

//! Which applications' indicators are on the bar and which in the overflow
//! menu.

use serde::{Deserialize, Serialize};

/// Where the user put applications' indicators by dragging them: on the
/// bar or in the overflow menu, each in order. By the applications' ids
/// (desktop entry ids where they have one). Kept in the state file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Arrangement {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bar: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overflow: Vec<String>,
}

/// Where the indicators that show go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Placed {
    pub bar: Vec<String>,
    pub overflow: Vec<String>,
}

impl Arrangement {
    pub fn is_empty(&self) -> bool {
        self.bar.is_empty() && self.overflow.is_empty()
    }

    /// Places the indicators of `shown` (applications' ids, in the order
    /// their indicators came), at most `room` of them on the bar. Those
    /// that were dragged somewhere go there, in their order; the others
    /// fill the bar and then the overflow. Where more were put on the bar
    /// than it has room for, the last of them overflow first.
    pub fn place(&self, shown: &[String], room: usize) -> Placed {
        let mut bar: Vec<String> = self
            .bar
            .iter()
            .filter(|app| shown.contains(app))
            .cloned()
            .collect();
        let mut overflow: Vec<String> = self
            .overflow
            .iter()
            .filter(|app| shown.contains(app) && !bar.contains(app))
            .cloned()
            .collect();
        for app in shown {
            if bar.contains(app) || overflow.contains(app) {
                continue;
            }
            if bar.len() < room {
                bar.push(app.clone());
            } else {
                overflow.push(app.clone());
            }
        }
        if bar.len() > room {
            let extra = bar.split_off(room);
            overflow.splice(0..0, extra);
        }
        Placed { bar, overflow }
    }

    /// The arrangement once `app`, which shows where `placed` says, is
    /// dragged to `index` among those of the bar (`to_bar`) or of the
    /// overflow. A bar that has no more room sends its last other
    /// indicator to the head of the overflow. Applications that are not
    /// showing keep their places for when they are back.
    pub fn moved(
        &self,
        placed: &Placed,
        app: &str,
        to_bar: bool,
        index: usize,
        room: usize,
    ) -> Arrangement {
        let mut bar = placed.bar.clone();
        let mut overflow = placed.overflow.clone();
        bar.retain(|other| other != app);
        overflow.retain(|other| other != app);
        if to_bar && room > 0 {
            bar.insert(index.min(bar.len()), app.to_owned());
            if bar.len() > room
                && let Some(last) = bar.iter().rposition(|other| other != app)
            {
                let bumped = bar.remove(last);
                overflow.insert(0, bumped);
            }
        } else {
            let index = if to_bar { 0 } else { index };
            overflow.insert(index.min(overflow.len()), app.to_owned());
        }
        let showing =
            |other: &String| placed.bar.contains(other) || placed.overflow.contains(other);
        let keep = |old: &[String], new: &mut Vec<String>| {
            for (position, other) in old.iter().enumerate() {
                if !showing(other) && other != app && !new.contains(other) {
                    new.insert(position.min(new.len()), other.clone());
                }
            }
        };
        keep(&self.bar, &mut bar);
        keep(&self.overflow, &mut overflow);
        Arrangement { bar, overflow }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn indicators_fill_the_bar_then_overflow() {
        let arrangement = Arrangement::default();
        let placed = arrangement.place(&ids(&["a", "b", "c"]), 2);
        assert_eq!(placed.bar, ["a", "b"]);
        assert_eq!(placed.overflow, ["c"]);
        let none = arrangement.place(&ids(&["a"]), 0);
        assert!(none.bar.is_empty());
        assert_eq!(none.overflow, ["a"]);
    }

    #[test]
    fn dragged_indicators_keep_their_places() {
        let arrangement = Arrangement {
            bar: ids(&["c", "gone"]),
            overflow: ids(&["a"]),
        };
        let placed = arrangement.place(&ids(&["a", "b", "c", "d"]), 2);
        assert_eq!(placed.bar, ["c", "b"], "a was put in the overflow");
        assert_eq!(placed.overflow, ["a", "d"]);
        // Less room than was arranged for: the last ones overflow first.
        let crowded = Arrangement {
            bar: ids(&["a", "b", "c"]),
            overflow: Vec::new(),
        };
        let placed = crowded.place(&ids(&["a", "b", "c"]), 2);
        assert_eq!(placed.bar, ["a", "b"]);
        assert_eq!(placed.overflow, ["c"]);
    }

    #[test]
    fn a_drag_onto_a_full_bar_sends_its_last_one_to_the_overflow() {
        let arrangement = Arrangement::default();
        let placed = arrangement.place(&ids(&["a", "b", "c"]), 2);
        let moved = arrangement.moved(&placed, "c", true, 0, 2);
        assert_eq!(moved.bar, ["c", "a"]);
        assert_eq!(moved.overflow, ["b"]);
        assert_eq!(moved.place(&ids(&["a", "b", "c"]), 2).bar, ["c", "a"]);

        // Dropped at the end of a full bar it still stays.
        let moved = arrangement.moved(&placed, "c", true, 2, 2);
        assert_eq!(moved.bar, ["a", "c"]);
        assert_eq!(moved.overflow, ["b"]);

        // Into the overflow, and along the bar.
        let moved = arrangement.moved(&placed, "a", false, 1, 2);
        assert_eq!(moved.bar, ["b"]);
        assert_eq!(moved.overflow, ["c", "a"]);
        let moved = arrangement.moved(&placed, "b", true, 0, 2);
        assert_eq!(moved.bar, ["b", "a"]);

        // A bar without room takes nothing.
        let none = arrangement.place(&ids(&["a"]), 0);
        let moved = arrangement.moved(&none, "a", true, 0, 0);
        assert!(moved.bar.is_empty());
        assert_eq!(moved.overflow, ["a"]);
    }

    #[test]
    fn a_drag_keeps_the_places_of_what_is_not_showing() {
        let arrangement = Arrangement {
            bar: ids(&["away", "a"]),
            overflow: ids(&["b", "elsewhere"]),
        };
        let placed = arrangement.place(&ids(&["a", "b"]), 3);
        assert_eq!(placed.bar, ["a"]);
        let moved = arrangement.moved(&placed, "b", true, 1, 3);
        assert_eq!(moved.bar, ["away", "a", "b"]);
        assert_eq!(moved.overflow, ["elsewhere"]);
    }
}
