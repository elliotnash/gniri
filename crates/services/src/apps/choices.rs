// SPDX-License-Identifier: GPL-3.0-or-later

//! Which applications were opened from a search, by what was typed: the
//! next search for the same puts them first.
//!
//! GNOME Shell keeps nothing like it. A choice is counted as
//! [`Usage`] counts a use, so another application takes the first place
//! once it has been chosen more, and what was chosen long ago counts for
//! little. It counts for what was typed on the way to it and for what is
//! typed on from it, too, if nothing was chosen for exactly that: the
//! order stays as it is while the same words are typed.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::search::Rank;
use super::{App, Usage, terms};

/// How many texts are remembered: the one longest unused goes first.
const TEXTS_KEPT: usize = 200;

/// What was chosen for each text that was searched for. The texts are the
/// terms of the search with a space between them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Choices(pub BTreeMap<String, Usage>);

/// How much an application was chosen for a search.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Chosen {
    /// For exactly what is typed.
    exactly: f64,
    /// For the beginnings of it, and for what it is the beginning of.
    nearly: f64,
}

impl Chosen {
    /// The most chosen first. One chosen for exactly what is typed comes
    /// before any that was not.
    pub(super) fn order(&self, other: &Self) -> Ordering {
        other
            .exactly
            .total_cmp(&self.exactly)
            .then_with(|| other.nearly.total_cmp(&self.nearly))
    }
}

impl Choices {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Counts that the application `id` was chosen at `now` with `query`
    /// typed.
    pub fn note(&mut self, query: &str, id: &str, now: i64) {
        let text = terms(query).join(" ");
        if text.is_empty() {
            return;
        }
        self.0.entry(text).or_default().note(id, now);
        while self.0.len() > TEXTS_KEPT {
            let last_used = |usage: &Usage| usage.0.values().map(|used| used.last).max();
            let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, usage)| last_used(usage))
                .map(|(text, _)| text.clone())
            else {
                return;
            };
            self.0.remove(&oldest);
        }
    }

    /// How much `app`, which matches `searched` as `rank` says, was chosen
    /// for it.
    pub(super) fn score(&self, app: &App, searched: &[String], rank: Rank, now: i64) -> Chosen {
        let typed = searched.join(" ");
        let mut chosen = Chosen::default();
        for (text, usage) in &self.0 {
            let score = usage.score(&app.id, now);
            if score == 0.0 {
                continue;
            }
            if *text == typed {
                chosen.exactly = score;
            } else if text.starts_with(&typed)
                // Typing on may have left what it was chosen for behind:
                // the one whose name starts with "c" is not what "calc"
                // is for, if that is only in its comment.
                || (typed.starts_with(text.as_str())
                    && app.rank(&terms(text)).is_some_and(|then| rank <= then))
            {
                chosen.nearly += score;
            }
        }
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{names, sample};
    use super::super::{Habits, State};
    use super::*;

    const DAY: i64 = 24 * 60 * 60;
    const NOW: i64 = 1_000 * DAY;
    const CALCULATOR: &str = "org.gnome.Calculator";
    const PCB: &str = "org.kicad.pcbcalculator";
    const EDITOR: &str = "org.gnome.TextEditor";

    fn search<'a>(state: &'a State, choices: &Choices, query: &str) -> Vec<&'a str> {
        names(state.search(
            &terms(query),
            Habits {
                usage: &Usage::default(),
                choices,
                now: NOW,
            },
        ))
    }

    #[test]
    fn what_was_chosen_is_first_the_next_time() {
        let state = sample();
        let mut choices = Choices::default();
        assert_eq!(
            search(&state, &choices, "calc"),
            ["Calculator", "KiCad PCB Calculator", "Text Editor"]
        );
        // Even before a better match.
        choices.note("Calc ", "org.gnome.TextEditor.desktop", NOW);
        assert_eq!(
            search(&state, &choices, "calc"),
            ["Text Editor", "Calculator", "KiCad PCB Calculator"]
        );
        // It still has to be a match.
        assert_eq!(search(&state, &choices, "calculation"), ["Calculator"]);
        assert_eq!(search(&state, &choices, "zen"), ["Zen Browser"]);
    }

    #[test]
    fn another_is_first_once_it_was_chosen_more() {
        let state = sample();
        let first = |choices: &Choices| search(&state, choices, "calc")[0].to_owned();
        let mut choices = Choices::default();
        for _ in 0..3 {
            choices.note("calc", CALCULATOR, NOW - DAY);
        }
        choices.note("calc", PCB, NOW);
        choices.note("calc", PCB, NOW);
        assert_eq!(first(&choices), "Calculator");
        choices.note("calc", PCB, NOW);
        assert_eq!(first(&choices), "KiCad PCB Calculator");

        // What was chosen a month ago counts for little.
        let mut choices = Choices::default();
        for _ in 0..10 {
            choices.note("calc", CALCULATOR, NOW - 30 * DAY);
        }
        assert_eq!(first(&choices), "Calculator");
        choices.note("calc", PCB, NOW);
        assert_eq!(first(&choices), "KiCad PCB Calculator");
    }

    #[test]
    fn it_counts_for_less_and_for_more_of_the_same_text() {
        let state = sample();
        let mut choices = Choices::default();
        choices.note("calc", PCB, NOW);
        for query in ["c", "cal", "calc", "calcu"] {
            assert_eq!(
                search(&state, &choices, query)[0],
                "KiCad PCB Calculator",
                "{query}"
            );
        }
        // Not for another text.
        assert_eq!(search(&state, &choices, "alc")[0], "Calculator");

        // What was chosen for exactly this is before it, however often the
        // other was.
        for _ in 0..5 {
            choices.note("calc", PCB, NOW);
        }
        choices.note("ca", CALCULATOR, NOW);
        assert_eq!(search(&state, &choices, "ca")[0], "Calculator");
        assert_eq!(search(&state, &choices, "calc")[0], "KiCad PCB Calculator");
    }

    #[test]
    fn typing_on_to_a_worse_match_leaves_it_behind() {
        let state = sample();
        let mut choices = Choices::default();
        // "e" starts a word of its name, and "edit" does, but "calc" is
        // only in its comment.
        choices.note("e", EDITOR, NOW);
        assert_eq!(search(&state, &choices, "edit"), ["Text Editor"]);
        let editor = state.app(EDITOR).unwrap();
        let rank = |query: &str| editor.rank(&terms(query)).unwrap();
        let nearly = |query: &str| {
            choices
                .score(editor, &terms(query), rank(query), NOW)
                .nearly
        };
        assert!(nearly("edit") > 0.0);
        assert!(nearly("e calc") == 0.0);
    }

    #[test]
    fn nothing_typed_is_nothing_to_remember() {
        let mut choices = Choices::default();
        choices.note("", PCB, NOW);
        choices.note(" - ", PCB, NOW);
        assert!(choices.is_empty());
    }

    #[test]
    fn only_so_many_texts_are_remembered() {
        let mut choices = Choices::default();
        for _ in 0..9 {
            choices.note("text 0", PCB, 0);
        }
        for number in 1..=TEXTS_KEPT as i64 {
            choices.note(&format!("text {number}"), PCB, number * 60);
        }
        assert_eq!(choices.0.len(), TEXTS_KEPT);
        assert!(!choices.0.contains_key("text 0"), "the oldest went");
        assert!(choices.0.contains_key(&format!("text {TEXTS_KEPT}")));
    }
}
