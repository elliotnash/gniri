// SPDX-License-Identifier: GPL-3.0-or-later

//! An `XDG_RUNTIME_DIR` of a test session's own.
//!
//! A private session bus is not enough: what is started on it finds its files
//! through `XDG_RUNTIME_DIR`. A document portal started by a test mounted its
//! file system over the user's and took it away at the end, so that their
//! Flatpak applications could no longer open files.

use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};

fn of_the_user() -> Result<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("XDG_RUNTIME_DIR is not set"))
}

/// As a path: a name alone is looked for in the runtime directory of whoever
/// reads it.
pub fn user_wayland_socket() -> Result<Option<PathBuf>> {
    let Some(display) = std::env::var_os("WAYLAND_DISPLAY").filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    // It may be a path already, which `join` keeps.
    Ok(Some(of_the_user()?.join(display)))
}

/// Followed by the ID of the process that made the directory, and a number.
const PREFIX: &str = "gniri-test-";

/// Removed when dropped, so it has to outlive the session's processes.
pub struct RuntimeDir {
    path: PathBuf,
}

impl RuntimeDir {
    /// Inside the user's: that is on a tmpfs, goes at logout whatever
    /// happens, and has a short path, as sockets need.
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

    /// The user's sound server, which is found through `XDG_RUNTIME_DIR` too,
    /// stays within reach: a session without a fixture shows the real volume.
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
        // What ran on the session's bus ends a moment after the session, and
        // may still be taking its files away.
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

/// Those of runs that were killed before they could do it themselves.
fn remove_abandoned(parent: &Path) {
    remove_of(parent, |process| {
        !Path::new(&format!("/proc/{process}")).exists()
    });
}

/// Whoever still holds one.
pub fn remove_own() {
    if let Ok(parent) = of_the_user() {
        remove_of(&parent, |process| process == std::process::id());
    }
}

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

/// Removes a directory, but never what is mounted in it. `fs::remove_dir_all`
/// goes into mounts, and behind the document portal's are the user's own
/// files.
fn remove(directory: &Path) -> std::io::Result<()> {
    // One that something is mounted on is never removed here, so a mount
    // point is not read as a plain directory below.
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

/// One that cannot be looked at counts: so it is with a FUSE mount whose
/// process was killed.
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
