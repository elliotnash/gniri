// SPDX-License-Identifier: GPL-3.0-or-later

//! Starting this program again, as `gniri lock` or `gniri polkit`.

use std::path::{Path, PathBuf};

const RUNNING_COPY: &str = "/proc/self/exe";

/// This program's path, read at startup, before an update can move it.
pub fn path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from(RUNNING_COPY))
}

/// The file to start this program from, given its [`path`] at startup: that
/// path while a file is there, as after an update replaced it; once the
/// file has been moved or removed, the copy that runs.
pub fn file(path: &Path) -> &Path {
    if path.exists() {
        path
    } else {
        Path::new(RUNNING_COPY)
    }
}
