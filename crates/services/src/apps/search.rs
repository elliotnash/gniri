// SPDX-License-Identifier: GPL-3.0-or-later

//! Finding applications by what is typed.

use super::choices::Chosen;
use super::{App, Choices, State, Usage};

/// Where in an entry a search term was found, best first
/// (`desktop_key_match_category` in GIO's gdesktopappinfo.c).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Field {
    Name,
    Exec,
    Keywords,
    GenericName,
    Comment,
}

/// How well an application matches a search: how its worst term matched.
/// A term at the start of a word beats one inside a word, whatever the
/// field (GIO 2.80's match types).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Rank {
    inside_a_word: bool,
    field: Field,
}

/// The lower-case words of `text`, which are runs of letters and digits.
pub fn terms(text: &str) -> Vec<String> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

impl App {
    /// The words a search looks at, with where each is from.
    fn index(&self) -> Vec<(Field, String)> {
        fn add(index: &mut Vec<(Field, String)>, field: Field, text: &str) {
            index.extend(terms(text).into_iter().map(|word| (field, word)));
        }
        let mut index = Vec::new();
        add(&mut index, Field::Name, &self.name);
        if let Some(english_name) = &self.english_name {
            add(&mut index, Field::Name, english_name);
        }
        if let Some(program) = self.program() {
            // The program's name counts as one word, dashes and all.
            index.push((Field::Exec, program.to_lowercase()));
        }
        for keyword in &self.keywords {
            add(&mut index, Field::Keywords, keyword);
        }
        if let Some(generic_name) = &self.generic_name {
            add(&mut index, Field::GenericName, generic_name);
        }
        if let Some(comment) = &self.comment {
            add(&mut index, Field::Comment, comment);
        }
        index
    }

    /// How well the application matches every one of `terms`, or `None` if
    /// one of them is nowhere in it.
    pub(super) fn rank(&self, terms: &[String]) -> Option<Rank> {
        let index = self.index();
        let mut worst = None;
        for term in terms {
            let best = index
                .iter()
                .filter_map(|(field, word)| {
                    let inside_a_word = if word.starts_with(term.as_str()) {
                        false
                    } else if word.contains(term.as_str()) {
                        true
                    } else {
                        return None;
                    };
                    Some(Rank {
                        inside_a_word,
                        field: *field,
                    })
                })
                .min()?;
            worst = worst.max(Some(best));
        }
        worst
    }
}

/// What the order of a search's applications goes by, beside how well each
/// matches.
#[derive(Clone, Copy)]
pub struct Habits<'a> {
    pub usage: &'a Usage,
    pub choices: &'a Choices,
    /// Now, in seconds since the epoch.
    pub now: i64,
}

impl State {
    /// The applications matching every one of `terms`: those that were
    /// chosen for such a search before, then the better matches, then those
    /// used more, then by name.
    pub fn search(&self, terms: &[String], habits: Habits<'_>) -> Vec<&App> {
        if terms.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<(Chosen, Rank, f64, &App)> = self
            .installed
            .iter()
            .filter_map(|app| {
                let rank = app.rank(terms)?;
                let chosen = habits.choices.score(app, terms, rank, habits.now);
                Some((chosen, rank, habits.usage.score(&app.id, habits.now), app))
            })
            .collect();
        // Stable: `installed` is in name order already.
        found.sort_by(|(chosen, rank, score, _), (others, other_rank, other, _)| {
            chosen
                .order(others)
                .then_with(|| rank.cmp(other_rank))
                .then_with(|| other.total_cmp(score))
        });
        found.into_iter().map(|(_, _, _, app)| app).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{names, sample};
    use super::*;

    const NOW: i64 = 1_000_000;

    fn search_after<'a>(state: &'a State, usage: &Usage, query: &str) -> Vec<&'a str> {
        let habits = Habits {
            usage,
            choices: &Choices::default(),
            now: NOW,
        };
        names(state.search(&terms(query), habits))
    }

    fn search<'a>(state: &'a State, query: &str) -> Vec<&'a str> {
        search_after(state, &Usage::default(), query)
    }

    #[test]
    fn a_search_finds_names_before_keywords_before_comments() {
        let state = sample();
        // Name, then name again (a later word), then the comment.
        assert_eq!(
            search(&state, "calc"),
            ["Calculator", "KiCad PCB Calculator", "Text Editor"]
        );
        assert_eq!(search(&state, "folder"), ["Files"]);
        // The program's name, though the entry is called something else.
        assert_eq!(search(&state, "nautilus"), ["Files"]);
        assert_eq!(search(&state, "pcbcalc"), ["KiCad PCB Calculator"]);
        assert_eq!(search(&state, "ARITH"), ["Calculator"]);
    }

    #[test]
    fn use_orders_equal_matches() {
        let state = sample();
        let mut usage = Usage::default();
        usage.note("org.gnome.TextEditor", NOW);
        usage.note("org.kicad.pcbcalculator", NOW);
        // Text Editor, which has it only in its comment, stays the worse
        // match.
        assert_eq!(
            search_after(&state, &usage, "calc"),
            ["KiCad PCB Calculator", "Calculator", "Text Editor"]
        );
    }

    #[test]
    fn every_term_must_match_and_the_worst_one_ranks() {
        let state = sample();
        assert_eq!(search(&state, "kicad calc"), ["KiCad PCB Calculator"]);
        assert!(search(&state, "kicad folder").is_empty());
        assert!(search(&state, "").is_empty());
        assert!(search(&state, "   ").is_empty());
        // "text" is in Text Editor's name, "files" only in its comment: the
        // comment ranks it. Files has "files" in its name but no "text".
        assert_eq!(search(&state, "text files"), ["Text Editor"]);
    }

    #[test]
    fn a_term_inside_a_word_matches_after_every_word_start() {
        let state = sample();
        // "ditor" is inside "Editor"; "edit" starts a word of the comment
        // of the same entry and of nothing else.
        assert_eq!(search(&state, "ditor"), ["Text Editor"]);
        // "alc" is inside names; nothing starts with it.
        assert_eq!(
            search(&state, "alc"),
            ["Calculator", "KiCad PCB Calculator", "Text Editor"]
        );
    }
}
