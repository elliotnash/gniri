// SPDX-License-Identifier: GPL-3.0-or-later

//! App indicators: the icons applications put in the bar, and their menus.
//!
//! GNOME Shell has none. Applications show them through KDE's
//! StatusNotifierItem protocol (which libappindicator, Qt and Electron
//! speak) and give them a menu over the DBusMenu protocol
//! (`com.canonical.dbusmenu`). Where the protocols leave a choice, this
//! follows GNOME's AppIndicator extension (`appIndicator.js`,
//! `dbusMenu.js`), which is how GNOME users know them.
//!
//! gniri is the watcher the applications register their items with, and
//! the host that shows them ([`backend`]).

pub mod backend;

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::model::Model;

/// Whether an item wants to be seen (`Status`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// Nothing to show for now: the item is hidden.
    Passive,
    #[default]
    Active,
    /// Something wants the user: the attention icon shows, if there is one.
    NeedsAttention,
}

impl Status {
    /// The `Status` property's text.
    pub fn from_property(text: &str) -> Self {
        match text {
            "Passive" => Self::Passive,
            "NeedsAttention" => Self::NeedsAttention,
            _ => Self::Active,
        }
    }
}

/// A picture an item sends itself: ARGB32, one pixel in four bytes in
/// network byte order (alpha, red, green, blue).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Pixmap {
    pub width: i32,
    pub height: i32,
    pub data: Vec<u8>,
}

/// Its size, not its thousands of bytes.
impl std::fmt::Debug for Pixmap {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Pixmap({}x{})", self.width, self.height)
    }
}

impl Pixmap {
    /// One of the protocol's `(iiay)`, if its size and its data agree.
    pub fn new(width: i32, height: i32, data: Vec<u8>) -> Option<Self> {
        let pixels = usize::try_from(width).ok()? * usize::try_from(height).ok()?;
        (pixels > 0 && data.len() >= pixels * 4).then_some(Self {
            width,
            height,
            data,
        })
    }
}

/// An icon as an item gives it: a name, pictures in several sizes, or
/// both (the name is tried first, as `appIndicator.js` does).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Icon {
    /// An icon theme's name, or the path of an image file.
    pub name: Option<String>,
    /// Shared, since the state is copied on every change.
    #[serde(skip)]
    pub pixmaps: Vec<Arc<Pixmap>>,
}

impl Icon {
    pub fn is_empty(&self) -> bool {
        self.name.is_none() && self.pixmaps.is_empty()
    }

    /// The picture to draw at `size` pixels: the smallest that is at least
    /// as large, or else the largest there is.
    pub fn pixmap(&self, size: i32) -> Option<&Arc<Pixmap>> {
        let large_enough = self
            .pixmaps
            .iter()
            .filter(|pixmap| pixmap.width.min(pixmap.height) >= size)
            .min_by_key(|pixmap| pixmap.width * pixmap.height);
        large_enough.or_else(|| {
            self.pixmaps
                .iter()
                .max_by_key(|pixmap| pixmap.width * pixmap.height)
        })
    }
}

/// What shows while the pointer rests on an item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tooltip {
    pub title: String,
    /// May hold a little HTML-like markup.
    pub text: String,
}

impl Tooltip {
    pub fn is_empty(&self) -> bool {
        self.title.trim().is_empty() && self.text.trim().is_empty()
    }
}

/// How an entry of a menu can be on or off (`toggle-type`, `toggle-state`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Toggle {
    #[default]
    None,
    /// A check box: `Ornament.CHECK` when on.
    Check(bool),
    /// One of a group of choices: `Ornament.DOT` when on.
    Radio(bool),
}

/// One entry of an item's menu (a DBusMenu item).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MenuItem {
    /// The application's number for it, for telling it what was chosen.
    pub id: i32,
    /// A line between entries (`type` "separator").
    pub separator: bool,
    /// As sent: an underscore marks the access key, two stand for one.
    pub label: String,
    pub enabled: bool,
    pub visible: bool,
    pub icon_name: Option<String>,
    /// A PNG image.
    #[serde(skip)]
    pub icon_data: Option<Arc<Vec<u8>>>,
    pub toggle: Toggle,
    /// Its children are a submenu (`children-display` "submenu"), which
    /// it also is where it has children whatever it says.
    pub submenu: bool,
    pub children: Vec<MenuItem>,
}

