// SPDX-License-Identifier: GPL-3.0-or-later

//! What the shell itself changes and has to find again when it next
//! starts: how the applications are arranged, how much each is used and
//! what it was searched for with, the search categories that were hidden, and the switches GNOME keeps in
//! settings of its own.
//!
//! One TOML file, `$XDG_STATE_HOME/gniri/state.toml`. It is the shell's to
//! write, where the config file is the user's: nothing in it is meant to
//! be edited by hand, though nothing breaks if it is, or if it is deleted.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use gniri_core::files;
use serde::{Deserialize, Serialize};

use crate::apps::{Choices, Layout, Usage};
use crate::caffeine;
use crate::thread;
use crate::tray::Arrangement;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Saved {
    /// Do Not Disturb is on (GNOME: `show-banners`, the other way round).
    pub do_not_disturb: bool,
    /// Night Light is on (GNOME: `night-light-enabled`).
    pub night_light: bool,
    /// Caffeine is on, where the config file has it come back on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caffeine: Option<caffeine::On>,
    /// The arrangement of the app grid and the dash, once anything in it
    /// has been dragged. Absent, it is GNOME's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apps: Option<Layout>,
    /// Search providers that "Hide Search Category" took out of the
    /// searches, by desktop entry id.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub search_hidden: Vec<String>,
    /// How much each application has been used lately.
    #[serde(skip_serializing_if = "is_unused")]
    pub usage: Usage,
    /// Which applications were opened from a search, by what was typed.
    #[serde(skip_serializing_if = "Choices::is_empty")]
    pub choices: Choices,
    /// Where the applications' indicators were dragged to.
    #[serde(skip_serializing_if = "Arrangement::is_empty")]
    pub tray: Arrangement,
}

fn is_unused(usage: &Usage) -> bool {
    usage.0.is_empty()
}

/// `$XDG_STATE_HOME/gniri/state.toml`, falling back to `~/.local/state`.
pub fn default_path() -> Option<PathBuf> {
    Some(files::base_dir("XDG_STATE_HOME", ".local/state")?.join("gniri/state.toml"))
}

/// Reads the file. One that is not there gives the defaults; so does one
/// that cannot be read or understood.
pub fn load(path: &Path) -> Saved {
    read(path).unwrap_or_else(|error| {
        eprintln!("gniri: cannot read {}: {error}", path.display());
        Saved::default()
    })
}

/// Reads the file, setting one that cannot be understood aside under another
/// name first: [`keep`] must not write over the only copy of an arrangement
/// someone made. An error means that the file is still there.
fn read(path: &Path) -> std::io::Result<Saved> {
    let bytes = match std::fs::read(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Saved::default()),
        bytes => bytes?,
    };
    match toml::from_slice(&bytes) {
        Ok(saved) => Ok(saved),
        Err(error) => {
            let aside = path.with_extension("toml.unreadable");
            eprintln!(
                "gniri: {} makes no sense ({}); starting afresh and keeping it as {}",
                path.display(),
                error.message(),
                aside.display()
            );
            std::fs::rename(path, aside)?;
            Ok(Saved::default())
        }
    }
}

pub fn save(path: &Path, saved: &Saved) -> std::io::Result<()> {
    let text = toml::to_string(saved).map_err(std::io::Error::other)?;
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    files::replace(path, text)
}

pub type Change = Box<dyn FnOnce(&mut Saved) + Send>;

