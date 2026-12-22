// SPDX-License-Identifier: GPL-3.0-or-later

//! The configuration file, which `data/config.example.toml` shows. Every key is
//! optional. An unknown one is an error, so that a typo is reported.

use std::fmt;
use std::path::{Path, PathBuf};

use gniri_core::{ClockFormat, files};
use serde::Deserialize;

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub appearance: Appearance,
    pub wallpaper: Wallpaper,
    pub clock: Clock,
    pub panel: Panel,
    pub lyrics: Lyrics,
    pub date_menu: DateMenu,
    pub night_light: NightLight,
    pub caffeine: Caffeine,
    pub idle: Idle,
    pub lock: Lock,
    pub dash: Dash,
    pub search: Search,
    pub quick_search: QuickSearch,
    pub tray: Tray,
    pub claude: Claude,
    pub commands: Commands,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Appearance {
    pub style: Style,
}

/// The names of the last two are GNOME Shell's for its two rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Style {
    Dark,
    Light,
    /// GNOME's rule: dark, unless the desktop's colour scheme says
    /// "prefer light", which no switch sets. In effect dark.
    PreferDark,
    /// GNOME Classic's rule: light, unless the desktop's colour scheme
    /// says "prefer dark". The shell then follows the Dark Style switch.
    #[default]
    PreferLight,
}

/// What gniri draws behind the windows. With neither key set it draws no
/// wallpaper, for people who use another wallpaper program.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wallpaper {
    /// An image file, scaled to cover each output. `~/` is expanded.
    pub image: Option<PathBuf>,
    /// A flat colour, `#rgb` or `#rrggbb`. Used when there is no image.
    pub color: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub enum HourFormat {
    #[default]
    #[serde(rename = "24h")]
    H24,
    #[serde(rename = "12h")]
    H12,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Clock {
    pub format: HourFormat,
    pub show_date: bool,
    pub show_weekday: bool,
    pub show_seconds: bool,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            format: HourFormat::H24,
            show_date: true,
            show_weekday: false,
            show_seconds: false,
        }
    }
}

