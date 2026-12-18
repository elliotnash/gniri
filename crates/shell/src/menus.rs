// SPDX-License-Identifier: GPL-3.0-or-later

//! Which menu is open.
//!
//! One piece of state shared by the panel (whose buttons show as pressed
//! while their menu is open), the stage (which shows the menu) and the debug
//! interface (which opens menus for screenshots).

use serde::{Deserialize, Serialize};

use crate::widgets::boxpointer::{Rect, Side};

/// A menu the stage shows: one of the panel's, or an application's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Menu {
    QuickSettings,
    /// The calendar and the notification list, under the clock. Its name
    /// is the one `gniri msg` and GNOME have for it.
    #[allow(clippy::enum_variant_names)]
    DateMenu,
    /// The menu of an application's icon in the overview. It opens from
    /// an icon, never by name ([`Menus::open_app`]).
    #[value(skip)]
    App,
    /// A menu of the quick search's: a section's, or its help. It opens
    /// from a button, never by name ([`Menus::open_search`]).
    #[value(skip)]
    Search,
    /// The menu of an application's indicator in the bar, or of the
    /// bar's overflow button. It opens from its button
    /// ([`Menus::toggle_tray`]).
    #[value(skip)]
    Tray,
    /// Claude Code's sessions, under their indicator in the bar
    /// ([`Menus::toggle_claude`]).
    #[value(skip)]
    Claude,
}

/// A menu that opens from the bar's indicators, and the button it opened
/// from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenu {
    /// The indicator (its key on the bus), or `None` for the overflow's
    /// menu, which lists the indicators the bar has no room for.
    pub item: Option<String>,
    /// The button, on its output. The menu opens under it.
    pub source: Rect,
}

/// Which of the quick search's menus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchMenuKind {
    /// A provider's section: its application, and hiding it from the
    /// search. By the provider's desktop entry id.
    Section(String),
    /// The keys, and the categories that were hidden.
    Help,
}

/// A menu of the quick search's, and the button it opened from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMenu {
    pub kind: SearchMenuKind,
    /// The button, on its output. The menu opens under it.
    pub source: Rect,
    /// It was opened from the keyboard, which is then on its first item.
    pub keyboard: bool,
}

/// The Claude menu, and the indicator it opened under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaudeMenu {
    /// The indicator, on its output.
    pub source: Rect,
    /// It was opened from the keyboard, which is then on its first item.
    pub keyboard: bool,
    /// The session, by its process, whose row opens unfolded with the
    /// keyboard in its reply field.
    pub unfold: Option<u32>,
}

/// The menu of an application's icon: whose it is and where it points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppMenu {
    /// The application: its desktop entry's id, or the application id of
    /// windows that have no entry.
    pub app: String,
    /// The icon it opened from, on its output.
    pub source: Rect,
    /// The side of the menu the icon is on.
    pub side: Side,
    /// It was opened from the keyboard, which is then on its first item
    /// (`AppIcon._onKeyboardPopupMenu`).
    pub keyboard: bool,
}

/// A menu inside the quick settings menu, opened from one of its items.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Submenu {
    Wifi,
    Vpn,
    Bluetooth,
    PowerMode,
    Caffeine,
    /// The output device list beside the volume slider.
    SoundOutput,
    SoundInput,
    /// Suspend, log out and so on, from the power button.
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open {
    pub menu: Menu,
    /// Connector name of the output it is shown on. `None` matches an
    /// output without a name.
    pub output: Option<String>,
    pub submenu: Option<Submenu>,
    /// Key of the notification source whose group is open in the date
    /// menu's list.
    pub group: Option<String>,
    /// What an application's menu is of, while that is the menu.
    pub app: Option<AppMenu>,
    /// Which of the quick search's menus, while that is the menu.
    pub search: Option<SearchMenu>,
    /// Which of the bar's indicators' menus, while that is the menu.
    pub tray: Option<TrayMenu>,
    /// What the Claude menu opened from, while that is the menu.
    pub claude: Option<ClaudeMenu>,
}