impl Default for MenuItem {
    fn default() -> Self {
        Self {
            id: 0,
            separator: false,
            label: String::new(),
            enabled: true,
            visible: true,
            icon_name: None,
            icon_data: None,
            toggle: Toggle::None,
            submenu: false,
            children: Vec::new(),
        }
    }
}

impl MenuItem {
    /// The label as it reads: the access key's underscore taken out.
    pub fn text(&self) -> String {
        let mut text = String::with_capacity(self.label.len());
        let mut characters = self.label.chars();
        while let Some(character) = characters.next() {
            if character == '_' {
                // "__" is an underscore; "_x" is "x" with its key marked.
                if let Some(next) = characters.next() {
                    text.push(next);
                }
            } else {
                text.push(character);
            }
        }
        text
    }

    pub fn is_submenu(&self) -> bool {
        !self.separator && (self.submenu || !self.children.is_empty())
    }

    /// The entries of its submenu that show ([`shown`]).
    pub fn shown_children(&self) -> Vec<&MenuItem> {
        shown(&self.children)
    }

    /// The entry with this number, here or below.
    pub fn find(&self, id: i32) -> Option<&MenuItem> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(id))
    }
}

/// The entries of a menu that show: the visible ones, without a line at
/// either end or two lines in a row (`PopupMenuBase._updateSeparatorVisibility`).
pub fn shown(items: &[MenuItem]) -> Vec<&MenuItem> {
    let mut rows: Vec<&MenuItem> = Vec::new();
    for item in items.iter().filter(|item| item.visible) {
        if item.separator && rows.last().is_none_or(|last| last.separator) {
            continue;
        }
        rows.push(item);
    }
    while rows.last().is_some_and(|last| last.separator) {
        rows.pop();
    }
    rows
}

/// An item's menu: the entries under its root.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Menu {
    pub items: Vec<MenuItem>,
}

impl Menu {
    /// The entries that show ([`shown`]).
    pub fn shown(&self) -> Vec<&MenuItem> {
        shown(&self.items)
    }

    pub fn is_empty(&self) -> bool {
        self.shown().is_empty()
    }

    /// The entry with this number, at any depth.
    pub fn find(&self, id: i32) -> Option<&MenuItem> {
        self.items.iter().find_map(|item| item.find(id))
    }
}

/// One application's indicator.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Item {
    /// Where it is on the bus, as the watcher lists it: the name it is
    /// under, then its object path.
    pub key: String,
    /// What the application calls it (`Id`). Not to be relied on to tell
    /// applications apart: every Electron application's is
    /// "chrome_status_icon_1".
    pub id: String,
    pub title: String,
    pub status: Status,
    pub icon: Icon,
    pub attention_icon: Icon,
    /// Drawn over a corner of the icon.
    pub overlay_icon: Icon,
    /// A directory where its icon names are looked for before the icon
    /// theme (`IconThemePath`).
    pub icon_theme_path: Option<String>,
    pub tooltip: Option<Tooltip>,
    /// Text it shows beside its icon (`XAyatanaLabel`).
    pub label: Option<String>,
    /// It is only a menu, which a click opens (`ItemIsMenu`).
    pub item_is_menu: bool,
    /// It answers `Activate`: what a click asks of an item that is not
    /// only a menu.
    pub activates: bool,
    /// It answers `ContextMenu`, showing a menu of its own; for an item
    /// without a DBusMenu.
    pub context_menu: bool,
    /// Its menu, once it has been read; `None` where it has none.
    pub menu: Option<Menu>,
    /// Names its application may go by, the likeliest first: what its
    /// process's systemd unit names it, its command's name, its `Id`.
    pub app_hints: Vec<String>,
    /// The process it belongs to.
    pub pid: Option<u32>,
}

