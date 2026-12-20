// SPDX-License-Identifier: GPL-3.0-or-later

//! The services on the internet that know lyrics, and how each is asked.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use super::{Lyrics, Song, format, only_letters};

const PATIENCE: Duration = Duration::from_secs(12);
const MOST_BYTES: u64 = 2 * 1024 * 1024;
/// How much longer or shorter a song can be and still be the same
/// recording.
const SAME_LENGTH: f64 = 2.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    /// An open database that anyone can add to.
    Lrclib,
    /// Collects what music services have.
    LyricsPlus,
    /// The server of a browser extension: what Apple Music has, for songs
    /// somebody has looked up with the extension.
    BetterLyrics,
}

/// Where each provider is.
#[derive(Clone, Debug)]
pub struct Hosts {
    pub lrclib: String,
    pub lyricsplus: String,
    pub better_lyrics: String,
}

impl Default for Hosts {
    fn default() -> Self {
        Self {
            lrclib: "https://lrclib.net".to_owned(),
            lyricsplus: "https://lyricsplus.binimum.org".to_owned(),
            better_lyrics: "https://lyrics-api.boidu.dev".to_owned(),
        }
    }
}

#[derive(Debug)]
pub enum Failure {
    /// It wants to be asked less.
    Busy,
    Other(String),
}

/// The way to the providers. Says what gniri is, and nothing of who runs it.
#[derive(Clone)]
pub struct Web {
    agent: ureq::Agent,
    hosts: Arc<Hosts>,
}

impl Web {
    pub fn new(hosts: Hosts) -> Self {
        let all = [&hosts.lrclib, &hosts.lyricsplus, &hosts.better_lyrics];
        let agent = ureq::Agent::config_builder()
            // Nor may one lead elsewhere. A test's are on this machine.
            .https_only(all.iter().all(|host| host.starts_with("https:")))
            .user_agent(concat!("gniri/", env!("CARGO_PKG_VERSION")))
            .timeout_global(Some(PATIENCE))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Self {
            agent,
            hosts: Arc::new(hosts),
        }
    }

    /// What `address` answers to `query`, or nothing if it has nothing.
    fn get(&self, address: &str, query: &[(&str, &str)]) -> Result<Option<String>, Failure> {
        let other = |error: ureq::Error| Failure::Other(error.to_string());
        let mut answer = self
            .agent
            .get(address)
            .query_pairs(query.iter().copied())
            .call()
            .map_err(other)?;
        match answer.status().as_u16() {
            200 => answer
                .body_mut()
                .with_config()
                .limit(MOST_BYTES)
                .read_to_string()
                .map(Some)
                .map_err(other),
            // Better Lyrics says 401 for a song nobody has looked up yet.
            400 | 401 | 404 => Ok(None),
            429 => Err(Failure::Busy),
            status => Err(Failure::Other(format!("status {status}"))),
        }
    }
}

/// `title` without what shops add to it: "Song (feat. Somebody)" and "Song -
/// Remastered 2011" are "Song". What says that it is another recording, such
/// as "Live", stays.
fn plain_title(title: &str) -> String {
    let added = |text: &str| {
        let text = text.trim().to_lowercase();
        ["feat", "ft.", "ft ", "with ", "featuring "]
            .iter()
            .any(|word| text.starts_with(word))
            || text.contains("remaster")
    };
    let mut plain = title.trim();
    loop {
        let shorter = match plain.chars().last() {
            Some(close @ (')' | ']')) => {
                let open = if close == ')' { '(' } else { '[' };
                plain
                    .rfind(open)
                    .filter(|open| added(&plain[open + 1..plain.len() - 1]))
            }
            _ => plain.rfind(" - ").filter(|dash| added(&plain[dash + 3..])),
        };
        match shorter.map(|end| plain[..end].trim_end()) {
            Some(shorter) if !shorter.is_empty() => plain = shorter,
            _ => return plain.to_owned(),
        }
    }
}

