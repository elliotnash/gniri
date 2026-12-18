// SPDX-License-Identifier: GPL-3.0-or-later

//! niri-computer-use, the MCP server that lets agents drive the desktop.
//!
//! One agent at a time holds its lease. The server names the holder in
//! `lease.json` (`{pid, label, since, pending}`, empty while nobody holds
//! it) and the action under way in `live.json`, both in
//! `$XDG_RUNTIME_DIR/niri-computer-use/<niri's socket's name>/`. The label
//! ends with the pid of the server the session started, whose parent is the
//! session; the lease's own pid is that server's, or the engine's when the
//! servers share one.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::Lease;
use super::registry::Proc;

#[derive(Deserialize)]
struct Holder {
    pid: u32,
    label: String,
    #[serde(default)]
    since: String,
    #[serde(default)]
    pending: bool,
}

#[derive(Deserialize)]
struct Live {
    session: String,
    tool: String,
    ts: String,
    phase: String,
}

/// The directory of the niri instance the shell runs under.
pub fn dir() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let socket = PathBuf::from(std::env::var_os("NIRI_SOCKET")?);
    let stem = socket.file_stem()?.to_owned();
    Some(PathBuf::from(runtime).join("niri-computer-use").join(stem))
}

pub fn read(dir: &Path, proc: &Proc) -> Option<Lease> {
    let text = std::fs::read_to_string(dir.join("lease.json")).ok()?;
    let holder: Holder = serde_json::from_str(&text).ok()?;
    let holder_process = proc.process(holder.pid)?;
    let server = holder
        .label
        .rsplit_once('/')
        .and_then(|(_, pid)| pid.parse().ok())
        .and_then(|pid| proc.process(pid))
        .unwrap_or(holder_process);
    let live = std::fs::read_to_string(dir.join("live.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Live>(&text).ok())
        .filter(|live| live.session == holder.label && live.ts >= holder.since);
    Some(Lease {
        session: Some(server.parent).filter(|parent| *parent > 1),
        label: holder.label,
        pending: holder.pending,
        acting: live.as_ref().is_some_and(|live| live.phase != "end"),
        tool: live.map(|live| live.tool),
    })
}

#[cfg(test)]
mod tests {
    use super::super::registry::tests::Fake;
    use super::*;

    #[test]
    fn the_holder_and_what_it_does_now() {
        let fake = Fake::new("computer-use");
        let dir = fake.root.join("ncu");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(read(&dir, &fake.proc()), None);

        fake.process(77, "niri-computer-use", 'S', 100);
        std::fs::write(
            dir.join("lease.json"),
            r#"{"pid":77,"label":"claude-code/77","since":"2026-12-17T10:00:00Z"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("live.json"),
            r#"{"pid":77,"call":3,"session":"claude-code/77","tool":"click","ts":"2026-12-17T10:00:05Z","phase":"aim","args":{}}"#,
        )
        .unwrap();
        let lease = read(&dir, &fake.proc()).unwrap();
        assert_eq!(lease.session, Some(100));
        assert_eq!(lease.tool.as_deref(), Some("click"));
        assert!(lease.acting && !lease.pending);

        // An action from before the lease was taken is not this one's.
        std::fs::write(
            dir.join("live.json"),
            r#"{"pid":77,"call":3,"session":"claude-code/77","tool":"click","ts":"2026-12-17T09:00:00Z","phase":"end"}"#,
        )
        .unwrap();
        let lease = read(&dir, &fake.proc()).unwrap();
        assert_eq!(lease.tool, None);

        // A shared engine holds the lease for the server the label names.
        fake.process(90, "exe", 'S', 1);
        fake.process(78, "niri-computer-use", 'S', 101);
        std::fs::write(
            dir.join("lease.json"),
            r#"{"pid":90,"label":"claude-code/78","since":"2026-12-17T10:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(read(&dir, &fake.proc()).unwrap().session, Some(101));

        // Empty while nobody holds it; a dead holder holds nothing.
        std::fs::write(dir.join("lease.json"), "").unwrap();
        assert_eq!(read(&dir, &fake.proc()), None);
    }
}
