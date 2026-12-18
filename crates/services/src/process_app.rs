// SPDX-License-Identifier: GPL-3.0-or-later

//! The application a process belongs to, as its systemd unit or its Flatpak
//! sandbox names it.
//!
//! An application in a Flatpak often calls itself what it would outside
//! one, such as "spotify" for `com.spotify.Client`, so its sandbox is what
//! finds its desktop entry, as mutter's `meta_window_get_sandboxed_app_id`
//! does for a window.

fn cgroup(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap_or_default()
}

fn units(cgroup: &str) -> impl Iterator<Item = &str> {
    cgroup.lines().filter_map(|line| line.rsplit('/').next())
}

/// The application id of the first of `pid`'s units that names one.
pub fn of_unit(pid: u32) -> Option<String> {
    units(&cgroup(pid)).find_map(unit_app_id)
}

/// The application id of the Flatpak `pid` runs in: as its sandbox's
/// `.flatpak-info` says, else as the unit Flatpak started it in is named.
/// An application that sandboxes its own processes, as Chrome does, hides
/// the file from them.
pub fn sandboxed(pid: u32) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/root/.flatpak-info"))
        .ok()
        .and_then(|info| info_app_id(&info))
        .or_else(|| flatpak_unit_app_id(&cgroup(pid)))
}

fn flatpak_unit_app_id(cgroup: &str) -> Option<String> {
    units(cgroup)
        .filter(|unit| unit.starts_with("app-flatpak-"))
        .find_map(unit_app_id)
}

/// The `name` of a `.flatpak-info` file's `[Application]` group.
fn info_app_id(info: &str) -> Option<String> {
    let mut application = false;
    for line in info.lines().map(str::trim) {
        if line.starts_with('[') {
            application = line == "[Application]";
        } else if application && let Some(name) = line.strip_prefix("name=") {
            return Some(name.trim().to_owned()).filter(|name| !name.is_empty());
        }
    }
    None
}

/// The application id a systemd unit's name gives, as the XDG desktop
/// specification has applications' units named:
/// `app[-<launcher>]-<id>[@<random>].service` or
/// `app[-<launcher>]-<id>-<random>.scope`.
pub fn unit_app_id(unit: &str) -> Option<String> {
    let (stem, scope) = match unit.strip_suffix(".scope") {
        Some(stem) => (stem, true),
        None => (unit.strip_suffix(".service")?, false),
    };
    let stem = stem.strip_prefix("app-")?;
    let stem = if scope {
        // The random part of a scope comes after the last dash.
        stem.rsplit_once('-')?.0
    } else {
        stem.split_once('@').map_or(stem, |(id, _)| id)
    };
    // A launcher has no dots, and an application id with a dash has it
    // escaped: so a dash before the first dot ends the launcher's name.
    let id = match stem.split_once('-') {
        Some((launcher, id)) if !launcher.contains('.') && !id.is_empty() => id,
        _ => stem,
    };
    let id = id.replace("\\x2d", "-");
    (!id.is_empty()).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_units_name_says_whose_it_is() {
        assert_eq!(
            unit_app_id("app-flatpak-com.automattic.Beeper-12345.scope").as_deref(),
            Some("com.automattic.Beeper")
        );
        assert_eq!(
            unit_app_id("app-solaar@autostart.service").as_deref(),
            Some("solaar")
        );
        assert_eq!(
            unit_app_id("app-gnome-org.gnome.Nautilus-4242.scope").as_deref(),
            Some("org.gnome.Nautilus")
        );
        assert_eq!(
            unit_app_id("app-niri-beeper-777.scope").as_deref(),
            Some("beeper")
        );
        assert_eq!(
            unit_app_id("app-org.example.my\\x2dapp@1.service").as_deref(),
            Some("org.example.my-app")
        );
        assert_eq!(unit_app_id("session-2.scope"), None);
        assert_eq!(unit_app_id("niri.service"), None);
    }

    #[test]
    fn a_sandbox_says_whose_it_is() {
        let info = "[Application]\nname=com.spotify.Client\nruntime=runtime/x\n\n\
                    [Instance]\nname=other\n";
        assert_eq!(info_app_id(info).as_deref(), Some("com.spotify.Client"));
        assert_eq!(info_app_id("[Instance]\nname=other\n"), None);
        assert_eq!(info_app_id("[Application]\nname=\n"), None);

        let unit = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/";
        assert_eq!(
            flatpak_unit_app_id(&format!("{unit}app-flatpak-com.google.Chrome-37.scope\n"))
                .as_deref(),
            Some("com.google.Chrome")
        );
        assert_eq!(
            flatpak_unit_app_id(&format!("{unit}app-gnome-org.gnome.Ptyxis-42.scope\n")),
            None,
            "only a Flatpak's unit is its sandbox"
        );
    }
}
