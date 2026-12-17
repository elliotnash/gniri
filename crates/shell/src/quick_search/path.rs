// SPDX-License-Identifier: GPL-3.0-or-later

//! A path pasted or typed into the quick search, and the file or folder it
//! leads to.
//!
//! Only a path that says where it starts is one: from the root, from the
//! home folder (`~`) or as a `file://` address.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::services::Services;

/// What is known of the path that is typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Lookup {
    #[default]
    NotAPath,
    Pending,
    /// `None` if nothing near it exists either.
    Done(Option<Place>),
}

impl Lookup {
    pub fn of(query: &str) -> Self {
        if candidates(query, &glib::home_dir()).is_empty() {
            Self::NotAPath
        } else {
            Self::Pending
        }
    }
}

/// A file or folder that a path leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    /// The rest of the path, where `path` is only the nearest folder that
    /// exists.
    pub missing: Option<String>,
    /// As `gio::Icon` writes it.
    pub icon: Option<String>,
    /// Whether an application opens files like it.
    pub opens: bool,
}

impl Place {
    fn at(path: &Path, missing: Option<String>) -> Self {
        let info = gio::File::for_path(path)
            .query_info(
                "standard::icon,standard::content-type",
                gio::FileQueryInfoFlags::NONE,
                gio::Cancellable::NONE,
            )
            .ok();
        Self {
            path: path.to_owned(),
            missing,
            icon: info
                .as_ref()
                .and_then(|info| info.icon())
                .and_then(|icon| IconExt::to_string(&icon))
                .map(Into::into),
            opens: info
                .and_then(|info| info.content_type())
                .is_some_and(|kind| gio::AppInfo::default_for_type(&kind, false).is_some()),
        }
    }

