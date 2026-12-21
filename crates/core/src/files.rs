// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::{Path, PathBuf};

fn directory(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .filter(|directory| !directory.is_empty())
        .map(PathBuf::from)
}

/// One of the XDG base directories: `$variable`, else `fallback` in the
/// home directory.
pub fn base_dir(variable: &str, fallback: &str) -> Option<PathBuf> {
    directory(variable).or_else(|| Some(directory("HOME")?.join(fallback)))
}

pub fn runtime_dir() -> Option<PathBuf> {
    directory("XDG_RUNTIME_DIR")
}

/// Whether there is a `program` on `PATH`, or at that path if it is one.
pub fn on_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// Writes a file whole or not at all: beside it first, then moved into its
/// place.
pub fn replace(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    let partial = path.with_added_extension("partial");
    std::fs::write(&partial, contents)?;
    std::fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_replaced_and_nothing_is_left_beside_it() {
        let directory = std::env::temp_dir().join(format!("gniri-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("state.toml");
        for contents in ["first", "second"] {
            replace(&path, contents).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), contents);
        }
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn a_program_is_a_name_or_a_path() {
        assert!(on_path("sh") && on_path("/bin/sh"));
        assert!(!on_path("gniri-no-such-program") && !on_path("/bin/gniri-no-such-program"));
    }
}