impl Clock {
    pub fn format(&self) -> ClockFormat {
        ClockFormat {
            hour12: self.format == HourFormat::H12,
            show_date: self.show_date,
            show_weekday: self.show_weekday,
            show_seconds: self.show_seconds,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Panel {
    pub show_battery_percentage: bool,
    /// Show what is playing beside the clock.
    pub media: bool,
    /// Outputs that get a panel, by connector name (`niri msg outputs`).
    /// Unset means every output.
    pub outputs: Option<Vec<String>>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            show_battery_percentage: false,
            media: true,
            outputs: None,
        }
    }
}

impl Panel {
    pub fn shows_on(&self, output: &str) -> bool {
        match &self.outputs {
            Some(outputs) => outputs.iter().any(|name| name == output),
            None => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Lyrics {
    /// Look them up on the internet.
    pub enabled: bool,
    /// All of them are asked at once.
    pub providers: Vec<LyricsProvider>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LyricsProvider {
    Lrclib,
    Lyricsplus,
    BetterLyrics,
}

impl Default for Lyrics {
    fn default() -> Self {
        Self {
            enabled: true,
            providers: vec![
                LyricsProvider::Lrclib,
                LyricsProvider::Lyricsplus,
                LyricsProvider::BetterLyrics,
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DateMenu {
    pub world_clocks: bool,
    /// The "Select Weather Location…" card, which only starts GNOME Weather.
    pub weather: bool,
    /// Unset, it is the locale's.
    pub week_start: Option<WeekStart>,
}

impl Default for DateMenu {
    fn default() -> Self {
        Self {
            world_clocks: true,
            weather: true,
            week_start: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WeekStart {
    Sunday,
    Monday,
    Saturday,
}

impl WeekStart {
    pub fn weekday(self) -> gniri_core::Weekday {
        match self {
            Self::Sunday => gniri_core::Weekday::Sunday,
            Self::Monday => gniri_core::Weekday::Monday,
            Self::Saturday => gniri_core::Weekday::Saturday,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NightLight {
    /// In kelvin, 1700 to 4700, the range GNOME Settings offers.
    pub temperature: u32,
}

impl Default for NightLight {
    fn default() -> Self {
        Self { temperature: 2700 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Caffeine {
    /// The times its menu offers beside "Infinite", in minutes.
    pub durations: Vec<u32>,
    /// Stay awake while a window is fullscreen, too.
    pub fullscreen: bool,
    /// Show the on-screen display when it is switched on or off.
    pub popup: bool,
    /// Switch it on again when gniri starts, if it was on when gniri last
    /// ended.
    pub restore: bool,
}

impl Default for Caffeine {
    fn default() -> Self {
        Self {
            durations: vec![15, 30, 60],
            fullscreen: true,
            popup: true,
            restore: false,
        }
    }
}

/// In minutes.
pub const CAFFEINE_LONGEST: u32 = 7 * 24 * 60;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Idle {
    /// Seconds without input after which the screens turn off. 0 for
    /// never.
    pub blank_after: u32,
    /// Dim the screen for the last fifth of that time, as a warning.
    pub dim: bool,
}

impl Default for Idle {
    fn default() -> Self {
        Self {
            blank_after: 300,
            dim: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Lock {
    /// Lock when the screens turn off for idleness.
    pub automatic: bool,
    /// Seconds between the screens starting to fade and the lock, never less
    /// than the fade.
    pub delay: u32,
    pub on_suspend: bool,
}

impl Default for Lock {
    fn default() -> Self {
        Self {
            automatic: true,
            delay: 0,
            on_suspend: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dash {
    /// Desktop entries, with or without ".desktop".
    pub favorites: Vec<String>,
    /// One of [`DASH_ICON_SIZES`]. Unset, the largest that fits the screen.
    pub icon_size: Option<u32>,
}

const DASH_ICON_SIZES: [u32; 6] = [16, 22, 24, 32, 48, 64];

impl Default for Dash {
    fn default() -> Self {
        let favorites = [
            "org.mozilla.firefox",
            "org.gnome.Calendar",
            "org.gnome.Nautilus",
            "org.gnome.Software",
            "org.gnome.TextEditor",
            "org.gnome.Calculator",
        ];
        Self {
            favorites: favorites.map(str::to_owned).to_vec(),
            icon_size: None,
        }
    }
}

/// Both searches, the overview's and the quick search.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Search {
    /// Ask the applications that offer results, beside finding applications
    /// by name.
    pub providers: bool,
    /// Desktop entries of the applications that are not asked.
    pub disabled: Vec<String>,
    /// Remember which application was opened for what was typed, and put
    /// it first the next time. Off, what was remembered is forgotten.
    pub learn: bool,
}

impl Default for Search {
    fn default() -> Self {
        Self {
            providers: true,
            disabled: Vec::new(),
            learn: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QuickSearch {
    /// The address its last row opens to search the web, with `{}` where
    /// the words searched for go. Empty for no such row.
    pub web_search: String,
}

impl Default for QuickSearch {
    fn default() -> Self {
        Self {
            web_search: "https://www.google.com/search?q={}".to_owned(),
        }
    }
}

impl QuickSearch {
    pub fn web_search_url(&self, query: &str) -> Option<String> {
        if self.web_search.is_empty() {
            return None;
        }
        Some(self.web_search.replace("{}", &url_encode(query.trim())))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tray {
    /// How many indicators the bar shows. The others are in the menu of the
    /// "⋯" button.
    pub max_icons: u32,
}

impl Default for Tray {
    fn default() -> Self {
        Self { max_icons: 4 }
    }
}

/// `text` as it may stand in a URL's query: every byte but the unreserved
/// ones written as `%XX`, spaces as `+`.
fn url_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(char::from(byte));
            }
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Claude {
    /// Follow the sessions that run, and show them.
    pub enabled: bool,
    /// Pop Claude's questions up on a card under the bar.
    pub cards: bool,
    /// Pop a turn up that finishes while its terminal is not in front.
    pub finished: bool,
    /// What runs a command in a new terminal window, the command after it,
    /// such as `["ghostty", "-e"]`. Empty: the first terminal found, as for
    /// applications that run in one.
    pub terminal: Vec<String>,
    /// Draw the plan's limits in a ring round the indicator's icon.
    pub usage_ring: bool,
    /// The limit whose percentage shows beside the indicator's icon.
    pub usage_percent: UsagePercent,
    /// The percentage of a limit from which it is drawn as near its end.
    pub usage_warning: u32,
    /// The percentage from which it is drawn as at its end.
    pub usage_critical: u32,
}

impl Default for Claude {
    fn default() -> Self {
        Self {
            enabled: true,
            cards: true,
            finished: true,
            terminal: Vec::new(),
            usage_ring: true,
            usage_percent: UsagePercent::None,
            usage_warning: 80,
            usage_critical: 95,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsagePercent {
    #[default]
    None,
    FiveHour,
    Weekly,
    /// The fullest of the plan's limits.
    Higher,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Commands {
    /// The settings application, started as `<settings> <panel>` with GNOME
    /// Settings' panel names. Empty hides what opens it.
    pub settings: String,
}

impl Default for Commands {
    fn default() -> Self {
        Self {
            settings: "gnome-control-center".to_owned(),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    /// Not valid TOML, or a key or value the schema does not allow.
    Parse(String),
    /// Well-formed, but a value makes no sense.
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::Parse(message) | Self::Invalid(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

fn is_hex_colour(text: &str) -> bool {
    match text.strip_prefix('#') {
        Some(digits) => {
            matches!(digits.len(), 3 | 6) && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
        }
        None => false,
    }
}

impl Config {
    /// Parses and validates a config file's text. `home` replaces a leading
    /// `~/` in paths.
    pub fn from_toml(text: &str, home: Option<&Path>) -> Result<Self, Error> {
        let mut config: Self =
            toml::from_str(text).map_err(|error| Error::Parse(error.to_string()))?;

        if let Some(colour) = &config.wallpaper.color
            && !is_hex_colour(colour)
        {
            return Err(Error::Invalid(format!(
                "wallpaper.color: {colour:?} is not a colour like \"#241f31\""
            )));
        }
        if let Some(image) = &config.wallpaper.image
            && let Ok(rest) = image.strip_prefix("~")
        {
            let home = home.ok_or_else(|| {
                Error::Invalid("wallpaper.image starts with ~ but HOME is not set".to_owned())
            })?;
            config.wallpaper.image = Some(home.join(rest));
        }
        if !(1700..=4700).contains(&config.night_light.temperature) {
            return Err(Error::Invalid(format!(
                "night_light.temperature: {} is not between 1700 and 4700",
                config.night_light.temperature
            )));
        }
        if let Some(minutes) = config
            .caffeine
            .durations
            .iter()
            .find(|minutes| !(1..=CAFFEINE_LONGEST).contains(*minutes))
        {
            return Err(Error::Invalid(format!(
                "caffeine.durations: {minutes} is not between 1 and {CAFFEINE_LONGEST} minutes"
            )));
        }
        if let Some(outputs) = &config.panel.outputs
            && outputs.iter().any(String::is_empty)
        {
            return Err(Error::Invalid(
                "panel.outputs: an output name cannot be empty".to_owned(),
            ));
        }
        if let Some(size) = config.dash.icon_size
            && !DASH_ICON_SIZES.contains(&size)
        {
            return Err(Error::Invalid(format!(
                "dash.icon_size: {size} is not one of 16, 22, 24, 32, 48 and 64"
            )));
        }
        let claude = &config.claude;
        if claude.usage_critical > 100 {
            return Err(Error::Invalid(format!(
                "claude.usage_critical: {} is more than 100",
                claude.usage_critical
            )));
        }
        if claude.usage_warning > claude.usage_critical {
            return Err(Error::Invalid(format!(
                "claude.usage_warning: {} is more than usage_critical, {}",
                claude.usage_warning, claude.usage_critical
            )));
        }
        let web_search = &config.quick_search.web_search;
        if !web_search.is_empty() && !web_search.contains("{}") {
            return Err(Error::Invalid(format!(
                "quick_search.web_search: {web_search:?} has no {{}} for the words searched for"
            )));
        }
        for (key, list) in [
            ("dash.favorites", &config.dash.favorites),
            ("search.disabled", &config.search.disabled),
        ] {
            if list.iter().any(|id| id.is_empty() || id.contains('/')) {
                return Err(Error::Invalid(format!(
                    "{key}: an application is named by its desktop entry, \
                     such as \"org.gnome.Nautilus\""
                )));
            }
        }
        Ok(config)
    }

    /// Loads `path`. A file that does not exist gives the defaults.
    pub fn load(path: &Path) -> Result<Self, Error> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let home = std::env::var_os("HOME").map(PathBuf::from);
                Self::from_toml(&text, home.as_deref()).map_err(|error| match error {
                    Error::Parse(message) => Error::Parse(format!("{}: {message}", path.display())),
                    Error::Invalid(message) => {
                        Error::Invalid(format!("{}: {message}", path.display()))
                    }
                    other => other,
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(Error::Read {
                path: path.to_owned(),
                source,
            }),
        }
    }
}

/// `$XDG_CONFIG_HOME/gniri/config.toml`, falling back to `~/.config`.
pub fn default_path() -> Option<PathBuf> {
    Some(files::base_dir("XDG_CONFIG_HOME", ".config")?.join("gniri/config.toml"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn parse(text: &str) -> Result<Config, Error> {
        Config::from_toml(text, Some(Path::new("/home/someone")))
    }

    #[test]
    fn empty_file_is_all_defaults() {
        let config = parse("").unwrap();
        assert_eq!(config, Config::default());
        assert!(!config.clock.format().hour12);
        assert!(config.clock.format().show_date);
        assert!(config.panel.shows_on("eDP-1") && config.panel.media);
        assert!(config.lyrics.enabled);
        assert_eq!(config.lyrics.providers.len(), 3);
        assert_eq!(config.wallpaper.image, None);
        assert_eq!(config.date_menu.week_start, None);
        assert_eq!(config.appearance.style, Style::PreferLight);
        assert_eq!(config.commands.settings, "gnome-control-center");
        assert_eq!(config.idle.blank_after, 300);
        assert!(config.idle.dim && config.lock.automatic && config.lock.on_suspend);
        assert_eq!(config.lock.delay, 0);
        assert_eq!(config.dash.favorites.len(), 6);
        assert_eq!(config.dash.favorites[2], "org.gnome.Nautilus");
        assert_eq!(config.dash.icon_size, None);
        assert!(config.search.providers && config.search.disabled.is_empty());
        assert!(config.search.learn);
        assert_eq!(config.caffeine.durations, [15, 30, 60]);
        assert!(config.caffeine.fullscreen && config.caffeine.popup);
        assert!(!config.caffeine.restore);
    }

    /// Every setting, with a value that is not its default.
    const EVERY_KEY: &str = r##"
        [appearance]
        style = "prefer-dark"

        [wallpaper]
        image = "~/Pictures/wall.jxl"
        color = "#241F31"

        [clock]
        format = "12h"
        show_date = false
        show_weekday = true
        show_seconds = true

        [panel]
        show_battery_percentage = true
        media = false
        outputs = ["eDP-1"]

        [lyrics]
        enabled = false
        providers = ["better-lyrics", "lrclib"]

        [date_menu]
        week_start = "monday"
        world_clocks = false
        weather = false

        [night_light]
        temperature = 3500

        [caffeine]
        durations = [10, 120]
        fullscreen = false
        popup = false
        restore = true

        [idle]
        blank_after = 600
        dim = false

        [lock]
        automatic = false
        delay = 30
        on_suspend = false

        [dash]
        favorites = ["org.gnome.Nautilus.desktop", "firefox"]
        icon_size = 48

        [search]
        providers = false
        disabled = ["org.gnome.Software"]
        learn = false

        [quick_search]
        web_search = "https://duckduckgo.com/?q={}"

        [tray]
        max_icons = 6

        [claude]
        enabled = false
        cards = false
        finished = false
        terminal = ["ghostty", "-e"]
        usage_ring = false
        usage_percent = "higher"
        usage_warning = 70
        usage_critical = 90

        [commands]
        settings = "my-settings"
    "##;

    fn strings(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    // No `..Default::default()` here: a setting this leaves out must not compile.
    #[test]
    fn reads_every_key() {
        let expected = Config {
            appearance: Appearance {
                style: Style::PreferDark,
            },
            wallpaper: Wallpaper {
                image: Some("/home/someone/Pictures/wall.jxl".into()),
                color: Some("#241F31".to_owned()),
            },
            clock: Clock {
                format: HourFormat::H12,
                show_date: false,
                show_weekday: true,
                show_seconds: true,
            },
            panel: Panel {
                show_battery_percentage: true,
                media: false,
                outputs: Some(strings(&["eDP-1"])),
            },
            lyrics: Lyrics {
                enabled: false,
                providers: vec![LyricsProvider::BetterLyrics, LyricsProvider::Lrclib],
            },
            date_menu: DateMenu {
                world_clocks: false,
                weather: false,
                week_start: Some(WeekStart::Monday),
            },
            night_light: NightLight { temperature: 3500 },
            caffeine: Caffeine {
                durations: vec![10, 120],
                fullscreen: false,
                popup: false,
                restore: true,
            },
            idle: Idle {
                blank_after: 600,
                dim: false,
            },
            lock: Lock {
                automatic: false,
                delay: 30,
                on_suspend: false,
            },
            dash: Dash {
                favorites: strings(&["org.gnome.Nautilus.desktop", "firefox"]),
                icon_size: Some(48),
            },
            search: Search {
                providers: false,
                disabled: strings(&["org.gnome.Software"]),
                learn: false,
            },
            quick_search: QuickSearch {
                web_search: "https://duckduckgo.com/?q={}".to_owned(),
            },
            tray: Tray { max_icons: 6 },
            claude: Claude {
                enabled: false,
                cards: false,
                finished: false,
                terminal: strings(&["ghostty", "-e"]),
                usage_ring: false,
                usage_percent: UsagePercent::Higher,
                usage_warning: 70,
                usage_critical: 90,
            },
            commands: Commands {
                settings: "my-settings".to_owned(),
            },
        };
        let config = parse(EVERY_KEY).unwrap();
        assert_eq!(config, expected);
        assert_eq!(
            config.clock.format(),
            ClockFormat {
                hour12: true,
                show_date: false,
                show_weekday: true,
                show_seconds: true,
            }
        );
        assert_eq!(
            config.date_menu.week_start.map(WeekStart::weekday),
            Some(gniri_core::Weekday::Monday)
        );
    }

    /// The settings the schema knows, as `section.key`, from what it says
    /// of an unknown one.
    fn known_keys() -> BTreeSet<String> {
        let expected = |text: &str| -> Vec<String> {
            let error = parse(text).unwrap_err().to_string();
            let (_, names) = error.split_once("expected").unwrap();
            names
                .split('`')
                .skip(1)
                .step_by(2)
                .map(str::to_owned)
                .collect()
        };
        expected("[no_such_section]")
            .into_iter()
            .flat_map(|section| {
                expected(&format!("[{section}]\nno_such_key = 0"))
                    .into_iter()
                    .map(move |key| format!("{section}.{key}"))
            })
            .collect()
    }

    #[test]
    fn every_key_is_every_setting() {
        assert_eq!(keys(EVERY_KEY), known_keys());
    }

    #[test]
    fn a_panel_shows_on_the_outputs_named() {
        let panel = parse("[panel]\noutputs = [\"eDP-1\"]").unwrap().panel;
        assert!(panel.shows_on("eDP-1"));
        assert!(!panel.shows_on("HDMI-A-1"));
    }

    /// The settings of a TOML text, as `section.key`.
    fn keys(text: &str) -> BTreeSet<String> {
        let sections: toml::Table = toml::from_str(text).unwrap();
        sections
            .iter()
            .flat_map(|(section, keys)| {
                let keys = keys.as_table().unwrap().keys();
                keys.map(move |key| format!("{section}.{key}"))
            })
            .collect()
    }

    #[test]
    fn the_example_file_has_every_setting() {
        let example = include_str!("../../../data/config.example.toml");
        assert_eq!(parse(example).unwrap(), Config::default());
        let uncommented: Vec<&str> = example
            .lines()
            .map(|line| match line.strip_prefix("# ") {
                Some(setting) if setting.contains(" = ") => setting,
                _ => line,
            })
            .collect();
        let uncommented = uncommented.join("\n");
        parse(&uncommented).unwrap();
        assert_eq!(keys(&uncommented), keys(EVERY_KEY));
    }

    #[test]
    fn the_documentation_has_every_setting() {
        let mut section = "";
        let mut documented = BTreeSet::new();
        for line in include_str!("../../../docs/CONFIG.md").lines() {
            if let Some(name) = line.strip_prefix("### `[") {
                section = name.trim_end_matches("]`");
            } else if let Some(row) = line.strip_prefix("| `") {
                let key = row.split('`').next().unwrap();
                documented.insert(format!("{section}.{key}"));
            }
        }
        assert_eq!(documented, keys(EVERY_KEY));
    }

    #[test]
    fn the_web_search_takes_the_words_searched_for() {
        let config = Config::default();
        assert_eq!(
            config.quick_search.web_search_url(" rust & gtk4 "),
            Some("https://www.google.com/search?q=rust+%26+gtk4".to_owned())
        );
        let off = parse("[quick_search]\nweb_search = \"\"").unwrap();
        assert_eq!(off.quick_search.web_search_url("x"), None);
        let other = parse("[quick_search]\nweb_search = \"https://duckduckgo.com/?q={}\"").unwrap();
        assert_eq!(
            other.quick_search.web_search_url("é"),
            Some("https://duckduckgo.com/?q=%C3%A9".to_owned())
        );
        assert!(matches!(
            parse("[quick_search]\nweb_search = \"https://example.com\""),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn rejects_mistakes() {
        let unknown = parse("[clock]\nformat24 = true").unwrap_err();
        assert!(matches!(unknown, Error::Parse(_)), "{unknown:?}");
        assert!(unknown.to_string().contains("format24"));

        assert!(matches!(
            parse("[clock]\nformat = \"13h\""),
            Err(Error::Parse(_))
        ));
        assert!(matches!(
            parse("[appearance]\nstyle = \"sepia\""),
            Err(Error::Parse(_))
        ));
        assert!(matches!(
            parse("[wallpaper]\ncolor = \"blue\""),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            parse("[panel]\noutputs = [\"\"]"),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            parse("[night_light]\ntemperature = 9000"),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            parse("[caffeine]\ndurations = [15, 0]"),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            Config::from_toml("[wallpaper]\nimage = \"~/a.png\"", None),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            parse("[claude]\nusage_critical = 101"),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            parse("[claude]\nusage_warning = 96"),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            parse("[dash]\nicon_size = 40"),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            parse("[dash]\nfavorites = [\"/usr/share/applications/a.desktop\"]"),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            parse("[search]\ndisabled = [\"\"]"),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn missing_file_is_defaults() {
        let config = Config::load(Path::new("/nonexistent/gniri/config.toml")).unwrap();
        assert_eq!(config, Config::default());
    }
}