/// Makes the changes it is sent to the file, on a thread of its own. Those
/// that come together are written together.
pub fn keep(path: PathBuf) -> mpsc::Sender<Change> {
    let (changes, queue) = mpsc::channel::<Change>();
    let write = move || {
        while let Ok(first) = queue.recv() {
            let changes: Vec<Change> = std::iter::once(first).chain(queue.try_iter()).collect();
            let mut saved = match read(&path) {
                Ok(saved) => saved,
                Err(error) => {
                    eprintln!("gniri: not writing {}: {error}", path.display());
                    continue;
                }
            };
            for change in changes {
                change(&mut saved);
            }
            if let Err(error) = save(&path, &saved) {
                eprintln!("gniri: cannot write {}: {error}", path.display());
            }
        }
    };
    thread::spawn("state", write);
    changes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::{Entry, Folder};

    fn directory(name: &str) -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("gniri-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        directory
    }

    #[test]
    fn changes_are_kept_and_leave_the_rest_alone() {
        let directory = directory("keep");
        let path = directory.join("gniri/state.toml");
        let changes = keep(path.clone());
        let send = |change: Change| changes.send(change).expect("the thread runs");
        send(Box::new(|saved| saved.night_light = true));
        send(Box::new(|saved| saved.do_not_disturb = true));
        send(Box::new(|saved| saved.do_not_disturb = false));
        send(Box::new(|saved| {
            saved.search_hidden = vec!["org.gnome.Software".to_owned()];
        }));
        let wanted = Saved {
            night_light: true,
            search_hidden: vec!["org.gnome.Software".to_owned()],
            ..Saved::default()
        };
        let began = std::time::Instant::now();
        while load(&path) != wanted {
            assert!(
                began.elapsed().as_secs() < 5,
                "not written: {:?}",
                load(&path)
            );
            std::thread::yield_now();
        }
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn what_is_saved_is_read_back() {
        let directory = directory("round-trip");
        let path = directory.join("gniri/state.toml");
        assert_eq!(load(&path), Saved::default(), "no file yet");

        let saved = Saved {
            do_not_disturb: true,
            night_light: false,
            caffeine: Some(caffeine::On {
                timer: Some(caffeine::Timer {
                    length: 900,
                    ends: 1_766_000_900,
                }),
            }),
            apps: Some(Layout {
                favorites: None,
                grid: vec![
                    Entry::App("org.gnome.Maps".to_owned()),
                    Entry::Folder {
                        folder: "folder-1".to_owned(),
                    },
                ],
                folders: vec![Folder {
                    id: "folder-1".to_owned(),
                    name: "Games".to_owned(),
                    apps: vec!["org.gnome.Chess".to_owned()],
                    ..Folder::default()
                }],
            }),
            search_hidden: vec!["org.gnome.Software".to_owned()],
            usage: {
                let mut usage = Usage::default();
                usage.note("org.gnome.Nautilus", 1_766_000_000);
                usage
            },
            choices: {
                let mut choices = Choices::default();
                choices.note("text ed", "org.gnome.TextEditor", 1_766_000_000);
                choices
            },
            tray: crate::tray::Arrangement {
                bar: vec!["solaar".to_owned()],
                overflow: vec!["com.automattic.Beeper".to_owned()],
            },
        };
        save(&path, &saved).unwrap();
        assert_eq!(load(&path), saved);
        // On until it is switched off: a table with nothing in it.
        let saved = Saved {
            caffeine: Some(caffeine::On::default()),
            ..Saved::default()
        };
        save(&path, &saved).unwrap();
        assert_eq!(load(&path), saved);
        // Nothing arranged: nothing written about it, and GNOME's own
        // arrangement stays the default as it changes between releases.
        save(&path, &Saved::default()).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for absent in [
            "caffeine",
            "apps",
            "search_hidden",
            "usage",
            "choices",
            "tray",
        ] {
            assert!(!text.contains(absent), "{absent} in {text}");
        }
        // A file from before these were kept reads as it did.
        std::fs::write(&path, "do_not_disturb = true\n").unwrap();
        assert_eq!(
            load(&path),
            Saved {
                do_not_disturb: true,
                ..Saved::default()
            }
        );
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_file_that_makes_no_sense_is_set_aside() {
        let directory = directory("unreadable");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("state.toml");
        let aside = directory.join("state.toml.unreadable");
        for nonsense in [&b"do_not_disturb = \"perhaps\""[..], b"apps = \"\xff\""] {
            std::fs::write(&path, nonsense).unwrap();
            assert_eq!(load(&path), Saved::default());
            assert!(!path.exists());
            assert_eq!(std::fs::read(&aside).unwrap(), nonsense);
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        use std::os::unix::fs::PermissionsExt;
        let directory = directory("forbidden");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("state.toml");
        std::fs::write(&path, "night_light = true\n").unwrap();
        let permissions = |mode| std::fs::set_permissions(&path, PermissionsExt::from_mode(mode));
        permissions(0o000).unwrap();
        if std::fs::read(&path).is_err() {
            assert_eq!(load(&path), Saved::default());
            let changes = keep(path.clone());
            changes
                .send(Box::new(|saved| saved.do_not_disturb = true))
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            permissions(0o600).unwrap();
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                "night_light = true\n"
            );
        }
        std::fs::remove_dir_all(directory).unwrap();
    }
}
