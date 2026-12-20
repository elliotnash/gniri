// SPDX-License-Identifier: GPL-3.0-or-later

//! Fixture scenes: service state from a TOML file instead of the system.
//!
//! `gniri --fixture scene.toml` freezes the clock and fills in the services
//! that have no deterministic source, so a screenshot shows the same thing
//! every time. The compositor is not faked, but for the screens it cannot
//! have: a test drives the nested niri to the state it wants.

use std::path::Path;

use gniri_core::{FixedClock, LocalTime};
use serde::Deserialize;

use crate::{
    app_actions, apps, audio, bluetooth, brightness, caffeine, claude, events, idle, lyrics, mpris,
    network, niri, notifications, polkit, power, rfkill, search, session, toggles, tray, user,
    world_clocks,
};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fixture {
    /// The moment the clock is frozen at, `YYYY-MM-DDTHH:MM:SS`.
    pub time: Option<String>,
    pub power: power::State,
    pub audio: audio::State,
    pub network: network::State,
    pub bluetooth: bluetooth::State,
    pub brightness: brightness::State,
    pub rfkill: rfkill::State,
    pub session: session::State,
    pub dark_style: toggles::State,
    /// The desktop's colour scheme, where it is not what `dark_style`
    /// says: "prefer-light" has the shell show its light style.
    pub color_scheme: Option<toggles::ColorScheme>,
    pub night_light: toggles::State,
    pub do_not_disturb: toggles::State,
    pub caffeine: caffeine::State,
    /// Claude Code's sessions, and what they ask.
    pub claude: claude::State,
    pub notifications: notifications::State,
    pub mpris: mpris::State,
    /// The lyrics of whatever plays, as an LRC file has them.
    pub lyrics: lyrics::State,
    pub idle: idle::State,
    /// The applications the dash, the app grid and the search show.
    pub apps: apps::State,
    /// What the applications that run export on the bus: nothing is asked
    /// of a scene's windows.
    pub app_actions: app_actions::State,
    /// The search providers, with what each finds whatever is searched
    /// for: nothing answers a scene's search.
    pub search: search::State,
    /// The providers hidden from the searches, as the state file keeps
    /// them.
    pub search_hidden: Vec<String>,
    /// How much each application has been used, as the state file keeps
    /// it.
    pub usage: apps::Usage,
    /// What was chosen from searches, as the state file keeps it.
    pub choices: apps::Choices,
    /// The calendar's events.
    pub events: events::Fixture,
    /// The places GNOME Clocks keeps clocks for.
    pub world_clocks: Vec<world_clocks::Clock>,
    /// The applications' indicators, with their menus.
    pub tray: tray::State,
    /// Where indicators were dragged to, as the state file keeps it.
    pub tray_arrangement: tray::Arrangement,
    /// Who the lock screen and the authentication dialog show.
    pub user: user::User,
    /// For `gniri lock`.
    pub lock: Lock,
    /// For `gniri polkit`: the request its dialog shows.
    pub polkit: polkit::State,
    /// What NetworkManager's secret agent is asking: a Wi-Fi password.
    pub network_agent: network::agent::State,
    /// What the Bluetooth pairing agent is asking.
    pub bluetooth_agent: bluetooth::agent::State,
    pub other_screens: Vec<niri::OtherScreen>,
    /// Let things move, for looking at how. A scene's shell otherwise
    /// shows every animation's end at once, as screenshots need.
    pub animations: bool,
}

/// The lock screen of a scene.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Lock {
    /// The one password that unlocks. No scene ever asks PAM.
    pub password: String,
    /// Start on the password prompt, where a key press would lead.
    pub prompt: bool,
    /// Show the lock screen without locking: on an ordinary surface over
    /// everything else. A compositor takes no screenshots of a locked
    /// session, so this is how a test gets a picture of it.
    pub preview: bool,
}

impl Fixture {
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let fixture: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        fixture.clock()?;
        Ok(fixture)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        Self::from_toml(&text).map_err(|error| format!("{}: {error}", path.display()))
    }

    /// The frozen clock, if the scene sets a time.
    pub fn clock(&self) -> Result<Option<FixedClock>, String> {
        match &self.time {
            Some(time) => LocalTime::parse(time)
                .map(|time| Some(FixedClock(time)))
                .map_err(|error| format!("time: {error}")),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_scene() {
        let fixture = Fixture::from_toml(
            r#"
            time = "2026-11-14T08:28:00"

            [power]
            profile = "performance"
            battery = { percentage = 91 }

            [audio]
            output = { volume = 0.3 }

            [network]
            primary = { kind = "wifi", strength = 70 }

            [bluetooth]
            adapter = { powered = true }

            [brightness]
            level = 1.0

            [dark_style]
            available = true
            on = true
            "#,
        )
        .unwrap();
        assert_eq!(fixture.clock().unwrap().unwrap().0.hour, 8);
        assert_eq!(
            fixture.power.battery.as_ref().unwrap().icon_name(),
            "battery-level-90-symbolic"
        );
        assert_eq!(fixture.power.profile, Some(power::Profile::Performance));
        assert_eq!(
            fixture.audio.output.as_ref().unwrap().icon_name(),
            "audio-volume-low-symbolic"
        );
        assert_eq!(
            fixture.network.panel_icon_name(),
            Some("network-wireless-signal-good-symbolic")
        );
        assert_eq!(fixture.brightness.level, Some(1.0));
        assert!(fixture.dark_style.on);
        assert_eq!(fixture.bluetooth.subtitle(), None);
    }

    #[test]
    fn empty_scene_and_mistakes() {
        assert_eq!(Fixture::from_toml("").unwrap(), Fixture::default());
        assert!(Fixture::from_toml("time = \"noon\"").is_err());
        assert!(Fixture::from_toml("[power]\nbatery = {}").is_err());
        assert!(Fixture::from_toml("[network]\nprimary = { kind = \"wired\" }").is_ok());
    }
}