impl Open {
    fn of(menu: Menu, output: Option<&str>) -> Self {
        Self {
            menu,
            output: output.map(str::to_owned),
            submenu: None,
            group: None,
            app: None,
            search: None,
            tray: None,
            claude: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Menus {
    pub open: Option<Open>,
}

impl Menus {
    pub fn is_open(&self, menu: Menu, output: Option<&str>) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| open.menu == menu && open.output.as_deref() == output)
    }

    /// Opens one of the panel's menus. An application's menu has an icon
    /// to open from, and is not opened by name.
    pub fn open(&mut self, menu: Menu, output: Option<&str>) {
        if !matches!(menu, Menu::App | Menu::Search | Menu::Tray | Menu::Claude)
            && !self.is_open(menu, output)
        {
            self.open = Some(Open::of(menu, output));
        }
    }

    /// Opens the menu of an application's icon, in place of whatever menu
    /// is open.
    pub fn open_app(&mut self, app: AppMenu, output: Option<&str>) {
        self.open = Some(Open {
            app: Some(app),
            ..Open::of(Menu::App, output)
        });
    }

    /// The application whose menu is open.
    pub fn app(&self) -> Option<&AppMenu> {
        self.open.as_ref().and_then(|open| open.app.as_ref())
    }

    /// Opens one of the quick search's menus, in place of whatever menu
    /// is open.
    pub fn open_search(&mut self, menu: SearchMenu, output: Option<&str>) {
        self.open = Some(Open {
            search: Some(menu),
            ..Open::of(Menu::Search, output)
        });
    }

    /// The quick search's menu that is open.
    pub fn search(&self) -> Option<&SearchMenu> {
        self.open.as_ref().and_then(|open| open.search.as_ref())
    }

    /// What clicking an indicator or the overflow button does: open its
    /// menu in place of whatever menu is open, or close it if it is the
    /// one showing.
    pub fn toggle_tray(&mut self, menu: TrayMenu, output: Option<&str>) {
        let showing = self.open.as_ref().is_some_and(|open| {
            open.output.as_deref() == output
                && open
                    .tray
                    .as_ref()
                    .is_some_and(|tray| tray.item == menu.item)
        });
        if showing {
            self.close();
            return;
        }
        self.open = Some(Open {
            tray: Some(menu),
            ..Open::of(Menu::Tray, output)
        });
    }

    /// Opens the Claude menu, or closes it if it is showing on that
    /// output.
    pub fn toggle_claude(&mut self, menu: ClaudeMenu, output: Option<&str>) {
        if self.is_open(Menu::Claude, output) {
            self.close();
            return;
        }
        self.open = Some(Open {
            claude: Some(menu),
            ..Open::of(Menu::Claude, output)
        });
    }

    /// The Claude menu, while it is open.
    pub fn claude(&self) -> Option<ClaudeMenu> {
        self.open.as_ref().and_then(|open| open.claude)
    }

    /// The bar's menu that is open: an indicator's or the overflow's.
    pub fn tray(&self) -> Option<&TrayMenu> {
        self.open.as_ref().and_then(|open| open.tray.as_ref())
    }

    pub fn close(&mut self) {
        self.open = None;
    }

    /// What clicking a panel button does: open its menu, or close it if it
    /// is the one showing.
    pub fn toggle(&mut self, menu: Menu, output: Option<&str>) {
        if self.is_open(menu, output) {
            self.close();
        } else {
            self.close();
            self.open(menu, output);
        }
    }

    pub fn submenu(&self) -> Option<Submenu> {
        self.open.as_ref().and_then(|open| open.submenu)
    }

    /// Opens `submenu` (closing any other), or closes it with `None`. Does
    /// nothing unless the quick settings menu is open.
    pub fn set_submenu(&mut self, submenu: Option<Submenu>) {
        if let Some(open) = &mut self.open
            && open.menu == Menu::QuickSettings
        {
            open.submenu = submenu;
        }
    }

    /// What clicking a menu arrow does: open `submenu` (closing any other),
    /// or close it if it is the one showing. Opening also reports so, for
    /// what should only happen then.
    pub fn toggle_submenu(&mut self, submenu: Submenu) -> bool {
        let opening = self.submenu() != Some(submenu);
        self.set_submenu(opening.then_some(submenu));
        opening && self.submenu() == Some(submenu)
    }

    /// The notification source whose group is open in the date menu.
    pub fn group(&self) -> Option<&str> {
        self.open.as_ref().and_then(|open| open.group.as_deref())
    }

    /// Opens the group of the source called `group` in the date menu's list
    /// (closing any other), or closes it with `None`. Does nothing unless
    /// the date menu is open.
    pub fn set_group(&mut self, group: Option<String>) {
        if let Some(open) = &mut self.open
            && open.menu == Menu::DateMenu
        {
            open.group = group;
        }
    }

    /// What Escape does: close the innermost thing that is open.
    pub fn back(&mut self) {
        if self.submenu().is_some() {
            self.set_submenu(None);
        } else if self.group().is_some() {
            self.set_group(None);
        } else {
            self.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_buttons_toggle_their_menu_per_output() {
        let mut menus = Menus::default();
        menus.toggle(Menu::QuickSettings, Some("eDP-1"));
        assert!(menus.is_open(Menu::QuickSettings, Some("eDP-1")));
        assert!(!menus.is_open(Menu::QuickSettings, Some("HDMI-A-1")));

        // The same button on another output moves the menu there.
        menus.toggle(Menu::QuickSettings, Some("HDMI-A-1"));
        assert!(menus.is_open(Menu::QuickSettings, Some("HDMI-A-1")));
        menus.toggle(Menu::QuickSettings, Some("HDMI-A-1"));
        assert_eq!(menus, Menus::default());
    }

    #[test]
    fn escape_closes_the_submenu_first() {
        let mut menus = Menus::default();
        menus.set_submenu(Some(Submenu::Wifi));
        assert_eq!(menus.submenu(), None, "no menu is open");

        menus.open(Menu::QuickSettings, None);
        menus.set_submenu(Some(Submenu::Wifi));
        menus.set_submenu(Some(Submenu::PowerMode));
        assert_eq!(menus.submenu(), Some(Submenu::PowerMode));
        menus.back();
        assert!(menus.is_open(Menu::QuickSettings, None));
        assert_eq!(menus.submenu(), None);
        menus.back();
        assert_eq!(menus, Menus::default());
    }

    #[test]
    fn one_menu_at_a_time_and_only_quick_settings_has_submenus() {
        let mut menus = Menus::default();
        menus.toggle(Menu::QuickSettings, None);
        menus.set_submenu(Some(Submenu::Wifi));
        menus.toggle(Menu::DateMenu, None);
        assert!(menus.is_open(Menu::DateMenu, None));
        assert!(!menus.is_open(Menu::QuickSettings, None));
        assert_eq!(
            menus.submenu(),
            None,
            "the other menu took its submenu along"
        );
        menus.set_submenu(Some(Submenu::Wifi));
        assert_eq!(menus.submenu(), None);
        menus.back();
        assert_eq!(menus, Menus::default());
    }

    #[test]
    fn escape_closes_an_open_group_first() {
        let mut menus = Menus::default();
        menus.set_group(Some("mail".to_owned()));
        assert_eq!(menus.group(), None, "no menu is open");
        menus.open(Menu::QuickSettings, None);
        menus.set_group(Some("mail".to_owned()));
        assert_eq!(menus.group(), None, "quick settings has no groups");

        menus.toggle(Menu::DateMenu, None);
        menus.set_group(Some("mail".to_owned()));
        assert_eq!(menus.group(), Some("mail"));
        menus.back();
        assert!(menus.is_open(Menu::DateMenu, None));
        assert_eq!(menus.group(), None);
        menus.back();
        assert_eq!(menus, Menus::default());
    }

    #[test]
    fn a_menu_arrow_toggles_its_submenu() {
        let mut menus = Menus::default();
        assert!(!menus.toggle_submenu(Submenu::Wifi), "no menu is open");
        assert_eq!(menus.submenu(), None);

        menus.open(Menu::QuickSettings, None);
        assert!(menus.toggle_submenu(Submenu::Wifi));
        assert_eq!(menus.submenu(), Some(Submenu::Wifi));
        assert!(
            menus.toggle_submenu(Submenu::Bluetooth),
            "another one swaps"
        );
        assert_eq!(menus.submenu(), Some(Submenu::Bluetooth));
        assert!(!menus.toggle_submenu(Submenu::Bluetooth));
        assert_eq!(menus.submenu(), None);
        assert!(
            menus.is_open(Menu::QuickSettings, None),
            "closing the submenu leaves the menu"
        );
    }

    #[test]
    fn an_applications_menu_opens_from_its_icon_alone() {
        let mut menus = Menus::default();
        menus.open(Menu::App, None);
        assert_eq!(menus, Menus::default(), "there is no icon to point at");

        let files = AppMenu {
            app: "org.gnome.Nautilus".to_owned(),
            source: Rect {
                x: 100,
                y: 600,
                width: 76,
                height: 88,
            },
            side: Side::Bottom,
            keyboard: false,
        };
        menus.open(Menu::QuickSettings, Some("eDP-1"));
        menus.set_submenu(Some(Submenu::Wifi));
        menus.open_app(files.clone(), Some("eDP-1"));
        assert!(menus.is_open(Menu::App, Some("eDP-1")));
        assert_eq!(menus.app(), Some(&files));
        assert_eq!(menus.submenu(), None, "the other menu went, with its own");

        // It has nothing inside to go back out of.
        menus.back();
        assert_eq!(menus, Menus::default());

        menus.open_app(files, None);
        menus.toggle(Menu::DateMenu, None);
        assert_eq!(menus.app(), None);
    }

    #[test]
    fn an_indicators_menu_toggles_from_its_button() {
        let source = Rect {
            x: 900,
            y: 0,
            width: 30,
            height: 32,
        };
        let chat = TrayMenu {
            item: Some("chat".to_owned()),
            source,
        };
        let overflow = TrayMenu { item: None, source };
        let mut menus = Menus::default();
        menus.open(Menu::Tray, None);
        assert_eq!(menus, Menus::default(), "it has no button to open from");

        menus.toggle(Menu::QuickSettings, Some("eDP-1"));
        menus.toggle_tray(chat.clone(), Some("eDP-1"));
        assert!(menus.is_open(Menu::Tray, Some("eDP-1")));
        assert_eq!(menus.tray(), Some(&chat));
        // Another indicator's takes its place; the same one closes it.
        menus.toggle_tray(overflow.clone(), Some("eDP-1"));
        assert_eq!(menus.tray(), Some(&overflow));
        menus.toggle_tray(overflow.clone(), Some("eDP-1"));
        assert_eq!(menus, Menus::default());
        // On another output it is another menu.
        menus.toggle_tray(chat.clone(), Some("eDP-1"));
        menus.toggle_tray(chat, Some("HDMI-A-1"));
        assert!(menus.is_open(Menu::Tray, Some("HDMI-A-1")));
        menus.back();
        assert_eq!(menus, Menus::default());
    }

    #[test]
    fn reopening_keeps_the_submenu() {
        let mut menus = Menus::default();
        menus.open(Menu::QuickSettings, None);
        menus.set_submenu(Some(Submenu::Bluetooth));
        menus.open(Menu::QuickSettings, None);
        assert_eq!(menus.submenu(), Some(Submenu::Bluetooth));
    }
}