/// The titles to ask for, until one is known.
fn titles(song: &Song) -> Vec<String> {
    let plain = plain_title(&song.title);
    if plain == song.title {
        vec![plain]
    } else {
        vec![song.title.clone(), plain]
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    track_name: Option<String>,
    artist_name: Option<String>,
    #[serde(default)]
    duration: f64,
    synced_lyrics: Option<String>,
    lyricsfile: Option<String>,
}

impl Record {
    fn lyrics(&self, song: &Song) -> Option<Lyrics> {
        let parse = |text: &Option<String>, format: fn(&str) -> Vec<format::Line>| {
            Lyrics::new(format(text.as_deref()?), song.length)
        };
        parse(&self.lyricsfile, format::lyricsfile)
            .filter(Lyrics::by_word)
            .or_else(|| parse(&self.synced_lyrics, format::lrc))
    }

    fn apart(&self, song: &Song) -> f64 {
        (self.duration - song.length.as_secs_f64()).abs()
    }

    fn is_of(&self, song: &Song) -> bool {
        let same_title = self.track_name.as_deref().is_some_and(|title| {
            only_letters(&plain_title(title)) == only_letters(&plain_title(&song.title))
        });
        let same_artist = self.artist_name.as_deref().is_some_and(|artist| {
            let (artist, songs) = (only_letters(artist), only_letters(&song.artist));
            !songs.is_empty() && artist.contains(&songs)
        });
        same_title && same_artist && self.apart(song) <= SAME_LENGTH
    }
}

fn ask_lrclib(web: &Web, song: &Song, found: &mut dyn FnMut(Lyrics)) -> Result<(), Failure> {
    let host = &web.hosts.lrclib;
    let length = song.length.as_secs_f64().round().to_string();
    let mut query = vec![
        ("track_name", song.title.as_str()),
        ("artist_name", song.artist.as_str()),
        ("duration", length.as_str()),
    ];
    query.extend(song.album.as_deref().map(|album| ("album_name", album)));
    let exact = web
        .get(&format!("{host}/api/get"), &query)?
        .and_then(|text| serde_json::from_str::<Record>(&text).ok())
        .and_then(|record| record.lyrics(song));
    if let Some(lyrics) = exact {
        let done = lyrics.by_word();
        found(lyrics);
        if done {
            return Ok(());
        }
    }

    // The same song on another album may have more.
    let query = [
        ("track_name", plain_title(&song.title)),
        ("artist_name", song.artist.clone()),
    ];
    let query = query
        .each_ref()
        .map(|(name, value)| (*name, value.as_str()));
    let mut records = web
        .get(&format!("{host}/api/search"), &query)?
        .and_then(|text| serde_json::from_str::<Vec<Record>>(&text).ok())
        .unwrap_or_default();
    records.retain(|record| record.is_of(song));
    records.sort_by(|a, b| a.apart(song).total_cmp(&b.apart(song)));
    let mut others: Vec<Lyrics> = records
        .iter()
        .filter_map(|record| record.lyrics(song))
        .collect();
    if let Some(index) = others.iter().position(Lyrics::by_word) {
        others.swap(0, index);
    }
    others.into_iter().take(1).for_each(found);
    Ok(())
}

fn ask_lyricsplus(web: &Web, song: &Song, found: &mut dyn FnMut(Lyrics)) -> Result<(), Failure> {
    let length = song.length.as_secs_f64().round().to_string();
    let album = song.album.as_deref().unwrap_or_default();
    for title in titles(song) {
        let query = [
            ("title", title.as_str()),
            ("artist", &song.artist),
            ("album", album),
            ("duration", &length),
        ];
        let address = format!("{}/v2/lyrics/get", web.hosts.lyricsplus);
        let Some(text) = web.get(&address, &query)? else {
            continue;
        };
        let (lines, says) = format::lyricsplus(&text);
        let same = says.is_none_or(|says| {
            (says.as_secs_f64() - song.length.as_secs_f64()).abs() <= SAME_LENGTH * 2.0
        });
        if let Some(lyrics) = Lyrics::new(lines, song.length).filter(|_| same) {
            found(lyrics);
            break;
        }
    }
    Ok(())
}

fn ask_better_lyrics(web: &Web, song: &Song, found: &mut dyn FnMut(Lyrics)) -> Result<(), Failure> {
    #[derive(Deserialize)]
    struct Answer {
        ttml: String,
    }
    let length = song.length.as_secs_f64().round().to_string();
    for title in titles(song) {
        let mut query = vec![
            ("s", title.as_str()),
            ("a", song.artist.as_str()),
            ("d", length.as_str()),
        ];
        query.extend(song.album.as_deref().map(|album| ("al", album)));
        let lyrics = web
            .get(&format!("{}/getLyrics", web.hosts.better_lyrics), &query)?
            .and_then(|text| serde_json::from_str::<Answer>(&text).ok())
            .and_then(|answer| Lyrics::new(format::ttml(&answer.ttml), song.length));
        if let Some(lyrics) = lyrics {
            found(lyrics);
            break;
        }
    }
    Ok(())
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Lrclib => "LRCLIB",
            Self::LyricsPlus => "LyricsPlus",
            Self::BetterLyrics => "Better Lyrics",
        }
    }

    /// Asks for a song's lyrics and hands over each version that comes.
    pub fn ask(self, web: &Web, song: &Song, found: &mut dyn FnMut(Lyrics)) -> Result<(), Failure> {
        match self {
            Self::Lrclib => ask_lrclib(web, song, found),
            Self::LyricsPlus => ask_lyricsplus(web, song, found),
            Self::BetterLyrics => ask_better_lyrics(web, song, found),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_lose_what_shops_add() {
        for (title, plain) in [
            ("Low Tide", "Low Tide"),
            ("Low Tide - Remastered 2009", "Low Tide"),
            ("Low Tide - 2017 Remaster", "Low Tide"),
            ("Low Tide (feat. Somebody) [2011 Remaster]", "Low Tide"),
            ("Low Tide (with Somebody)", "Low Tide"),
            ("Low Tide (Live)", "Low Tide (Live)"),
            ("Low Tide - Acoustic", "Low Tide - Acoustic"),
            ("Low Tide (Slow Light)", "Low Tide (Slow Light)"),
            ("(feat. Nobody)", "(feat. Nobody)"),
            ("Über (feat. É)", "Über"),
            (")", ")"),
        ] {
            assert_eq!(plain_title(title), plain, "{title:?}");
        }
    }

    #[test]
    fn a_record_is_of_the_song_or_not() {
        let song = Song {
            title: "Low Tide - Remastered 2009".to_owned(),
            artist: "Marlow Fen".to_owned(),
            album: None,
            length: Duration::from_secs(214),
        };
        let record = |title: &str, artist: &str, duration| Record {
            track_name: Some(title.to_owned()),
            artist_name: Some(artist.to_owned()),
            duration,
            synced_lyrics: None,
            lyricsfile: None,
        };
        assert!(record("Low tide", "Marlow Fen", 213.0).is_of(&song));
        assert!(record("Low Tide", "Somebody, Marlow Fen", 216.0).is_of(&song));
        assert!(!record("Low Tide (Live)", "Marlow Fen", 214.0).is_of(&song));
        assert!(!record("Low Tide", "Somebody", 214.0).is_of(&song));
        assert!(!record("Low Tide", "Marlow Fen", 230.0).is_of(&song));
    }
}
