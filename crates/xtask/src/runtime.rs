// SPDX-License-Identifier: GPL-3.0-or-later

//! An `XDG_RUNTIME_DIR` of a test session's own.
//!
//! A private session bus is not enough to keep a nested session apart from
//! the user's. What is started on that bus still finds its files through
//! `XDG_RUNTIME_DIR`, and the document portal mounts its file system there,
//! at `doc`: one started by a test took the place of the user's, and took
//! the mount away when the test ended, so that their Flatpak applications
//! could no longer open files. In a directory of its own it mounts beside
//! the user's.

use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};

/// The runtime directory of the session around this process.
fn of_the_user() -> Result<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("XDG_RUNTIME_DIR is not set"))
}

/// The Wayland socket of the session around this process, as a path: a
/// name alone is looked for in the runtime directory of whoever reads it.
/// `None` if `WAYLAND_DISPLAY` is not set.
pub fn user_wayland_socket() -> Result<Option<PathBuf>> {
    let Some(display) = std::env::var_os("WAYLAND_DISPLAY").filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    // The display may itself be a path already, which `join` keeps.
    Ok(Some(of_the_user()?.join(display)))
}

/// What the directories are called, before the process that made them and a
/// number.
const PREFIX: &str = "gniri-test-";

/// A runtime directory for one session. Dropping it removes it, so it has
/// to outlive the session's processes.
pub struct RuntimeDir {
    path: PathBuf,
}

impl RuntimeDir {
    /// Creates one inside the user's: that is on a tmpfs, goes at logout
    /// whatever happens, and is a short path, as those of sockets have to be.
    pub fn create() -> Result<Self> {
        let parent = of_the_user()?;
        remove_abandoned(&parent);
        Self::create_in(&parent)
    }

    fn create_in(parent: &Path) -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let path = parent.join(format!(
            "{PREFIX}{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .with_context(|| format!("creating {}", path.display()))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Makes `command` run in this directory, with the user's sound server
    /// still within its reach: that is found through `XDG_RUNTIME_DIR` too,
    /// and a session without a fixture shows the real volume.
    pub fn apply(&self, command: &mut Command) {
        command.env("XDG_RUNTIME_DIR", &self.path);
        let Ok(user) = of_the_user() else {
            return;
        };
        let pulse = user.join("pulse/native");
        if std::env::var_os("PULSE_SERVER").is_none() && pulse.exists() {
            command.env("PULSE_SERVER", format!("unix:{}", pulse.display()));
        }
        if std::env::var_os("PIPEWIRE_RUNTIME_DIR").is_none() {
            command.env("PIPEWIRE_RUNTIME_DIR", &user);
        }
    }
}

impl Drop for RuntimeDir {
    fn drop(&mut self) {
        // What ran on the session's bus ends when the bus does, a moment
        // after the session, and may still be taking its files away.
        let mut result = Ok(());
        for _ in 0..20 {
            result = remove(&self.path);
            if result.is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Err(error) = result {
            eprintln!("xtask: cannot remove {}: {error}", self.path.display());
        }
    }
}

/// Removes the directories of runs that were killed before they could do it
/// themselves.
fn remove_abandoned(parent: &Path) {
    remove_of(parent, |process| {
        !Path::new(&format!("/proc/{process}")).exists()
    });
}

/// Removes this process's directories, whoever still holds one.
pub fn remove_own() {
    if let Ok(parent) = of_the_user() {
        remove_of(&parent, |process| process == std::process::id());
    }
}

/// Removes the directories made by the processes `of` picks.
fn remove_of(parent: &Path, of: impl Fn(u32) -> bool) {
    for entry in fs::read_dir(parent).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let process = name
            .to_str()
            .and_then(|name| name.strip_prefix(PREFIX)?.split_once('-'))
            .and_then(|(process, _)| process.parse().ok());
        if process.is_some_and(&of) {
            let _ = remove(&entry.path());
        }
    }
}

/// Removes a directory and what is in it, but never what is mounted in it.
///
/// Not `fs::remove_dir_all`: that goes into mounts, and behind the document
/// portal's are the user's own files.
fn remove(directory: &Path) -> std::io::Result<()> {
    // An empty directory goes at once, and one that something is mounted
    // on does not, so a mount point is never read as a plain directory.
    match fs::remove_dir(directory) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(_) => {}
    }
    if is_mount_point(directory) {
        // Lazily: whoever mounted it may be gone, or still be at it.
        let _ = Command::new("fusermount3")
            .args(["-u", "-z", "--"])
            .arg(directory)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        return fs::remove_dir(directory);
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            remove(&entry.path())?;
        } else if let Err(error) = fs::remove_file(entry.path())
            && error.kind() != ErrorKind::NotFound
        {
            return Err(error);
        }
    }
    fs::remove_dir(directory)
}

/// Whether another file system is mounted on `directory`. One that cannot
/// be looked at counts: so it is with a FUSE mount whose process was killed.
fn is_mount_point(directory: &Path) -> bool {
    let device = |path: &Path| fs::symlink_metadata(path).map(|metadata| metadata.dev());
    match (device(directory), directory.parent().map(device)) {
        (Ok(own), Some(Ok(parents))) => own != parents,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn is_private_and_goes_with_its_contents() {
        let parent = std::env::temp_dir();
        let kept = parent.join(format!("gniri-runtime-kept-{}", std::process::id()));
        fs::create_dir_all(&kept).unwrap();
        fs::write(kept.join("file"), "").unwrap();

        let first = RuntimeDir::create_in(&parent).unwrap();
        let second = RuntimeDir::create_in(&parent).unwrap();
        assert_ne!(first.path(), second.path());
        let mode = fs::metadata(first.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);

        fs::create_dir_all(first.path().join("a/b")).unwrap();
        fs::write(first.path().join("a/b/file"), "").unwrap();
        symlink(&kept, first.path().join("link")).unwrap();
        let path = first.path().to_path_buf();
        drop(first);
        assert!(!path.exists());
        assert!(kept.join("file").exists());
        assert!(second.path().exists());

        fs::remove_dir_all(&kept).unwrap();
    }

    #[test]
    fn removes_only_what_dead_runs_left() {
        let parent = std::env::temp_dir().join(format!("gniri-runtime-{}", std::process::id()));
        // Above any process ID the kernel gives.
        let dead = parent.join(format!("{PREFIX}4294967295-0"));
        let other = parent.join("other");
        fs::create_dir_all(dead.join("dbus-1")).unwrap();
        fs::create_dir_all(&other).unwrap();
        let running = RuntimeDir::create_in(&parent).unwrap();
        remove_abandoned(&parent);
        assert!(!dead.exists());
        assert!(other.exists());
        assert!(running.path().exists());
        drop(running);
        fs::remove_dir_all(&parent).unwrap();
    }

    #[test]
    fn tells_a_mount_from_a_directory() {
        assert!(is_mount_point(Path::new("/proc")));
        assert!(!is_mount_point(Path::new(env!("CARGO_MANIFEST_DIR"))));
    }
}
