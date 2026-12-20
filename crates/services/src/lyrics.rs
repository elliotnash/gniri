// SPDX-License-Identifier: GPL-3.0-or-later

//! The lines of a song and when each is sung. Nothing looks real ones up
//! yet: every song gets the same made-up ones ([`placeholder`]).

use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub start: Duration,
    pub end: Duration,
    /// Empty where nothing is sung.
    pub text: String,
}

/// In the order they are sung.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics(pub Vec<Line>);

impl Lyrics {
    /// The line at `position`, which stays until the next one starts. None
    /// before the first, and where nothing is sung.
    pub fn at(&self, position: Duration) -> Option<&Line> {
        let next = self.0.partition_point(|line| line.start <= position);
        self.0[..next].last().filter(|line| !line.text.is_empty())
    }

    /// When the line at `position` started, or the rest there.
    pub fn last_start(&self, position: Duration) -> Duration {
        let next = self.0.partition_point(|line| line.start <= position);
        self.0[..next]
            .last()
            .map_or(Duration::ZERO, |line| line.start)
    }

    /// When the line after `position` starts.
    pub fn next_start(&self, position: Duration) -> Option<Duration> {
        let next = self.0.partition_point(|line| line.start <= position);
        self.0.get(next).map(|line| line.start)
    }
}

impl Line {
    /// How much of it has been sung, from 0 to 1.
    pub fn sung(&self, position: Duration) -> f64 {
        let length = self.end.saturating_sub(self.start).as_secs_f64();
        if length == 0.0 {
            return 1.0;
        }
        (position.saturating_sub(self.start).as_secs_f64() / length).min(1.0)
    }
}

const PLACEHOLDER: [&str; 12] = [
    "We left our shoes above the waterline",
    "and the harbour hummed a little out of key",
    "You said the sea forgets by morning",
    "I said then let it start with me",
    "Low tide, slow light",
    "nothing here to carry home",
    "",
    "Every window on the street is lit",
    "and every one of them is yours",
    "I count the kitchens going gold",
    "the radios behind the doors",
    "",
];
const PLACEHOLDER_EVERY: Duration = Duration::from_millis(3600);
const PLACEHOLDER_SUNG: Duration = Duration::from_millis(2950);
/// As long as a song whose player does not say how long it is.
const PLACEHOLDER_LENGTH: Duration = Duration::from_secs(600);

/// Made-up lines for a song of `length`.
pub fn placeholder(length: Option<Duration>) -> Lyrics {
    let length = length.unwrap_or(PLACEHOLDER_LENGTH);
    let starts = (1u32..)
        .map(|line| PLACEHOLDER_EVERY * line)
        .take_while(|start| *start + PLACEHOLDER_SUNG <= length);
    let lines = PLACEHOLDER.into_iter().cycle();
    Lyrics(
        starts
            .zip(lines)
            .map(|(start, text)| Line {
                start,
                end: start + PLACEHOLDER_SUNG,
                text: text.to_owned(),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: u64, end: u64, text: &str) -> Line {
        Line {
            start: Duration::from_secs(start),
            end: Duration::from_secs(end),
            text: text.to_owned(),
        }
    }

    #[test]
    fn finds_the_line_that_is_sung() {
        let lyrics = Lyrics(vec![
            line(5, 8, "One"),
            line(10, 12, ""),
            line(20, 24, "Two"),
        ]);
        let at = |seconds| {
            lyrics
                .at(Duration::from_secs(seconds))
                .map(|line| line.text.as_str())
        };
        assert_eq!(at(4), None);
        assert_eq!(at(5), Some("One"));
        assert_eq!(at(9), Some("One"), "it stays until the next");
        assert_eq!(at(11), None);
        assert_eq!(at(60), Some("Two"));

        let last = |seconds| lyrics.last_start(Duration::from_secs(seconds)).as_secs();
        assert_eq!([last(4), last(9), last(11)], [0, 5, 10]);

        let next = |seconds| lyrics.next_start(Duration::from_secs(seconds));
        assert_eq!(next(0), Some(Duration::from_secs(5)));
        assert_eq!(next(5), Some(Duration::from_secs(10)));
        assert_eq!(next(20), None);
        assert_eq!(Lyrics::default().at(Duration::ZERO), None);
    }

    #[test]
    fn a_line_is_sung_bit_by_bit() {
        let line = line(10, 14, "One");
        let sung = |seconds| line.sung(Duration::from_secs(seconds));
        assert_eq!(
            [sung(9), sung(10), sung(11), sung(20)],
            [0.0, 0.0, 0.25, 1.0]
        );
        assert_eq!(super::tests::line(1, 1, "").sung(Duration::ZERO), 1.0);
    }

    #[test]
    fn the_placeholder_lasts_as_long_as_the_song() {
        let length = Duration::from_secs(200);
        let Lyrics(lines) = placeholder(Some(length));
        assert!(lines[0].start > Duration::ZERO, "the title comes first");
        assert!(lines.iter().all(|line| line.end <= length));
        assert!(lines.last().unwrap().end > length - PLACEHOLDER_EVERY * 2);
        assert_eq!(placeholder(Some(Duration::ZERO)), Lyrics::default());
        assert!(!placeholder(None).0.is_empty());
    }
}
