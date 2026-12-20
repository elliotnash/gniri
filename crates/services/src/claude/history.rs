// SPDX-License-Identifier: GPL-3.0-or-later

//! Past sessions, from the transcripts in `<claude dir>/projects/*/*.jsonl`.
//!
//! A transcript can run to many megabytes; its title is a line of its own,
//! written again as it changes, and the folder is on every message. So only
//! the start and the end of each file are read, and only files that changed
//! since the last look.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::Past;

const HEAD: u64 = 64 * 1024;
const TAIL: u64 = 256 * 1024;
/// Transcripts older than this are left out.
const KEPT: Duration = Duration::from_secs(120 * 24 * 60 * 60);
const MOST: usize = 400;

#[derive(Default)]
pub struct Index {
    files: HashMap<PathBuf, (SystemTime, u64, Option<Past>)>,
}

impl Index {
    /// The past sessions, most recent first, and the folders they ran in.
    pub fn scan(&mut self, projects: &Path) -> (Vec<Past>, Vec<PathBuf>) {
        let now = SystemTime::now();
        let mut seen = HashSet::new();
        for project in std::fs::read_dir(projects).into_iter().flatten().flatten() {
            for file in std::fs::read_dir(project.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = file.path();
                if path.extension().is_none_or(|ext| ext != "jsonl") {
                    continue;
                }
                let Ok(metadata) = file.metadata() else {
                    continue;
                };
                let Ok(modified) = metadata.modified() else {
                    continue;
                };
                if now.duration_since(modified).unwrap_or_default() > KEPT {
                    continue;
                }
                let size = metadata.len();
                let fresh = self
                    .files
                    .get(&path)
                    .is_some_and(|(time, length, _)| *time == modified && *length == size);
                if !fresh {
                    let past = read(&path, modified);
                    self.files.insert(path.clone(), (modified, size, past));
                }
                seen.insert(path);
            }
        }
        self.files.retain(|path, _| seen.contains(path));

        let mut past: Vec<Past> = self
            .files
            .values()
            .filter_map(|(_, _, past)| past.clone())
            .collect();
        past.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.id.cmp(&b.id)));
        past.truncate(MOST);

        let mut projects: Vec<PathBuf> = Vec::new();
        for entry in &past {
            if !projects.contains(&entry.cwd) && entry.cwd.is_dir() {
                projects.push(entry.cwd.clone());
            }
        }
        (past, projects)
    }
}

fn read(path: &Path, modified: SystemTime) -> Option<Past> {
    let id = path.file_stem()?.to_string_lossy().into_owned();
    let mut file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let mut head = Vec::new();
    (&mut file).take(HEAD).read_to_end(&mut head).ok()?;
    let mut tail = Vec::new();
    if length > HEAD {
        file.seek(SeekFrom::Start(length.saturating_sub(TAIL).max(HEAD)))
            .ok()?;
        file.take(TAIL).read_to_end(&mut tail).ok()?;
    }
    let lines = || {
        String::from_utf8_lossy(&head)
            .lines()
            .chain(String::from_utf8_lossy(&tail).lines())
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect::<Vec<Value>>()
    };
    let lines = lines();

    let mut cwd = None;
    let (mut custom, mut agent, mut ai, mut prompt) = (None, None, None, None);
    for line in &lines {
        let text = |key: &str| line.get(key).and_then(Value::as_str).map(str::to_owned);
        if cwd.is_none() {
            cwd = text("cwd").filter(|cwd| !cwd.is_empty());
        }
        // A program's run (`claude -p`, the Agent SDK) is nobody's to resume.
        if text("entrypoint").is_some_and(|entrypoint| entrypoint.starts_with("sdk")) {
            return None;
        }
        match line.get("type").and_then(Value::as_str) {
            Some("custom-title") => custom = text("customTitle").or(custom),
            Some("agent-name") => agent = text("agentName").or(agent),
            Some("ai-title") => ai = text("aiTitle").or(ai),
            Some("last-prompt") => prompt = text("lastPrompt").or(prompt),
            _ => {}
        }
    }
    let title = custom
        .or(agent)
        .or(ai)
        .or_else(|| prompt.map(|prompt| one_line(&prompt, 80)))?;
    Some(Past {
        id,
        title: title.trim().to_owned(),
        cwd: PathBuf::from(cwd?),
        modified: modified
            .duration_since(UNIX_EPOCH)
            .map(|since| since.as_secs() as i64)
            .unwrap_or_default(),
    })
}

/// The first line of `text`, cut to `most` characters.
pub fn one_line(text: &str, most: usize) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let mut cut: String = line.trim().chars().take(most).collect();
    if line.trim().chars().count() > most {
        cut.push('…');
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_come_from_a_rename_then_an_agent_name_then_claude_then_the_prompt() {
        let root =
            std::env::temp_dir().join(format!("gniri-claude-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let project = root.join("-home-u-Code-gniri");
        std::fs::create_dir_all(&project).unwrap();
        let folder = std::env::temp_dir();
        let cwd = folder.to_string_lossy();
        let write = |id: &str, lines: &[String]| {
            std::fs::write(project.join(format!("{id}.jsonl")), lines.join("\n")).unwrap();
        };
        let user = format!(r#"{{"type":"user","cwd":"{cwd}","message":{{}}}}"#);
        write(
            "renamed",
            &[
                user.clone(),
                r#"{"type":"ai-title","aiTitle":"Claude's"}"#.to_owned(),
                r#"{"type":"custom-title","customTitle":"Mine"}"#.to_owned(),
            ],
        );
        write(
            "titled",
            &[
                user.clone(),
                r#"{"type":"ai-title","aiTitle":"First"}"#.to_owned(),
                r#"{"type":"ai-title","aiTitle":"Second"}"#.to_owned(),
            ],
        );
        write(
            "prompted",
            &[
                user.clone(),
                r#"{"type":"last-prompt","lastPrompt":"\nwhy is the sky blue"}"#.to_owned(),
            ],
        );
        write("empty", std::slice::from_ref(&user));
        write(
            "scripted",
            &[
                r#"{"type":"user","cwd":"/","entrypoint":"sdk-cli"}"#.to_owned(),
                r#"{"type":"ai-title","aiTitle":"A script's"}"#.to_owned(),
            ],
        );

        let mut index = Index::default();
        let (past, projects) = index.scan(&root);
        let mut titles: Vec<(&str, &str)> = past
            .iter()
            .map(|past| (past.id.as_str(), past.title.as_str()))
            .collect();
        titles.sort_unstable();
        assert_eq!(
            titles,
            [
                ("prompted", "why is the sky blue"),
                ("renamed", "Mine"),
                ("titled", "Second")
            ]
        );
        assert_eq!(projects, [folder]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn one_line_cuts_long_text() {
        assert_eq!(one_line("  \n abc def \nmore", 3), "abc…");
        assert_eq!(one_line("abc", 3), "abc");
    }
}
