// SPDX-License-Identifier: GPL-3.0-or-later

//! The formats lyrics come in.

use std::time::Duration;

use serde::Deserialize;

use super::Word;

/// A line as a provider has it.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub start: Duration,
    pub end: Option<Duration>,
    pub text: String,
    pub words: Vec<Word>,
}

/// A piece of a line with a time of its own: a word or a syllable, with the
/// space after it.
struct Piece {
    start: Duration,
    end: Option<Duration>,
    text: String,
}

/// A time as these formats write it: `1:02.34`, `62.34s` or `62340ms`.
fn time(text: &str) -> Option<Duration> {
    let text = text.trim();
    if let Some(millis) = text.strip_suffix("ms") {
        return Duration::try_from_secs_f64(millis.parse::<f64>().ok()? / 1000.0).ok();
    }
    let mut seconds = 0.0;
    for part in text.strip_suffix('s').unwrap_or(text).split(':') {
        if !part.starts_with(|digit: char| digit.is_ascii_digit()) {
            return None;
        }
        seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
    }
    Duration::try_from_secs_f64(seconds).ok()
}

/// The line `pieces` make, and where each is in it.
fn spell(pieces: &[Piece], end: Option<Duration>) -> (String, Vec<Word>) {
    let mut text = String::new();
    let mut words = Vec::with_capacity(pieces.len());
    for (index, piece) in pieces.iter().enumerate() {
        for letter in piece.text.chars() {
            if !letter.is_whitespace() {
                text.push(letter);
            } else if !text.is_empty() && !text.ends_with(' ') {
                text.push(' ');
            }
        }
        if piece.text.trim().is_empty() {
            continue;
        }
        let next = pieces.get(index + 1).map(|next| next.start);
        let end = piece.end.or(next).or(end).unwrap_or(piece.start);
        words.push(Word {
            start: piece.start,
            end: end.max(piece.start),
            to: text.trim_end().len(),
        });
    }
    text.truncate(text.trim_end().len());
    (text, words)
}

/// The pieces of a line with `<00:12.34>` before each word.
fn stamped(text: &str) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = Vec::new();
    for part in text.split('<').skip(1) {
        let stamp = part
            .split_once('>')
            .and_then(|(stamp, text)| Some((time(stamp)?, text)));
        match (stamp, pieces.last_mut()) {
            (Some((start, text)), _) => pieces.push(Piece {
                start,
                end: None,
                text: text.to_owned(),
            }),
            (None, Some(last)) => {
                last.text.push('<');
                last.text.push_str(part);
            }
            (None, None) => return Vec::new(),
        }
    }
    pieces
}

/// LRC: `[00:12.34]` before each line, and perhaps `<00:12.34>` before each
/// word.
pub fn lrc(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for mut rest in text.lines().map(str::trim) {
        let mut starts = Vec::new();
        while let Some((stamp, after)) = rest
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
            .and_then(|(stamp, after)| Some((time(stamp)?, after)))
        {
            starts.push(stamp);
            rest = after.trim_start();
        }
        let pieces = stamped(rest);
        let (text, words) = if pieces.is_empty() {
            (rest.to_owned(), Vec::new())
        } else {
            spell(&pieces, None)
        };
        let end = words.last().map(|word| word.end);
        match starts[..] {
            [start] => lines.push(Line {
                start,
                end,
                text,
                words,
            }),
            // Sung more than once, it has no one time for each word.
            _ => lines.extend(starts.into_iter().map(|start| Line {
                start,
                end: None,
                text: text.clone(),
                words: Vec::new(),
            })),
        }
    }
    lines
}

const TTML_METADATA: &str = "http://www.w3.org/ns/ttml#metadata";

