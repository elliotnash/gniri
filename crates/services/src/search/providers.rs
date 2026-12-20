// SPDX-License-Identifier: GPL-3.0-or-later

//! The search providers that are installed.
//!
//! A provider is an application that installs a key file under
//! `gnome-shell/search-providers/` naming a bus name and an object, on which
//! it answers `org.gnome.Shell.SearchProvider2`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{Options, ProviderInfo};
use crate::desktop_entry::{self, DesktopEntry, bare_id};
use crate::key_file;

/// remoteSearch.js `KEY_FILE_GROUP`.
const KEY_FILE_GROUP: &str = "Shell Search Provider";
/// The default of GNOME's `org.gnome.desktop.search-providers sort-order`
/// setting: these come first, in this order.
const SORT_ORDER: [&str; 3] = [
    "org.gnome.Settings",
    "org.gnome.Contacts",
    "org.gnome.Nautilus",
];
/// A provider and where it answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderSpec {
    pub info: ProviderInfo,
    pub bus_name: String,
    pub object_path: String,
    /// Whether asking may start it. One that says no is only asked while
    /// it runs anyway.
    pub auto_start: bool,
}

/// The directories providers install their key files in: GNOME Shell's
/// `collectFromDatadirs('search-providers', false)`, which looks in the
/// system's data directories and not in the user's own.
pub fn provider_dirs() -> Vec<PathBuf> {
    desktop_entry::system_data_dirs()
        .into_iter()
        .map(|dir| dir.join("gnome-shell/search-providers"))
        .collect()
}

/// One key file's provider (`loadRemoteSearchProvider`). `None` for a file
/// that is not a provider's, for a provider of the first version of the
/// interface, for one that is off unless the user turns it on (there is no
/// setting to turn one on here), and for one whose application is not
/// installed or not shown.
fn provider(
    text: &str,
    find: &impl Fn(&str) -> Option<DesktopEntry>,
    desktops: &[String],
) -> Option<ProviderSpec> {
    let keys: HashMap<&str, &str> = key_file::entries(text)
        .filter(|(group, _, _)| *group == KEY_FILE_GROUP)
        .map(|(_, key, value)| (key, value))
        .collect();
    let flag = |key: &str, default: bool| match keys.get(key) {
        Some(&"true") => true,
        Some(&"false") => false,
        _ => default,
    };
    let bus_name = *keys.get("BusName")?;
    let object_path = *keys.get("ObjectPath")?;
    zbus::names::BusName::try_from(bus_name).ok()?;
    zbus::ObjectPath::try_from(object_path).ok()?;
    let version: u32 = keys.get("Version").and_then(|text| text.parse().ok())?;
    if version < 2 || flag("DefaultDisabled", false) {
        return None;
    }
    let entry = find(keys.get("DesktopId")?).filter(|entry| entry.should_show(desktops))?;
    Some(ProviderSpec {
        info: ProviderInfo {
            id: entry.id,
            name: entry.name,
            icon: entry.icon,
        },
        bus_name: bus_name.to_owned(),
        object_path: object_path.to_owned(),
        auto_start: flag("AutoStart", true),
    })
}

/// The providers installed in `dirs`, in the order their results are
/// listed (`loadRemoteSearchProviders`): the ones GNOME puts first, then
/// the rest by name. `find` looks an application's desktop entry up.
///
/// Where two files name the same object on the same bus name, the first
/// counts.
pub fn load_providers(
    dirs: &[PathBuf],
    find: impl Fn(&str) -> Option<DesktopEntry>,
    desktops: &[String],
    options: &Options,
) -> Vec<ProviderSpec> {
    let mut providers: Vec<ProviderSpec> = Vec::new();
    if !options.enabled {
        return providers;
    }
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "ini"))
            .collect();
        // A directory lists its files in no order; the result must not
        // depend on it.
        files.sort();
        for file in files {
            let Some(provider) = read_provider(&file, &find, desktops) else {
                continue;
            };
            let known = providers.iter().any(|other| {
                other.bus_name == provider.bus_name && other.object_path == provider.object_path
            });
            let disabled = options
                .disabled
                .iter()
                .any(|id| bare_id(id) == provider.info.id);
            if !known && !disabled {
                providers.push(provider);
            }
        }
    }

    let place = |provider: &ProviderSpec| {
        SORT_ORDER
            .iter()
            .position(|id| *id == provider.info.id)
            .unwrap_or(SORT_ORDER.len())
    };
    providers.sort_by(|a, b| {
        (place(a), a.info.name.to_lowercase(), &a.info.id).cmp(&(
            place(b),
            b.info.name.to_lowercase(),
            &b.info.id,
        ))
    });
    providers
}