impl Item {
    /// Whether it shows at all.
    pub fn visible(&self) -> bool {
        self.status != Status::Passive && !self.shown_icon().is_empty()
    }

    /// The icon to show now: the attention icon while it wants the user
    /// and has one.
    pub fn shown_icon(&self) -> &Icon {
        if self.status == Status::NeedsAttention && !self.attention_icon.is_empty() {
            &self.attention_icon
        } else {
            &self.icon
        }
    }

    /// Whether it has a menu with anything in it.
    pub fn has_menu(&self) -> bool {
        self.menu.as_ref().is_some_and(|menu| !menu.is_empty())
    }

    /// What a primary click does (`IndicatorStatusIcon`, with the click
    /// that activates being the single one): activate the item, or open
    /// its menu where it is only a menu or cannot be activated.
    pub fn click_opens_menu(&self) -> bool {
        self.has_menu() && (self.item_is_menu || !self.activates)
    }

    /// A name to show for it: its title, else its tooltip's, else its `Id`.
    pub fn name(&self) -> &str {
        let tooltip = self
            .tooltip
            .as_ref()
            .map(|tooltip| tooltip.title.trim())
            .filter(|title| !title.is_empty());
        Some(self.title.trim())
            .filter(|title| !title.is_empty())
            .or(tooltip)
            .unwrap_or(&self.id)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct State {
    /// In the order they came.
    pub items: Vec<Item>,
}

impl State {
    pub fn item(&self, key: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.key == key)
    }
}

/// Where the user put applications' indicators by dragging them: on the
/// bar or in the overflow menu, each in order. By the applications' ids
/// (desktop entry ids where they have one). Kept in the state file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Arrangement {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bar: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub overflow: Vec<String>,
}

/// Where the indicators that show go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Placed {
    pub bar: Vec<String>,
    pub overflow: Vec<String>,
}

impl Arrangement {
    pub fn is_empty(&self) -> bool {
        self.bar.is_empty() && self.overflow.is_empty()
    }

    /// Places the indicators of `shown` (applications' ids, in the order
    /// their indicators came), at most `room` of them on the bar. Those
    /// that were dragged somewhere go there, in their order; the others
    /// fill the bar and then the overflow. Where more were put on the bar
    /// than it has room for, the last of them overflow first.
    pub fn place(&self, shown: &[String], room: usize) -> Placed {
        let mut bar: Vec<String> = self
            .bar
            .iter()
            .filter(|app| shown.contains(app))
            .cloned()
            .collect();
        let mut overflow: Vec<String> = self
            .overflow
            .iter()
            .filter(|app| shown.contains(app) && !bar.contains(app))
            .cloned()
            .collect();
        for app in shown {
            if bar.contains(app) || overflow.contains(app) {
                continue;
            }
            if bar.len() < room {
                bar.push(app.clone());
            } else {
                overflow.push(app.clone());
            }
        }
        if bar.len() > room {
            let extra = bar.split_off(room);
            overflow.splice(0..0, extra);
        }
        Placed { bar, overflow }
    }

    /// The arrangement once `app`, which shows where `placed` says, is
    /// dragged to `index` among those of the bar (`to_bar`) or of the
    /// overflow. A bar that has no more room sends its last other
    /// indicator to the head of the overflow. Applications that are not
    /// showing keep their places for when they are back.
    pub fn moved(
        &self,
        placed: &Placed,
        app: &str,
        to_bar: bool,
        index: usize,
        room: usize,
    ) -> Arrangement {
        let mut bar = placed.bar.clone();
        let mut overflow = placed.overflow.clone();
        bar.retain(|other| other != app);
        overflow.retain(|other| other != app);
        if to_bar && room > 0 {
            bar.insert(index.min(bar.len()), app.to_owned());
            if bar.len() > room
                && let Some(last) = bar.iter().rposition(|other| other != app)
            {
                let bumped = bar.remove(last);
                overflow.insert(0, bumped);
            }
        } else {
            let index = if to_bar { 0 } else { index };
            overflow.insert(index.min(overflow.len()), app.to_owned());
        }
        let showing =
            |other: &String| placed.bar.contains(other) || placed.overflow.contains(other);
        let keep = |old: &[String], new: &mut Vec<String>| {
            for (position, other) in old.iter().enumerate() {
                if !showing(other) && other != app && !new.contains(other) {
                    new.insert(position.min(new.len()), other.clone());
                }
            }
        };
        keep(&self.bar, &mut bar);
        keep(&self.overflow, &mut overflow);
        Arrangement { bar, overflow }
    }
}

