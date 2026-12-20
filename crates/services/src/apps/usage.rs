// SPDX-License-Identifier: GPL-3.0-or-later

//! How much each application is used.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::desktop_entry::bare_id;

/// How long it takes an application's use to count for half as much.
const HALF_LIFE: i64 = 7 * 24 * 60 * 60;
/// How many applications' use is remembered: the least used go first.
const KEPT: usize = 100;

/// How much an application has been used lately: a count that halves
/// every [`HALF_LIFE`] after `last`, when one was last added to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Used {
    pub score: f64,
    /// Seconds since the epoch.
    pub last: i64,
}

impl Used {
    /// What the score has come down to by `now`.
    fn at(self, now: i64) -> f64 {
        let age = (now - self.last).max(0) as f64;
        self.score * 0.5_f64.powf(age / HALF_LIFE as f64)
    }
}

/// How much each application has been used: for the quick search's row of
/// recent applications, and to order equally good matches of a search, as
/// GNOME's `ShellAppUsage` does with the time each has had the focus.
/// Here a use is a start or a switch to it from the shell.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Usage(pub BTreeMap<String, Used>);

impl Usage {
    /// Counts a use of the application `id` at `now`.
    pub fn note(&mut self, id: &str, now: i64) {
        let id = bare_id(id);
        let used = self.0.get(id).copied().unwrap_or_default();
        self.0.insert(
            id.to_owned(),
            Used {
                score: used.at(now) + 1.0,
                last: now.max(used.last),
            },
        );
        if self.0.len() > KEPT {
            let ranked = self.ranked(now);
            let gone: Vec<String> = ranked[KEPT..].iter().map(|&id| id.to_owned()).collect();
            for id in gone {
                self.0.remove(&id);
            }
        }
    }

    /// The score of the application `id` at `now`; 0 if it was never used.
    pub fn score(&self, id: &str, now: i64) -> f64 {
        self.0.get(bare_id(id)).map_or(0.0, |used| used.at(now))
    }

    /// Every application that was used, most used lately first; of two
    /// alike, the one used last.
    pub fn ranked(&self, now: i64) -> Vec<&str> {
        let mut ranked: Vec<(&str, f64, i64)> = self
            .0
            .iter()
            .map(|(id, used)| (id.as_str(), used.at(now), used.last))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.cmp(&a.2)));
        ranked.into_iter().map(|(id, _, _)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{names, sample};
    use super::*;

    #[test]
    fn use_fades_and_what_was_used_lately_is_recent() {
        const DAY: i64 = 24 * 60 * 60;
        let state = sample();
        let mut usage = Usage::default();
        let now = 1_000 * DAY;
        // Used often long ago, against once yesterday.
        for _ in 0..4 {
            usage.note("org.kicad.pcbcalculator.desktop", now - 30 * DAY);
        }
        usage.note("org.gnome.TextEditor", now - DAY);
        assert!(usage.score("org.kicad.pcbcalculator", now) < 0.3);
        assert!(usage.score("org.gnome.TextEditor", now) > 0.85);
        usage.note("org.example.NotInstalled", now);
        assert_eq!(
            names(state.recent(&usage, now, 5)),
            ["Text Editor", "KiCad PCB Calculator"]
        );
        assert_eq!(names(state.recent(&usage, now, 1)), ["Text Editor"]);
    }

    #[test]
    fn only_so_many_applications_are_remembered() {
        let mut usage = Usage::default();
        for number in 0..(KEPT as i64 + 5) {
            usage.note(&format!("app-{number}"), number * 60);
        }
        assert_eq!(usage.0.len(), KEPT);
        assert!(!usage.0.contains_key("app-0"), "the least used went");
        assert!(usage.0.contains_key(&format!("app-{}", KEPT + 4)));
    }
}