/// The pieces of a TTML line. What has a role is something else than what
/// the singer sings: a choir behind, a translation.
fn ttml_pieces(node: roxmltree::Node<'_, '_>, pieces: &mut Vec<Piece>, plain: &mut String) {
    for child in node.children() {
        if child.is_text() {
            let text = child.text().unwrap_or_default();
            plain.push_str(text);
            if let Some(last) = pieces.last_mut() {
                last.text.push_str(text);
            }
            continue;
        }
        if child.attribute((TTML_METADATA, "role")).is_some() {
            continue;
        }
        match child.attribute("begin").and_then(time) {
            Some(start) => {
                let text: String = child
                    .descendants()
                    .filter(roxmltree::Node::is_text)
                    .filter_map(|text| text.text())
                    .collect();
                plain.push_str(&text);
                pieces.push(Piece {
                    start,
                    end: child.attribute("end").and_then(time),
                    text,
                });
            }
            None => ttml_pieces(child, pieces, plain),
        }
    }
}

/// TTML, as Apple writes it.
pub fn ttml(text: &str) -> Vec<Line> {
    let Ok(document) = roxmltree::Document::parse(text) else {
        return Vec::new();
    };
    document
        .descendants()
        .filter(|node| node.has_tag_name((node.tag_name().namespace().unwrap_or(""), "p")))
        .filter_map(|node| {
            let (mut pieces, mut plain) = (Vec::new(), String::new());
            ttml_pieces(node, &mut pieces, &mut plain);
            let end = node.attribute("end").and_then(time);
            let start = node
                .attribute("begin")
                .and_then(time)
                .or_else(|| Some(pieces.first()?.start))?;
            let (text, words) = if pieces.is_empty() {
                let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
                (plain, Vec::new())
            } else {
                spell(&pieces, end)
            };
            // All of it was the choir's.
            (!text.is_empty()).then_some(Line {
                start,
                end,
                text,
                words,
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct LyricsfileWord {
    text: String,
    start_ms: u64,
    end_ms: Option<u64>,
}

#[derive(Deserialize)]
struct LyricsfileLine {
    text: String,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
    #[serde(default)]
    words: Option<Vec<LyricsfileWord>>,
}

#[derive(Deserialize)]
struct Lyricsfile {
    #[serde(default)]
    lines: Vec<LyricsfileLine>,
}

/// The pieces of `text`, with what is between them in it, if they are all
/// there.
fn spread(text: &str, words: Vec<LyricsfileWord>) -> Option<Vec<Piece>> {
    let mut starts = Vec::with_capacity(words.len());
    let mut at = 0;
    for word in &words {
        let word = word.text.trim();
        let start = at + text.get(at..)?.find(word)?;
        starts.push(start);
        at = start + word.len();
    }
    let ends = starts.iter().skip(1).copied().chain([text.len()]);
    let pieces = starts.iter().zip(ends).zip(words);
    let mut pieces: Vec<Piece> = pieces
        .map(|((start, end), word)| Piece {
            start: Duration::from_millis(word.start_ms),
            end: word.end_ms.map(Duration::from_millis),
            text: text[*start..end].to_owned(),
        })
        .collect();
    let before = text[..*starts.first()?].to_owned();
    pieces[0].text.insert_str(0, &before);
    Some(pieces)
}

/// Lyricsfile, LRCLIB's own.
pub fn lyricsfile(text: &str) -> Vec<Line> {
    let Ok(file) = yaml_serde::from_str::<Lyricsfile>(text) else {
        return Vec::new();
    };
    let lines = file.lines.into_iter().filter_map(|line| {
        let start = Duration::from_millis(line.start_ms?);
        let end = line.end_ms.map(Duration::from_millis);
        let pieces = line.words.and_then(|words| spread(&line.text, words));
        let (text, words) = match pieces {
            Some(pieces) => spell(&pieces, end),
            None => (line.text.trim().to_owned(), Vec::new()),
        };
        Some(Line {
            start,
            end,
            text,
            words,
        })
    });
    lines.collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlusWord {
    time: f64,
    #[serde(default)]
    duration: f64,
    text: String,
    #[serde(default)]
    is_background: bool,
}

#[derive(Deserialize)]
struct PlusLine {
    time: Option<f64>,
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    text: String,
    #[serde(default)]
    syllabus: Vec<PlusWord>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PlusMetadata {
    total_duration: Option<String>,
}

#[derive(Deserialize)]
struct Plus {
    #[serde(default)]
    lyrics: Vec<PlusLine>,
    #[serde(default)]
    metadata: PlusMetadata,
}

fn from_millis(millis: f64) -> Option<Duration> {
    Duration::try_from_secs_f64(millis / 1000.0).ok()
}

/// LyricsPlus's JSON, and how long it says the song is.
pub fn lyricsplus(text: &str) -> (Vec<Line>, Option<Duration>) {
    let Ok(plus) = serde_json::from_str::<Plus>(text) else {
        return (Vec::new(), None);
    };
    let lines = plus.lyrics.into_iter().filter_map(|line| {
        let start = from_millis(line.time?)?;
        let lasts =
            |time: f64, duration: f64| from_millis(time + duration).filter(|_| duration > 0.0);
        let end = lasts(line.time?, line.duration);
        if line.syllabus.is_empty() {
            return Some(Line {
                start,
                end,
                text: line.text.trim().to_owned(),
                words: Vec::new(),
            });
        }
        let pieces: Vec<Piece> = line
            .syllabus
            .into_iter()
            .filter(|word| !word.is_background)
            .filter_map(|word| {
                Some(Piece {
                    start: from_millis(word.time)?,
                    end: lasts(word.time, word.duration),
                    text: word.text,
                })
            })
            .collect();
        let (text, words) = spell(&pieces, end);
        (!text.is_empty()).then_some(Line {
            start,
            end,
            text,
            words,
        })
    });
    let length = plus.metadata.total_duration.as_deref().and_then(time);
    (lines.collect(), length)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(seconds: f64) -> Duration {
        Duration::from_secs_f64(seconds)
    }

    type Plain<'a> = (f64, Option<f64>, &'a str, Vec<(f64, f64, &'a str)>);

    /// Each line's start, its end, its text, and its words with their times.
    fn plain(lines: &[Line]) -> Vec<Plain<'_>> {
        lines
            .iter()
            .map(|line| {
                let mut from = 0;
                let words = line
                    .words
                    .iter()
                    .map(|word| {
                        let text = line.text[from..word.to].trim_start();
                        from = word.to;
                        (word.start.as_secs_f64(), word.end.as_secs_f64(), text)
                    })
                    .collect();
                (
                    line.start.as_secs_f64(),
                    line.end.map(|end| end.as_secs_f64()),
                    line.text.as_str(),
                    words,
                )
            })
            .collect()
    }

    #[test]
    fn times() {
        assert_eq!(time("01:02.5"), Some(seconds(62.5)));
        assert_eq!(time("1:00:02"), Some(seconds(3602.0)));
        assert_eq!(time("12.25s"), Some(seconds(12.25)));
        assert_eq!(time("12.25"), Some(seconds(12.25)));
        assert_eq!(time("1500ms"), Some(seconds(1.5)));
        for none in ["", "ar:Somebody", "-1", "1:-2", "nan", "inf", "1e400"] {
            assert_eq!(time(none), None, "{none:?}");
        }
    }

    #[test]
    fn reads_lrc() {
        let lines = lrc(
            "[ar: Marlow Fen]\n[00:12.50] We left \r\n[00:15]\n[00:20.00][01:20.00]La\nno time",
        );
        assert_eq!(
            plain(&lines),
            [
                (12.5, None, "We left", vec![]),
                (15.0, None, "", vec![]),
                (20.0, None, "La", vec![]),
                (80.0, None, "La", vec![]),
            ]
        );
    }

    #[test]
    fn reads_lrc_with_a_time_for_each_word() {
        let lines = lrc("[00:12.00] <00:12.00> We <00:12.50> left <3 <00:13.00>");
        assert_eq!(
            plain(&lines),
            [(
                12.0,
                Some(13.0),
                "We left <3",
                vec![(12.0, 12.5, "We"), (12.5, 13.0, "left <3")]
            )]
        );
    }

    #[test]
    fn a_line_that_only_looks_stamped_is_plain() {
        assert_eq!(
            plain(&lrc("[00:12.00]I <3 you")),
            [(12.0, None, "I <3 you", vec![])]
        );
    }

    #[test]
    fn reads_ttml() {
        let lines = ttml(
            r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata">
            <head><metadata><ttm:agent type="person"><ttm:name>Nobody</ttm:name></ttm:agent></metadata></head>
            <body dur="3:34.000"><div>
            <p begin="12.000" end="14.000"><span begin="12.000" end="12.400">Low</span> <span begin="12.500" end="13.000">ti</span><span begin="13.000" end="13.500">de</span> <span ttm:role="x-bg"><span begin="13.2" end="13.9">(ooh)</span></span></p>
            <p begin="1:02.5" end="1:04"><span ttm:role="x-bg"><span begin="1:02.5" end="1:04">(aah)</span></span></p>
            <p begin="1:05.5" end="1:07">Slow &amp;
               light</p>
            </div></body></tt>"#,
        );
        assert_eq!(
            plain(&lines),
            [
                (
                    12.0,
                    Some(14.0),
                    "Low tide",
                    vec![(12.0, 12.4, "Low"), (12.5, 13.0, "ti"), (13.0, 13.5, "de")]
                ),
                (65.5, Some(67.0), "Slow & light", vec![]),
            ]
        );
        assert!(ttml("<tt>").is_empty());
        assert!(ttml("<!DOCTYPE a [<!ENTITY b \"c\">]><a>&b;</a>").is_empty());
    }

    #[test]
    fn reads_lyricsfile() {
        let lines = lyricsfile(
            "version: '1.0'\nmetadata:\n  title: Low Tide\nlines:\n\
             - text: 'Low tide, slow'\n  start_ms: 12000\n  end_ms: 14000\n  words:\n\
             \x20 - text: Low\n    start_ms: 12000\n  - text: tide,\n    start_ms: 12500\n\
             \x20 - text: slow\n    start_ms: 13000\n    end_ms: 13500\n\
             - text: Light\n  start_ms: 15000\n\
             - text: Home\n  start_ms: 16000\n  words:\n  - text: Away\n    start_ms: 16000\n\
             - text: Never\n",
        );
        assert_eq!(
            plain(&lines),
            [
                (
                    12.0,
                    Some(14.0),
                    "Low tide, slow",
                    vec![
                        (12.0, 12.5, "Low"),
                        (12.5, 13.0, "tide,"),
                        (13.0, 13.5, "slow")
                    ]
                ),
                (15.0, None, "Light", vec![]),
                (16.0, None, "Home", vec![]),
            ]
        );
        assert!(lyricsfile("- just\n- a list").is_empty());
    }

    #[test]
    fn reads_lyricsplus() {
        let (lines, length) = lyricsplus(
            r#"{"type": "Word", "metadata": {"source": "Apple", "totalDuration": "3:34.000"}, "lyrics": [
                {"time": 12000, "duration": 2000, "text": "Low tide (ooh)", "syllabus": [
                    {"time": 12000, "duration": 400, "text": "Low "},
                    {"time": 12500, "duration": 1000, "text": "tide "},
                    {"time": 13200, "duration": 700, "text": "(ooh)", "isBackground": true}]},
                {"time": 15000, "duration": 0, "text": " Light ", "syllabus": []},
                {"text": "Never"}]}"#,
        );
        assert_eq!(
            plain(&lines),
            [
                (
                    12.0,
                    Some(14.0),
                    "Low tide",
                    vec![(12.0, 12.4, "Low"), (12.5, 13.5, "tide")]
                ),
                (15.0, None, "Light", vec![]),
            ]
        );
        assert_eq!(length, Some(seconds(214.0)));
        assert!(lyricsplus("<html>").0.is_empty());
    }
}