#[derive(Debug)]
pub enum Event {
    /// An item came, or something about it changed. Its menu is reported
    /// on its own ([`Event::Menu`]) and kept meanwhile.
    Item(Box<Item>),
    Menu {
        key: String,
        menu: Option<Menu>,
    },
    Gone(String),
    /// An item said it answers `Activate` and then did not.
    CannotActivate(String),
}

/// Where on the screen something was clicked, which the protocol passes
/// to the application as a hint for where to put what it shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// A primary click on an item that is not only a menu. `token` is an
    /// XDG activation token the application may raise a window with.
    Activate {
        key: String,
        at: Point,
        token: Option<String>,
    },
    /// A middle click.
    SecondaryActivate {
        key: String,
        at: Point,
        token: Option<String>,
    },
    /// A secondary click on an item without a DBusMenu.
    ContextMenu {
        key: String,
        at: Point,
    },
    /// The wheel: `delta` steps, down or to the right positive.
    Scroll {
        key: String,
        delta: i32,
        horizontal: bool,
    },
    /// The menu (`id` 0) or one of its submenus opened: the application
    /// is asked to bring it up to date (`AboutToShow`) and told.
    MenuOpened {
        key: String,
        id: i32,
    },
    MenuClosed {
        key: String,
        id: i32,
    },
    /// An entry of its menu was chosen.
    Click {
        key: String,
        id: i32,
        token: Option<String>,
    },
}

impl Model for State {
    type Event = Event;
    type Command = Command;

    fn apply(&mut self, event: Event) {
        match event {
            Event::Item(item) => {
                let mut item = *item;
                match self.items.iter_mut().find(|other| other.key == item.key) {
                    Some(old) => {
                        item.menu = old.menu.take();
                        *old = item;
                    }
                    None => self.items.push(item),
                }
            }
            Event::Menu { key, menu } => {
                if let Some(item) = self.items.iter_mut().find(|item| item.key == key) {
                    item.menu = menu;
                }
            }
            Event::Gone(key) => self.items.retain(|item| item.key != key),
            Event::CannotActivate(key) => {
                if let Some(item) = self.items.iter_mut().find(|item| item.key == key) {
                    item.activates = false;
                }
            }
        }
    }

    /// What is in an item and its menu is the application's to say.
    fn predict(&mut self, _command: &Command) {}
}

