// SPDX-License-Identifier: GPL-3.0-or-later

//! What was found before, so that a song is looked up once: a file for each,
//! in `$XDG_CACHE_HOME/gniri/lyrics`.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{Lyrics, Song};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Somebody may have added a song since, or the times of its words.
const ASK_AGAIN: Duration = DAY.saturating_mul(14);
const FORGET_UNUSED: Duration = DAY.saturating_mul(180);

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    song: Song,
    /// When every provider had answered, in seconds since 1970; 0 if one
    /// had not.
    asked: u64,
    pub lyrics: Option<Lyrics>,
}

impl Entry {
    /// Whether there is nothing better to be had yet.
    pub fn is_settled(&self, now: SystemTime) -> bool {
        let asked = UNIX_EPOCH + Duration::from_secs(self.asked);
        self.lyrics.as_ref().is_some_and(Lyrics::by_word)
            || now.duration_since(asked).unwrap_or_default() < ASK_AGAIN
    }
}

pub fn default_path() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CACHE_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".cache"),
    };
    Some(base.join("gniri/lyrics"))
}

/// The directory, or nothing to keep anything in.
pub struct Cache(pub Option<PathBuf>);

impl Cache {
    fn file(&self, song: &Song) -> Option<PathBuf> {
        let length = song.length.as_secs().to_string();
        let parts = [
            &song.title,
            &song.artist,
            song.album.as_deref().unwrap_or_default(),
            &length,
        ];
        // FNV-1a: the name has to be the same the next time gniri runs.
        let hash = parts
            .join("\0")
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
            });
        Some(self.0.as_ref()?.join(format!("{hash:016x}.json")))
    }

    pub fn read(&self, song: &Song) -> Option<Entry> {
        let path = self.file(song)?;
        let entry: Entry = serde_json::from_str(&fs::read_to_string(&path).ok()?).ok()?;
        if entry.song != *song {
            return None;
        }
        // It is used: see `forget_unused`.
        let _ = fs::File::options()
            .append(true)
            .open(path)
            .and_then(|file| file.set_modified(SystemTime::now()));
        Some(entry)
    }

    /// Keeps what was found. `settled` if every provider has answered.
    pub fn write(&self, song: &Song, lyrics: Option<&Lyrics>, settled: bool) {
        let Some(path) = self.file(song) else {
            return;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let entry = Entry {
            song: song.clone(),
            asked: if settled { now.as_secs() } else { 0 },
            lyrics: lyrics.cloned(),
        };
        if let Err(error) = write(&path, &entry) {
            eprintln!("gniri: lyrics: cannot write {}: {error}", path.display());
        }
    }

    pub fn forget_unused(&self, now: SystemTime) {
        let files = self.0.as_ref().and_then(|path| fs::read_dir(path).ok());
        for file in files.into_iter().flatten().flatten() {
            let used = file.metadata().and_then(|file| file.modified());
            let unused = used.is_ok_and(|used| {
                now.duration_since(used)
                    .is_ok_and(|unused| unused > FORGET_UNUSED)
            });
            if unused && file.path().extension().is_some_and(|end| end == "json") {
                let _ = fs::remove_file(file.path());
            }
        }
    }
}

/// Whole or not at all. What somebody listens to is theirs alone to read.
fn write(path: &Path, entry: &Entry) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
    }
    let partial = path.with_extension("partial");
    fs::write(&partial, serde_json::to_vec(entry)?)?;
    fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    use super::super::format;
    use super::*;

    #[test]
    fn keeps_what_was_found_until_it_is_worth_asking_again() {
        let directory =
            std::env::temp_dir().join(format!("gniri-lyrics-cache-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        let cache = Cache(Some(directory.clone()));
        let song = Song {
            title: "Low Tide".to_owned(),
            artist: "Marlow Fen".to_owned(),
            album: None,
            length: Duration::from_millis(214_500),
        };
        let parse = |text: &str| Lyrics::new(format::lrc(text), song.length);
        let lines = parse("[00:01.00]One\n[00:02.00]Two");
        let words = parse("[00:01.00]<00:01.00>One\n[00:02.00]<00:02.00>Two");
        assert!(lines.is_some() && words.is_some());
        let now = SystemTime::now();
        let later = now + ASK_AGAIN + DAY;

        assert!(cache.read(&song).is_none());
        cache.write(&song, None, true);
        let entry = cache.read(&song).unwrap();
        assert_eq!(entry.lyrics, None);
        assert!(entry.is_settled(now) && !entry.is_settled(later));

        cache.write(&song, lines.as_ref(), false);
        let entry = cache.read(&song).unwrap();
        assert_eq!(entry.lyrics, lines);
        assert!(!entry.is_settled(now), "a provider had not answered");

        cache.write(&song, words.as_ref(), false);
        let entry = cache.read(&song).unwrap();
        assert_eq!(entry.lyrics, words);
        assert!(entry.is_settled(later), "there is nothing better");

        let other = Song {
            title: "High Tide".to_owned(),
            ..song.clone()
        };
        assert!(cache.read(&other).is_none());

        cache.forget_unused(now + DAY * 100);
        assert!(cache.read(&song).is_some());
        cache.forget_unused(now + DAY * 200);
        assert!(cache.read(&song).is_none());
        let _ = fs::remove_dir_all(directory);
    }
}