fn read_provider(
    file: &Path,
    find: &impl Fn(&str) -> Option<DesktopEntry>,
    desktops: &[String],
) -> Option<ProviderSpec> {
    provider(&std::fs::read_to_string(file).ok()?, find, desktops)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: &str = "\
[Shell Search Provider]
DesktopId=org.gnome.Nautilus.desktop
BusName=org.gnome.Nautilus
ObjectPath=/org/gnome/Nautilus/SearchProvider
Version=2
";

    fn entry(id: &str, name: &str) -> DesktopEntry {
        DesktopEntry {
            id: id.to_owned(),
            name: name.to_owned(),
            icon: Some(id.to_owned()),
            ..DesktopEntry::default()
        }
    }

    /// Entries for every id but "org.example.Missing"; "org.example.Hidden"
    /// is not for menus.
    fn entry_of(id: &str) -> Option<DesktopEntry> {
        let id = bare_id(id);
        let name = match id {
            "org.example.Missing" => return None,
            "org.gnome.Nautilus" => "Files",
            "org.gnome.Settings" => "Settings",
            other => other.rsplit('.').next().unwrap_or(other),
        };
        Some(DesktopEntry {
            no_display: id == "org.example.Hidden",
            ..entry(id, name)
        })
    }

    fn key_file(id: &str, extra: &str) -> String {
        format!(
            "[Shell Search Provider]\nDesktopId={id}.desktop\nBusName={id}.Search\n\
             ObjectPath=/search/{}\nVersion=2\n{extra}",
            id.replace('.', "_")
        )
    }

    #[test]
    fn reads_a_provider_from_its_key_file() {
        let niri = ["niri".to_owned()];
        let files = provider(FILES, &entry_of, &niri).unwrap();
        assert_eq!(
            files,
            ProviderSpec {
                info: ProviderInfo {
                    id: "org.gnome.Nautilus".to_owned(),
                    name: "Files".to_owned(),
                    icon: Some("org.gnome.Nautilus".to_owned()),
                },
                bus_name: "org.gnome.Nautilus".to_owned(),
                object_path: "/org/gnome/Nautilus/SearchProvider".to_owned(),
                auto_start: true,
            }
        );

        let quiet = provider(
            &format!(
                "# A comment\n[Other]\nVersion=1\n\n{FILES}AutoStart=false\n[More]\nBusName=x\n"
            ),
            &entry_of,
            &niri,
        )
        .unwrap();
        assert!(!quiet.auto_start);
        assert_eq!(quiet.bus_name, "org.gnome.Nautilus");
    }

    #[test]
    fn leaves_out_what_is_no_usable_provider() {
        let niri = ["niri".to_owned()];
        let read = |text: &str| provider(text, &entry_of, &niri);
        assert_eq!(read("[Desktop Entry]\nName=Not a provider"), None);
        assert_eq!(read(&FILES.replace("Version=2\n", "")), None, "version 1");
        assert_eq!(read(&FILES.replace("Version=2", "Version=1")), None);
        assert_eq!(read(&format!("{FILES}DefaultDisabled=true\n")), None);
        assert!(read(&format!("{FILES}DefaultDisabled=false\n")).is_some());
        assert_eq!(read(&FILES.replace("BusName=", "Bus=")), None);
        assert_eq!(read(&FILES.replace("ObjectPath=/", "ObjectPath=")), None);
        assert_eq!(read(&FILES.replace("DesktopId=", "Desktop=")), None);
        assert_eq!(read(&key_file("org.example.Missing", "")), None);
        assert_eq!(read(&key_file("org.example.Hidden", "")), None);
        assert!(read(&key_file("org.example.Shown", "")).is_some());
    }

    #[test]
    fn providers_are_ordered_as_gnome_orders_them() {
        let root = std::env::temp_dir().join(format!("gniri-providers-{}", std::process::id()));
        let (first, second) = (root.join("first"), root.join("second"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let write =
            |dir: &Path, file: &str, text: &str| std::fs::write(dir.join(file), text).unwrap();
        write(&first, "zebra.ini", &key_file("org.example.Zebra", ""));
        write(&first, "files.ini", FILES);
        write(&first, "alpha.ini", &key_file("org.example.alpha", ""));
        write(&first, "off.ini", &key_file("org.example.Off", ""));
        write(&first, "notes.txt", &key_file("org.example.Text", ""));
        write(&second, "settings.ini", &key_file("org.gnome.Settings", ""));
        // The same object again, under another application's name.
        write(
            &second,
            "copy.ini",
            &FILES.replace("org.gnome.Nautilus.desktop", "org.example.Copy.desktop"),
        );
        write(&second, "beta.ini", &key_file("org.example.Beta", ""));

        let options = Options {
            enabled: true,
            disabled: vec!["org.example.Off.desktop".to_owned()],
        };
        let dirs = [first, root.join("not-there"), second];
        // Nobody is asked when the user wants no provider asked.
        let none = Options {
            enabled: false,
            disabled: Vec::new(),
        };
        assert!(load_providers(&dirs, entry_of, &["niri".to_owned()], &none).is_empty());
        let providers = load_providers(&dirs, entry_of, &["niri".to_owned()], &options);
        let ids: Vec<&str> = providers
            .iter()
            .map(|provider| provider.info.id.as_str())
            .collect();
        assert_eq!(
            ids,
            [
                "org.gnome.Settings",
                "org.gnome.Nautilus",
                "org.example.alpha",
                "org.example.Beta",
                "org.example.Zebra",
            ]
        );

        let all = load_providers(&dirs, entry_of, &["niri".to_owned()], &Options::default());
        assert!(
            all.iter()
                .any(|provider| provider.info.id == "org.example.Off")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
