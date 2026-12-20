// SPDX-License-Identifier: GPL-3.0-or-later

//! The lines of a song and when each is sung, as the providers on the
//! internet know them ([`backend`]).

pub mod backend;
mod cache;
mod format;
mod providers;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gniri_core::tr;
use serde::{Deserialize, Serialize};

use crate::model::Model;
use crate::mpris::Player;
pub use providers::{Hosts, Provider};

/// How long before it is sung a line comes in, for its words to be there
/// to read.
const LEAD: Duration = Duration::from_millis(300);
/// Where nothing is sung for less than this, the line before stays.
const REST: Duration = Duration::from_secs(4);
/// How long a line stays once it has been sung, before a rest.
const LINGER: Duration = Duration::from_secs(1);
/// More than any song has.
const MOST_LINES: usize = 2000;
/// How far apart the same lines may be in two versions of a song's lyrics.
const APART: f64 = 1.0;
/// How many lines two versions must share to tell.
const ENOUGH_SHARED: usize = 4;

mod millis {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(time: &Duration, serializer: S) -> Result<S::Ok, S::Error> {
        (time.as_millis() as u64).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
        u64::deserialize(deserializer).map(Duration::from_millis)
    }
}

/// What tells a song from others: what the providers are asked with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Song {
    pub title: String,
    /// The first, where there are several.
    pub artist: String,
    pub album: Option<String>,
    #[serde(with = "millis")]
    pub length: Duration,
}