    pub fn name(&self) -> String {
        self.path.file_name().map_or_else(
            || self.path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    /// Where it is, or what is missing from it.
    pub fn description(&self, home: &Path) -> Option<String> {
        match &self.missing {
            Some(missing) => Some(format!("“{missing}” was not found in this folder")),
            None => self.path.parent().map(|folder| shown(folder, home)),
        }
    }

    /// Opens it with its application. What no application opens is shown in
    /// Files instead, as everything is with `in_files`.
    pub fn open(&self, services: &Services, in_files: bool) {
        let uri = gio::File::for_path(&self.path).uri();
        if self.opens && !in_files {
            // Not xdg-open: outside the desktops it knows it gives a file
            // without an application to the web browser.
            services.launch(&["gio", "open", &uri]);
            return;
        }
        let uris = [uri.as_str()].to_variant().print(false);
        services.launch(&[
            "gdbus",
            "call",
            "--session",
            "--dest",
            "org.freedesktop.FileManager1",
            "--object-path",
            "/org/freedesktop/FileManager1",
            "--method",
            "org.freedesktop.FileManager1.ShowItems",
            &uris,
            "''",
        ]);
    }
}

/// A path as it is written for people, with `~` for the home folder.
fn shown(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => Path::new("~").join(rest),
        Err(_) => path.to_owned(),
    }
    .components()
    .collect::<PathBuf>()
    .display()
    .to_string()
}

/// The paths `query` may mean: as it is written, then as a shell reads it,
/// without quotes and backslashes.
fn candidates(query: &str, home: &Path) -> Vec<PathBuf> {
    let query = query.trim();
    let unquoted = glib::shell_unquote(query)
        .ok()
        .and_then(|text| text.into_string().ok());
    let mut paths: Vec<PathBuf> = [Some(query.to_owned()), unquoted]
        .into_iter()
        .flatten()
        .filter_map(|text| absolute(&text, home))
        .collect();
    paths.dedup();
    paths
}

fn absolute(text: &str, home: &Path) -> Option<PathBuf> {
    let path = if text.starts_with("file://") {
        glib::filename_from_uri(text).ok()?.0
    } else if let Some(rest) = text.strip_prefix('~') {
        if !rest.is_empty() && !rest.starts_with('/') {
            return None;
        }
        home.join(rest.trim_start_matches('/'))
    } else {
        PathBuf::from(text)
    };
    path.is_absolute().then(|| path.components().collect())
}

/// What is at the first of `candidates` that exists, or else the nearest
/// folder to the last. The root is near everything and so says nothing.
fn find(candidates: &[PathBuf]) -> Option<Place> {
    if let Some(path) = candidates.iter().find(|path| path.exists()) {
        return Some(Place::at(path, None));
    }
    let wanted = candidates.last()?;
    let folder = wanted.ancestors().skip(1).find(|path| path.is_dir())?;
    folder.parent()?;
    let missing = wanted.strip_prefix(folder).ok()?;
    Some(Place::at(folder, Some(missing.display().to_string())))
}

/// Finds what `query` leads to, on another thread: a network folder can
/// take long to answer.
pub fn look_up(services: &Rc<Services>, query: &str) {
    let candidates = candidates(query, &glib::home_dir());
    let (services, query) = (Rc::clone(services), query.to_owned());
    glib::spawn_future_local(async move {
        let place = gio::spawn_blocking(move || find(&candidates))
            .await
            .ok()
            .flatten();
        services
            .quick_search
            .update(|state| state.found(&query, place));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(query: &str) -> Vec<String> {
        candidates(query, Path::new("/home/user"))
            .iter()
            .map(|path| path.display().to_string())
            .collect()
    }

    #[test]
    fn a_path_starts_at_the_root_or_the_home_folder() {
        assert_eq!(read("/etc/fstab"), ["/etc/fstab"]);
        assert_eq!(read("  /srv/a b/\n"), ["/srv/a b"]);
        assert_eq!(read("~"), ["/home/user"]);
        assert_eq!(read("~/Code/"), ["/home/user/Code"]);
        assert_eq!(read("file:///srv/a%20b"), ["/srv/a b"]);
        for other in [
            "",
            "Documents",
            "Documents/notes.txt",
            "./notes.txt",
            "../notes.txt",
            "12/4",
            "~5",
            "~root/x",
            "https://example.com/a",
        ] {
            assert!(read(other).is_empty(), "{other:?}");
        }
    }

    #[test]
    fn a_path_copied_from_a_shell_loses_its_quotes_and_backslashes() {
        assert_eq!(read("'/srv/a b'"), ["/srv/a b"]);
        assert_eq!(read("\"/srv/a b\""), ["/srv/a b"]);
        assert_eq!(read(r"/srv/a\ b"), [r"/srv/a\ b", "/srv/a b"]);
        assert_eq!(read("/srv/it's"), ["/srv/it's"]);
    }

    #[test]
    fn what_is_missing_leads_to_the_nearest_folder() {
        let root = std::env::temp_dir().join(format!("gniri-path-{}", std::process::id()));
        std::fs::create_dir_all(root.join("a b")).unwrap();
        std::fs::write(root.join("a b/file.txt"), "").unwrap();
        let find = |rest: &str| {
            let place = find(&candidates(
                &format!("{}/{rest}", root.display()),
                Path::new("/home/user"),
            ))
            .unwrap();
            let path = place.path.strip_prefix(&root).unwrap().to_owned();
            (path.display().to_string(), place.missing)
        };
        assert_eq!(find("a b/file.txt"), ("a b/file.txt".to_owned(), None));
        assert_eq!(find(r"a\ b"), ("a b".to_owned(), None));
        assert_eq!(
            find("a b/old/x.txt"),
            ("a b".to_owned(), Some("old/x.txt".to_owned()))
        );
        assert_eq!(
            find("a b/file.txt/x"),
            ("a b".to_owned(), Some("file.txt/x".to_owned()))
        );
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(super::find(&[PathBuf::from("/no-such-folder/x")]), None);
    }

    #[test]
    fn a_place_is_described_by_where_it_is() {
        let place = |path: &str, missing: Option<&str>| Place {
            path: PathBuf::from(path),
            missing: missing.map(str::to_owned),
            icon: None,
            opens: true,
        };
        let home = Path::new("/home/user");
        let described = |place: Place| (place.name(), place.description(home));
        assert_eq!(
            described(place("/home/user/Code/shell", None)),
            ("shell".to_owned(), Some("~/Code".to_owned()))
        );
        assert_eq!(
            described(place("/home/user/Code", None)).1.as_deref(),
            Some("~")
        );
        assert_eq!(
            described(place("/home/user", None)),
            ("user".to_owned(), Some("/home".to_owned()))
        );
        assert_eq!(described(place("/", None)), ("/".to_owned(), None));
        assert_eq!(
            described(place("/srv", Some("a/b"))).1.as_deref(),
            Some("“a/b” was not found in this folder")
        );
    }
}