/// Where an item is that registered as `service` from the connection
/// `sender`: its bus name and object path. `service` is a bus name, with
/// the item at the protocol's path, or (as libappindicator does it) an
/// object path on the sender's own connection. A watcher's list gives
/// both together, the name and then the path.
pub fn locate(service: &str, sender: Option<&str>) -> Option<(String, String)> {
    const DEFAULT_PATH: &str = "/StatusNotifierItem";
    if service.starts_with('/') {
        return Some((sender?.to_owned(), service.to_owned()));
    }
    match service.find('/') {
        Some(slash) if slash > 0 => {
            Some((service[..slash].to_owned(), service[slash..].to_owned()))
        }
        Some(_) => None,
        None if service.is_empty() => None,
        None => Some((service.to_owned(), DEFAULT_PATH.to_owned())),
    }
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

/// The command's name in a process's command line: its program's, or
/// for an interpreter the script's.
pub fn command_name(arguments: &[String]) -> Option<String> {
    const INTERPRETERS: [&str; 8] = [
        "python", "perl", "ruby", "node", "sh", "bash", "java", "gjs",
    ];
    let base = |argument: &str| {
        argument
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
    };
    let program = base(arguments.first()?)?;
    let interpreted = INTERPRETERS.iter().any(|interpreter| {
        program
            .strip_prefix(interpreter)
            .is_some_and(|version| version.chars().all(|c| c.is_ascii_digit() || c == '.'))
    });
    if interpreted {
        arguments[1..]
            .iter()
            .find(|argument| !argument.starts_with('-'))
            .and_then(|script| base(script))
    } else {
        Some(program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str) -> Item {
        Item {
            key: key.to_owned(),
            id: "example".to_owned(),
            icon: Icon {
                name: Some("example".to_owned()),
                pixmaps: Vec::new(),
            },
            ..Item::default()
        }
    }

    fn entry(id: i32, label: &str) -> MenuItem {
        MenuItem {
            id,
            label: label.to_owned(),
            ..MenuItem::default()
        }
    }

    fn line(id: i32) -> MenuItem {
        MenuItem {
            id,
            separator: true,
            ..MenuItem::default()
        }
    }

    #[test]
    fn a_service_is_a_bus_name_or_a_path_on_the_sender() {
        assert_eq!(
            locate("org.kde.StatusNotifierItem-12-1", Some(":1.4")),
            Some((
                "org.kde.StatusNotifierItem-12-1".to_owned(),
                "/StatusNotifierItem".to_owned()
            ))
        );
        assert_eq!(
            locate("/org/ayatana/NotificationItem/solaar", Some(":1.4")),
            Some((
                ":1.4".to_owned(),
                "/org/ayatana/NotificationItem/solaar".to_owned()
            ))
        );
        // As a watcher lists them.
        assert_eq!(
            locate(":1.4/org/ayatana/NotificationItem/solaar", None),
            Some((
                ":1.4".to_owned(),
                "/org/ayatana/NotificationItem/solaar".to_owned()
            ))
        );
        assert_eq!(locate("/a/path", None), None);
        assert_eq!(locate("", Some(":1.4")), None);
    }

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
    fn a_command_is_named_by_its_script_under_an_interpreter() {
        let line = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            command_name(&line(&[
                "/usr/bin/python3",
                "-s",
                "/usr/bin/solaar",
                "--window=hide"
            ]))
            .as_deref(),
            Some("solaar")
        );
        assert_eq!(
            command_name(&line(&["/opt/Beeper/beeper", "--no-sandbox"])).as_deref(),
            Some("beeper")
        );
        assert_eq!(
            command_name(&line(&["pythonista"])).as_deref(),
            Some("pythonista")
        );
        assert_eq!(command_name(&[]), None);
    }

    #[test]
    fn labels_lose_their_access_keys() {
        assert_eq!(entry(1, "_Quit").text(), "Quit");
        assert_eq!(entry(1, "Save __as is").text(), "Save _as is");
        assert_eq!(entry(1, "Plain").text(), "Plain");
        assert_eq!(entry(1, "Trailing_").text(), "Trailing");
    }

    #[test]
    fn lines_only_show_between_entries() {
        let hidden = MenuItem {
            visible: false,
            ..entry(3, "Hidden")
        };
        let menu = Menu {
            items: vec![
                line(1),
                entry(2, "Open"),
                line(4),
                hidden,
                line(5),
                entry(6, "Quit"),
                line(7),
            ],
        };
        let ids: Vec<i32> = menu.shown().iter().map(|item| item.id).collect();
        assert_eq!(ids, [2, 4, 6]);
        assert!(!menu.is_empty());
        assert!(
            Menu {
                items: vec![line(1)]
            }
            .is_empty()
        );
        assert_eq!(menu.find(6).map(MenuItem::text).as_deref(), Some("Quit"));
    }

    #[test]
    fn the_largest_enough_picture_is_drawn() {
        let pixmap = |size: i32| {
            Arc::new(Pixmap::new(size, size, vec![0; (size * size * 4) as usize]).unwrap())
        };
        let icon = Icon {
            name: None,
            pixmaps: vec![pixmap(16), pixmap(64), pixmap(32)],
        };
        assert_eq!(icon.pixmap(20).unwrap().width, 32);
        assert_eq!(icon.pixmap(16).unwrap().width, 16);
        assert_eq!(icon.pixmap(128).unwrap().width, 64);
        assert!(Icon::default().pixmap(16).is_none());
        assert!(Pixmap::new(2, 2, vec![0; 15]).is_none(), "too little data");
        assert!(Pixmap::new(0, 2, Vec::new()).is_none());
    }

    #[test]
    fn a_click_activates_unless_the_item_is_only_a_menu() {
        let mut solaar = item(":1.4/org/ayatana/NotificationItem/solaar");
        solaar.menu = Some(Menu {
            items: vec![entry(1, "Quit")],
        });
        // libappindicator has no Activate.
        assert!(solaar.click_opens_menu());
        solaar.activates = true;
        assert!(!solaar.click_opens_menu());
        solaar.item_is_menu = true;
        assert!(solaar.click_opens_menu());
        // With nothing in the menu there is nothing to open.
        solaar.menu = Some(Menu::default());
        assert!(!solaar.click_opens_menu());
    }

    #[test]
    fn passive_items_and_those_without_an_icon_hide() {
        let mut chat = item("chat");
        assert!(chat.visible());
        chat.status = Status::Passive;
        assert!(!chat.visible());
        chat.status = Status::NeedsAttention;
        assert_eq!(chat.shown_icon().name.as_deref(), Some("example"));
        chat.attention_icon.name = Some("example-urgent".to_owned());
        assert_eq!(chat.shown_icon().name.as_deref(), Some("example-urgent"));
        chat.status = Status::Active;
        chat.icon = Icon::default();
        assert!(!chat.visible());
    }

    #[test]
    fn an_item_is_named_by_its_title_then_its_tooltip() {
        let mut chat = item("chat");
        assert_eq!(chat.name(), "example");
        chat.tooltip = Some(Tooltip {
            title: "Chat — 3 unread".to_owned(),
            text: String::new(),
        });
        assert_eq!(chat.name(), "Chat — 3 unread");
        chat.title = "Chat".to_owned();
        assert_eq!(chat.name(), "Chat");
    }

    #[test]
    fn items_keep_their_order_and_their_menu_through_changes() {
        let mut state = State::default();
        state.apply(Event::Item(Box::new(item("a"))));
        state.apply(Event::Item(Box::new(item("b"))));
        let menu = Menu {
            items: vec![entry(1, "Quit")],
        };
        state.apply(Event::Menu {
            key: "a".to_owned(),
            menu: Some(menu.clone()),
        });
        let mut changed = item("a");
        changed.title = "A".to_owned();
        changed.activates = true;
        state.apply(Event::Item(Box::new(changed)));
        let keys: Vec<&str> = state.items.iter().map(|item| item.key.as_str()).collect();
        assert_eq!(keys, ["a", "b"]);
        assert_eq!(state.item("a").unwrap().title, "A");
        assert_eq!(state.item("a").unwrap().menu.as_ref(), Some(&menu));

        state.apply(Event::CannotActivate("a".to_owned()));
        assert!(!state.item("a").unwrap().activates);
        state.apply(Event::Gone("a".to_owned()));
        assert!(state.item("a").is_none());
        assert_eq!(state.items.len(), 1);
    }

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn indicators_fill_the_bar_then_overflow() {
        let arrangement = Arrangement::default();
        let placed = arrangement.place(&ids(&["a", "b", "c"]), 2);
        assert_eq!(placed.bar, ["a", "b"]);
        assert_eq!(placed.overflow, ["c"]);
        let none = arrangement.place(&ids(&["a"]), 0);
        assert!(none.bar.is_empty());
        assert_eq!(none.overflow, ["a"]);
    }

    #[test]
    fn dragged_indicators_keep_their_places() {
        let arrangement = Arrangement {
            bar: ids(&["c", "gone"]),
            overflow: ids(&["a"]),
        };
        let placed = arrangement.place(&ids(&["a", "b", "c", "d"]), 2);
        assert_eq!(placed.bar, ["c", "b"], "a was put in the overflow");
        assert_eq!(placed.overflow, ["a", "d"]);
        // Less room than was arranged for: the last ones overflow first.
        let crowded = Arrangement {
            bar: ids(&["a", "b", "c"]),
            overflow: Vec::new(),
        };
        let placed = crowded.place(&ids(&["a", "b", "c"]), 2);
        assert_eq!(placed.bar, ["a", "b"]);
        assert_eq!(placed.overflow, ["c"]);
    }

    #[test]
    fn a_drag_onto_a_full_bar_sends_its_last_one_to_the_overflow() {
        let arrangement = Arrangement::default();
        let placed = arrangement.place(&ids(&["a", "b", "c"]), 2);
        let moved = arrangement.moved(&placed, "c", true, 0, 2);
        assert_eq!(moved.bar, ["c", "a"]);
        assert_eq!(moved.overflow, ["b"]);
        assert_eq!(moved.place(&ids(&["a", "b", "c"]), 2).bar, ["c", "a"]);

        // Dropped at the end of a full bar it still stays.
        let moved = arrangement.moved(&placed, "c", true, 2, 2);
        assert_eq!(moved.bar, ["a", "c"]);
        assert_eq!(moved.overflow, ["b"]);

        // Into the overflow, and along the bar.
        let moved = arrangement.moved(&placed, "a", false, 1, 2);
        assert_eq!(moved.bar, ["b"]);
        assert_eq!(moved.overflow, ["c", "a"]);
        let moved = arrangement.moved(&placed, "b", true, 0, 2);
        assert_eq!(moved.bar, ["b", "a"]);

        // A bar without room takes nothing.
        let none = arrangement.place(&ids(&["a"]), 0);
        let moved = arrangement.moved(&none, "a", true, 0, 0);
        assert!(moved.bar.is_empty());
        assert_eq!(moved.overflow, ["a"]);
    }

    #[test]
    fn a_drag_keeps_the_places_of_what_is_not_showing() {
        let arrangement = Arrangement {
            bar: ids(&["away", "a"]),
            overflow: ids(&["b", "elsewhere"]),
        };
        let placed = arrangement.place(&ids(&["a", "b"]), 3);
        assert_eq!(placed.bar, ["a"]);
        let moved = arrangement.moved(&placed, "b", true, 1, 3);
        assert_eq!(moved.bar, ["away", "a", "b"]);
        assert_eq!(moved.overflow, ["elsewhere"]);
    }

    #[test]
    fn a_scene_lists_items() {
        let state: State = toml::from_str(
            r#"
            [[items]]
            key = "org.kde.StatusNotifierItem-1-1/StatusNotifierItem"
            id = "chat"
            title = "Chat"
            icon = { name = "mail-unread" }
            activates = true
            app_hints = ["org.example.Chat"]

            [items.menu]
            items = [
                { id = 1, label = "_Show" },
                { id = 2, separator = true },
                { id = 3, label = "Do Not Disturb", toggle = { check = true } },
                { id = 4, label = "Status", submenu = true, children = [
                    { id = 5, label = "Online", toggle = { radio = true } },
                ] },
            ]
            "#,
        )
        .unwrap();
        let chat = &state.items[0];
        assert!(chat.visible());
        assert!(!chat.click_opens_menu());
        let menu = chat.menu.as_ref().unwrap();
        assert_eq!(menu.find(3).unwrap().toggle, Toggle::Check(true));
        assert!(menu.find(4).unwrap().is_submenu());
        assert!(menu.find(4).unwrap().enabled, "enabled unless it says");
        assert_eq!(menu.find(5).unwrap().toggle, Toggle::Radio(true));
    }
}