impl Song {
    /// What `player` plays, if it may be looked up: nothing a browser does,
    /// which is as likely to be a video, and nothing without a name or an
    /// end.
    pub fn of(player: &Player) -> Option<Self> {
        let known = |text: &str, unknown: &str| {
            let text = text.trim();
            (!text.is_empty() && text != tr(unknown)).then(|| text.to_owned())
        };
        if player.browser {
            return None;
        }
        Some(Self {
            title: known(&player.title, "Unknown title")?,
            artist: known(player.artists.first()?, "Unknown artist")?,
            album: player.album.clone(),
            length: player.length?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Word {
    #[serde(with = "millis")]
    start: Duration,
    #[serde(with = "millis")]
    end: Duration,
    /// The byte of the line it ends before. It starts where the word before
    /// it ended.
    to: usize,
}

/// Where the light is in a line whose words it follows: `part` of the way
/// from one byte to another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub from: usize,
    pub to: usize,
    pub part: f64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// When it takes the place of the line before.
    #[serde(with = "millis")]
    comes: Duration,
    #[serde(with = "millis")]
    pub start: Duration,
    #[serde(with = "millis")]
    end: Duration,
    /// Empty where nothing is sung.
    pub text: String,
    /// None where only the line has a time.
    words: Vec<Word>,
}

fn part(position: Duration, start: Duration, end: Duration) -> f64 {
    let length = end.saturating_sub(start).as_secs_f64();
    let gone = position.saturating_sub(start).as_secs_f64();
    if length == 0.0 {
        return if position < start { 0.0 } else { 1.0 };
    }
    (gone / length).min(1.0)
}

impl Line {
    /// How much of its time has gone, from 0 to 1.
    pub fn gone(&self, position: Duration) -> f64 {
        part(position, self.start, self.end)
    }

    /// How far it has been sung, if its words have times.
    pub fn light(&self, position: Duration) -> Option<Light> {
        let last = self.words.last()?;
        let begun = self.words.partition_point(|word| word.start <= position);
        let Some(index) = begun.checked_sub(1) else {
            return Some(Light {
                from: 0,
                to: last.to,
                part: 0.0,
            });
        };
        let word = &self.words[index];
        Some(Light {
            from: index
                .checked_sub(1)
                .map_or(0, |before| self.words[before].to),
            to: word.to,
            part: part(position, word.start, word.end),
        })
    }

    fn is_rest(&self) -> bool {
        self.text.is_empty()
    }
}

/// In the order they are sung.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lyrics(Vec<Line>);

/// About how long `text` takes to sing, where nobody says.
fn guessed(text: &str) -> Duration {
    Duration::from_secs(1) + Duration::from_millis(150) * text.chars().count() as u32
}

fn only_letters(text: &str) -> String {
    text.chars()
        .filter(|letter| letter.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

impl Lyrics {
    /// The lyrics of a song that is `length` long. None if these are
    /// nobody's: without words or times, or of something longer.
    fn new(mut lines: Vec<format::Line>, length: Duration) -> Option<Self> {
        lines.sort_by_key(|line| line.start);
        for line in &mut lines {
            if !line.text.chars().any(char::is_alphanumeric) {
                line.text.clear();
                line.words.clear();
            }
        }
        let (first, last) = (lines.first()?.start, lines.last()?.start);
        let sung = lines.iter().filter(|line| !line.text.is_empty()).count();
        if sung == 0
            || lines.len() > MOST_LINES
            || (sung > 1 && first == last)
            || last > length.saturating_add(REST)
        {
            return None;
        }

        let mut all: Vec<Line> = Vec::with_capacity(lines.len());
        let rest = |at: Duration| Line {
            comes: at,
            start: at,
            end: at,
            text: String::new(),
            words: Vec::new(),
        };
        let mut lines = lines.into_iter().peekable();
        while let Some(line) = lines.next() {
            let next = lines.peek().map(|next| next.start);
            if line.text.is_empty() {
                let long = next.is_none_or(|next| next - line.start >= REST);
                if long && all.last().is_some_and(|before| !before.is_rest()) {
                    all.push(rest(line.start));
                }
                continue;
            }
            let end = line.end.unwrap_or_else(|| {
                let guessed = line.start + guessed(&line.text);
                next.map_or(guessed, |next| next.min(guessed))
            });
            let comes = match all.last() {
                Some(before) => line.start - LEAD.min((line.start - before.start) / 2),
                None => line.start.saturating_sub(LEAD),
            };
            let start = line.start;
            all.push(Line {
                comes,
                start,
                end: end.max(start),
                text: line.text,
                words: line.words,
            });
            if next.is_none_or(|next| next.saturating_sub(end) >= REST) {
                all.push(rest(end.max(start) + LINGER));
            }
        }
        Some(Self(all))
    }

    fn index(&self, position: Duration) -> Option<usize> {
        self.0
            .partition_point(|line| line.comes <= position)
            .checked_sub(1)
    }

    /// The line that shows at `position`, from a little before it is sung
    /// until the next one comes. None before the first, and at a rest.
    pub fn at(&self, position: Duration) -> Option<&Line> {
        Some(&self.0[self.index(position)?]).filter(|line| !line.is_rest())
    }

    /// When the line at `position` came, or the rest there.
    pub fn last_change(&self, position: Duration) -> Duration {
        self.index(position)
            .map_or(Duration::ZERO, |index| self.0[index].comes)
    }

    /// When the next line comes after `position`, or the one that is there
    /// begins to be sung.
    pub fn next_change(&self, position: Duration) -> Option<Duration> {
        let starts = self
            .at(position)
            .map(|line| line.start)
            .filter(|start| *start > position);
        let next = self.index(position).map_or(0, |index| index + 1);
        let comes = self.0.get(next).map(|line| line.comes);
        [starts, comes].into_iter().flatten().min()
    }

    /// Whether most words have times of their own.
    fn by_word(&self) -> bool {
        let sung = || self.0.iter().filter(|line| !line.is_rest());
        sung().filter(|line| !line.words.is_empty()).count() * 2 > sung().count()
    }

    /// The lines that come once only, by their letters: a chorus says
    /// little about when.
    fn landmarks(&self) -> HashMap<String, Duration> {
        let mut found: HashMap<String, Option<Duration>> = HashMap::new();
        for line in self.0.iter().filter(|line| !line.is_rest()) {
            found
                .entry(only_letters(&line.text))
                .and_modify(|start| *start = None)
                .or_insert(Some(line.start));
        }
        found
            .into_iter()
            .filter_map(|(text, start)| Some((text, start?)))
            .collect()
    }

    /// Whether these are timed for the same recording as `other`, as far as
    /// can be told.
    fn agrees_with(&self, other: &Self) -> bool {
        let others = other.landmarks();
        let mut apart: Vec<f64> = self
            .landmarks()
            .iter()
            .filter_map(|(text, start)| Some(start.as_secs_f64() - others.get(text)?.as_secs_f64()))
            .collect();
        if apart.len() < ENOUGH_SHARED {
            return true;
        }
        apart.sort_by(f64::total_cmp);
        apart[apart.len() / 2].abs() <= APART
    }

    /// Whether these are to take the place of `other`.
    fn better_than(&self, other: &Self) -> bool {
        self.by_word() && !other.by_word() && self.agrees_with(other)
    }
}

/// What the shell looks up, and what was found. A scene's are given as the
/// text of an LRC file, whatever the song.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(from = "String")]
pub struct State {
    song: Option<Song>,
    found: Option<Arc<Lyrics>>,
    scene: Option<Arc<Lyrics>>,
}

impl From<String> for State {
    fn from(text: String) -> Self {
        Self {
            scene: Lyrics::new(format::lrc(&text), Duration::MAX).map(Arc::new),
            ..Self::default()
        }
    }
}

impl State {
    /// The lyrics of `song`, once they are found.
    pub fn of(&self, song: &Song) -> Option<&Arc<Lyrics>> {
        self.found
            .as_ref()
            .filter(|_| self.song.as_ref() == Some(song))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub song: Song,
    pub lyrics: Arc<Lyrics>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Find this song's lyrics, and forget the last one's.
    Look {
        song: Song,
        providers: Vec<Provider>,
    },
    Stop,
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        if self.song.as_ref() == Some(&event.song) {
            self.found = Some(event.lyrics);
        }
    }

    fn predict(&mut self, command: &Command) {
        match command {
            Command::Look { song, .. } if self.song.as_ref() == Some(song) => {}
            Command::Look { song, .. } => {
                self.song = Some(song.clone());
                self.found = self.scene.clone();
            }
            Command::Stop => {
                self.song = None;
                self.found = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds)
    }

    fn lyrics(text: &str) -> Lyrics {
        Lyrics::new(format::lrc(text), seconds(300.0)).expect("these are lyrics")
    }

    fn shows(lyrics: &Lyrics, at: f64) -> &str {
        lyrics.at(seconds(at)).map_or("", |line| &line.text)
    }

    #[test]
    fn a_line_comes_a_little_early_and_stays_until_the_next() {
        let lyrics = lyrics("[00:05.00]One two\n[00:08.00]Three\n[00:08.40]Four");
        assert_eq!(shows(&lyrics, 4.6), "");
        assert_eq!(shows(&lyrics, 4.7), "One two");
        assert_eq!(shows(&lyrics, 7.6), "One two");
        assert_eq!(shows(&lyrics, 7.7), "Three");
        assert_eq!(shows(&lyrics, 8.1), "Three", "it gets half of its time");
        assert_eq!(shows(&lyrics, 8.2), "Four");

        let next = |at| lyrics.next_change(seconds(at));
        assert_eq!(next(0.0), Some(seconds(4.7)), "it comes");
        assert_eq!(next(4.7), Some(seconds(5.0)), "it is sung");
        assert_eq!(next(5.0), Some(seconds(7.7)));
    }

    #[test]
    fn a_long_rest_shows_as_one_and_a_short_one_does_not() {
        let lyrics = lyrics(
            "[00:05.00]One\n[00:06.00]\n[00:08.00]Two\n[00:09.00]♪\n[00:20.00]Three\n[00:40.00]Four",
        );
        assert_eq!(shows(&lyrics, 7.0), "One");
        assert_eq!(shows(&lyrics, 8.9), "Two");
        assert_eq!(shows(&lyrics, 9.0), "");
        assert_eq!(lyrics.last_change(seconds(12.0)), seconds(9.0));
        // Nobody says when "Three" ends: after a moment for its letters,
        // and one more.
        assert_eq!(shows(&lyrics, 22.7), "Three");
        assert_eq!(shows(&lyrics, 22.8), "");
        assert_eq!(shows(&lyrics, 60.0), "", "nor does the last one stay");
        assert_eq!(lyrics.next_change(seconds(60.0)), None);
    }

    #[test]
    fn the_light_follows_the_words() {
        let lyrics = lyrics("[00:05.00]<00:05.00>One <00:06.00>two <00:08.00>\n[00:09.00]Three");
        let line = lyrics.at(seconds(5.0)).unwrap();
        assert_eq!(line.text, "One two");
        let light = |at| {
            let light = line.light(seconds(at)).unwrap();
            (light.from, light.to, light.part)
        };
        assert_eq!(light(4.8), (0, 7, 0.0));
        assert_eq!(light(5.5), (0, 3, 0.5));
        assert_eq!(light(7.0), (3, 7, 0.5));
        assert_eq!(light(8.5), (3, 7, 1.0));

        let line = lyrics.at(seconds(9.0)).unwrap();
        assert_eq!(line.light(seconds(9.0)), None);
        assert_eq!(line.gone(seconds(8.8)), 0.0);
        assert_eq!(line.gone(seconds(60.0)), 1.0);
    }

    #[test]
    fn what_cannot_be_the_songs_lyrics_is_not() {
        let parse = |text: &str, length| Lyrics::new(format::lrc(text), seconds(length));
        assert_eq!(parse("", 200.0), None);
        assert_eq!(parse("No times\nat all", 200.0), None);
        assert_eq!(parse("[00:00.00]One\n[00:00.00]Two", 200.0), None);
        assert_eq!(parse("[00:01.00]♪\n[00:09.00]", 200.0), None);
        assert_eq!(parse("[00:01.00]One\n[03:30.00]Two", 200.0), None);
        assert!(parse("[00:01.00]One\n[03:18.00]Two", 200.0).is_some());
    }

    const LINES: &str = "[00:10.00]Alpha one\n[00:20.00]Bravo two\n[00:25.00]La la\n\
                         [00:30.00]Charlie three\n[00:40.00]Delta four\n[00:45.00]La la";

    fn words(offset: f64) -> Lyrics {
        let line = |start: f64, text: &str| {
            let start = start + offset;
            format!(
                "[00:{start:05.2}]<00:{start:05.2}>{text} <00:{:05.2}>\n",
                start + 1.0
            )
        };
        let text: String = [
            (10.0, "alpha, one!"),
            (20.0, "Bravo two"),
            (30.0, "Charlie three"),
            (40.0, "Delta four"),
        ]
        .into_iter()
        .map(|(start, text)| line(start, text))
        .collect();
        lyrics(&text)
    }

    #[test]
    fn times_for_each_word_win_if_they_are_the_same_recordings() {
        let lines = lyrics(LINES);
        assert!(words(0.4).better_than(&lines));
        assert!(!words(1.5).better_than(&lines), "another recording");
        assert!(!lines.better_than(&words(0.0)));
        assert!(!words(0.0).better_than(&words(0.4)), "no better");
        assert!(
            words(0.0).better_than(&lyrics("[00:02.00]Echo\n[00:04.00]Foxtrot")),
            "nothing to compare"
        );
    }

    fn song(title: &str) -> Song {
        Song {
            title: title.to_owned(),
            artist: "Marlow Fen".to_owned(),
            album: None,
            length: seconds(214.0),
        }
    }

    fn look(title: &str) -> Command {
        Command::Look {
            song: song(title),
            providers: Vec::new(),
        }
    }

    #[test]
    fn lyrics_are_only_ever_their_own_songs() {
        let found = |title: &str| Event {
            song: song(title),
            lyrics: Arc::new(lyrics(LINES)),
        };
        let mut state = State::default();
        state.apply(found("One"));
        assert_eq!(state, State::default(), "nobody asked");
        state.predict(&look("One"));
        state.apply(found("One"));
        assert!(state.of(&song("One")).is_some());
        assert!(state.of(&song("Two")).is_none());
        state.predict(&look("One"));
        assert!(state.of(&song("One")).is_some(), "asked again, they stay");
        state.predict(&look("Two"));
        state.apply(found("One"));
        assert!(state.of(&song("Two")).is_none(), "too late");
        state.predict(&Command::Stop);
        assert_eq!(state, State::default());
    }

    #[test]
    fn a_scene_has_lyrics_for_every_song() {
        let mut state = State::from(LINES.to_owned());
        assert!(state.of(&song("One")).is_none());
        state.predict(&look("One"));
        assert!(state.of(&song("One")).is_some());
        state.predict(&look("Two"));
        assert!(state.of(&song("Two")).is_some());
    }

    #[test]
    fn only_a_named_song_with_an_end_is_looked_up() {
        let player = Player {
            title: "Low Tide".to_owned(),
            artists: vec!["Marlow Fen".to_owned(), "Somebody".to_owned()],
            length: Some(seconds(214.0)),
            ..Player::default()
        };
        assert_eq!(Song::of(&player), Some(song("Low Tide")));
        let but = |change: fn(&mut Player)| {
            let mut player = player.clone();
            change(&mut player);
            Song::of(&player)
        };
        assert_eq!(but(|player| player.browser = true), None);
        assert_eq!(but(|player| player.length = None), None);
        assert_eq!(but(|player| player.title = tr("Unknown title")), None);
        assert_eq!(
            but(|player| player.artists = vec![tr("Unknown artist")]),
            None
        );
        assert_eq!(but(|player| player.artists.clear()), None);
    }
}
