// SPDX-License-Identifier: GPL-3.0-or-later

//! The menu a quick settings item opens under its row. Port of
//! `QuickToggleMenu` in `js/ui/quickSettings.js`, with the few kinds of item
//! from `js/ui/popupMenu.js` those menus use.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;

use crate::widgets::motion::Eased;
use crate::widgets::popup_menu::{self, item, switch};
use crate::widgets::set_class;

/// One row of a menu's list.
#[derive(Clone)]
pub struct Entry {
    /// Icon before the label (`PopupImageMenuItem`); `None` for none.
    pub icon: Option<String>,
    pub label: String,
    /// A second, dimmer text after the label, such as a battery level.
    pub detail: Option<String>,
    /// Small icon after the label, such as a network's padlock.
    pub badge: Option<&'static str>,
    /// A device's charge in percent, after the label.
    pub battery: Option<u8>,
    /// Draw the check mark ornament.
    pub checked: bool,
    /// A switch at the end, on or off, in place of the ornament.
    pub switch: Option<bool>,
    /// What a screen reader calls the row, when its texts would not say.
    pub accessible_name: Option<String>,
    pub activate: Rc<dyn Fn()>,
}

impl Entry {
    pub fn new(label: &str, activate: impl Fn() + 'static) -> Self {
        Self {
            icon: None,
            label: label.to_owned(),
            detail: None,
            badge: None,
            battery: None,
            checked: false,
            switch: None,
            accessible_name: None,
            activate: Rc::new(activate),
        }
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.to_owned());
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn switch(mut self, on: bool) -> Self {
        self.switch = Some(on);
        self
    }

    fn looks_like(&self, other: &Self) -> bool {
        let look = |entry: &Self| {
            let Self {
                icon,
                label,
                detail,
                badge,
                battery,
                checked,
                switch,
                accessible_name,
                activate: _,
            } = entry.clone();
            (
                icon,
                label,
                detail,
                badge,
                battery,
                checked,
                switch,
                accessible_name,
            )
        };
        look(self) == look(other)
    }
}

/// An entry on screen. It stays while there is one that looks the same, with
/// what a click does as it is now.
struct Row {
    entry: Rc<RefCell<Entry>>,
    button: gtk::Button,
}

/// quickSettings.js `POPUP_ANIMATION_TIME / 2`: a submenu unfolds for this
/// long, then its contents fade in for as long (and the other way round).
const UNFOLD_TIME: u32 = 200;

#[derive(Clone)]
pub struct ToggleMenu {
    /// `.quick-toggle-menu-container`: what the grid places under the row.
    pub root: gtk::Box,
    /// Its height, unfolding.
    revealer: gtk::Revealer,
    /// `.quick-toggle-menu`, whose opacity follows the unfolding.
    opacity: Rc<Eased>,
    header_icon: gtk::Image,
    /// The list of entries.
    section: gtk::Box,
    rows: Rc<RefCell<Vec<Row>>>,
    /// Shown instead of the list when it is empty.
    placeholder: gtk::Label,
    /// Separator and fixed entries below the list.
    footer: gtk::Box,
}

fn row(entry: &Entry) -> Row {
    let mut children: Vec<gtk::Widget> = Vec::new();
    if let Some(icon) = &entry.icon {
        children.push(
            gtk::Image::builder()
                .icon_name(icon)
                .css_classes(["popup-menu-icon"])
                .valign(gtk::Align::Center)
                .build()
                .upcast(),
        );
    }
    let label = gtk::Label::builder()
        .label(&entry.label)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    if entry.switch.is_some() {
        label.set_hexpand(true);
        label.set_xalign(0.0);
    }
    children.push(label.upcast());
    if let Some(badge) = entry.badge {
        children.push(
            gtk::Image::builder()
                .icon_name(badge)
                .css_classes(["popup-menu-badge"])
                .valign(gtk::Align::Center)
                .build()
                .upcast(),
        );
    }
    if let Some(level) = entry.battery {
        children.push(battery(level).upcast());
    }
    // `PopupMenu.Ornament.CHECK`: after the label, and keeping its place
    // when not shown. A row with a switch has none (`Ornament.HIDDEN`).
    if entry.switch.is_none() {
        let ornament = gtk::Image::builder()
            .css_classes(["popup-menu-ornament"])
            .valign(gtk::Align::Center)
            .build();
        if entry.checked {
            ornament.set_icon_name(Some("ornament-check-symbolic"));
        }
        children.push(ornament.upcast());
    }
    if let Some(detail) = &entry.detail {
        children.push(
            gtk::Label::builder()
                .label(detail)
                .css_classes(["device-subtitle"])
                .hexpand(true)
                .halign(gtk::Align::End)
                .build()
                .upcast(),
        );
    }

    if let Some(on) = entry.switch {
        children.push(switch(on).upcast());
    }

    let button = item(&children);
    if let Some(name) = &entry.accessible_name {
        button.update_property(&[gtk::accessible::Property::Label(name)]);
    }
    let entry = Rc::new(RefCell::new(entry.clone()));
    button.connect_clicked({
        let entry = Rc::clone(&entry);
        move |_| {
            let activate = Rc::clone(&entry.borrow().activate);
            activate();
        }
    });
    Row { entry, button }
}

/// A battery's level, as an icon and a percentage.
fn battery(level: u8) -> gtk::Box {
    let level = level.min(100);
    let icon = gtk::Image::builder()
        .icon_name(format!("battery-level-{}-symbolic", level / 10 * 10))
        .valign(gtk::Align::Center)
        .build();
    let text = gtk::Label::new(Some(&format!("{level}%")));
    let battery = gtk::Box::builder().css_classes(["device-battery"]).build();
    battery.append(&icon);
    battery.append(&text);
    battery
}

impl ToggleMenu {
    /// A menu with `setHeader(icon, title)` called on it.
    pub fn new(icon_name: &str, title: &str) -> Self {
        let header_icon = gtk::Image::builder()
            .icon_name(icon_name)
            .css_classes(["icon"])
            .valign(gtk::Align::Center)
            .build();
        let header_title = gtk::Label::builder()
            .label(title)
            .css_classes(["title"])
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        let header = gtk::Box::builder().css_classes(["header"]).build();
        header.append(&header_icon);
        header.append(&header_title);

        let section = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["popup-menu-section"])
            .build();
        // A `PopupMenuItem` with `reactive: false`: an item to look at
        // that does not light up under the pointer (popup_menu::separator).
        let placeholder = gtk::Label::builder()
            .css_classes(["popup-menu-item", "bt-menu-placeholder"])
            .can_target(false)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .visible(false)
            .build();
        let footer = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();

        let menu = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["quick-toggle-menu"])
            .build();
        menu.append(&header);
        menu.append(&section);
        menu.append(&placeholder);
        menu.append(&footer);

        let root = gtk::Box::builder()
            .css_classes(["quick-toggle-menu-container"])
            .visible(false)
            .build();
        menu.set_hexpand(true);
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(UNFOLD_TIME)
            .hexpand(true)
            .child(&menu)
            .build();
        root.append(&revealer);
        let opacity = Rc::new(Eased::new(&menu, 1.0, {
            let menu = menu.downgrade();
            move |opacity| {
                if let Some(menu) = menu.upgrade() {
                    menu.set_opacity(opacity);
                }
            }
        }));
        // `open`'s and `close`'s second halves.
        revealer.connect_child_revealed_notify({
            let (root, opacity) = (root.downgrade(), Rc::clone(&opacity));
            move |revealer| {
                if revealer.is_child_revealed() {
                    if revealer.reveals_child() {
                        opacity.ease(1.0, UNFOLD_TIME, adw::Easing::EaseOutQuad, || {});
                    }
                } else if !revealer.reveals_child()
                    && let Some(root) = root.upgrade()
                {
                    root.set_visible(false);
                }
            }
        });
        Self {
            root,
            revealer,
            opacity,
            header_icon,
            section,
            rows: Rc::default(),
            placeholder,
            footer,
        }
    }

    /// Unfolds and then shows its contents, or hides them and then folds
    /// (`QuickToggleMenu.open` and `close`).
    pub fn set_open(&self, open: bool) {
        if open {
            if self.revealer.reveals_child() && self.root.is_visible() {
                return;
            }
            self.root.set_visible(true);
            self.opacity.jump(0.0);
            self.revealer.set_reveal_child(true);
            // Already unfolded (it was closing): only the fade is left.
            if self.revealer.is_child_revealed() {
                self.opacity
                    .ease(1.0, UNFOLD_TIME, adw::Easing::EaseOutQuad, || {});
            }
        } else {
            if !self.revealer.reveals_child() {
                return;
            }
            let revealer = self.revealer.downgrade();
            // "duration * (opacity / 255)"
            let duration = (f64::from(UNFOLD_TIME) * self.opacity.value()).round() as u32;
            self.opacity
                .ease(0.0, duration, adw::Easing::EaseOutQuad, move || {
                    if let Some(revealer) = revealer.upgrade() {
                        revealer.set_reveal_child(false);
                    }
                });
        }
    }

    /// Folds away at once.
    pub fn shut(&self) {
        self.opacity.jump(0.0);
        self.root.set_visible(false);
        self.revealer.set_reveal_child(false);
    }

    /// The header icon is drawn on the accent colour while the menu's item
    /// is switched on (`_syncChecked`).
    pub fn set_active(&self, active: bool) {
        set_class(&self.header_icon, "active", active);
    }

    /// Shows `entries` as the list.
    pub fn set_entries(&self, entries: &[Entry]) {
        let mut old = self.rows.take();
        let rows: Vec<Row> = entries
            .iter()
            .map(|entry| {
                let same = old
                    .iter()
                    .position(|row| row.entry.borrow().looks_like(entry));
                same.map_or_else(
                    || row(entry),
                    |index| {
                        let row = old.remove(index);
                        row.entry.replace(entry.clone());
                        row
                    },
                )
            })
            .collect();
        for row in old {
            self.section.remove(&row.button);
        }
        let mut previous: Option<gtk::Button> = None;
        for row in &rows {
            if row.button.parent().is_none() {
                self.section
                    .insert_child_after(&row.button, previous.as_ref());
            } else if row.button.prev_sibling() != previous.clone().map(Cast::upcast) {
                self.section
                    .reorder_child_after(&row.button, previous.as_ref());
            }
            previous = Some(row.button.clone());
        }
        self.rows.replace(rows);
        self.section.set_visible(!entries.is_empty());
        self.placeholder
            .set_visible(entries.is_empty() && !self.placeholder.label().is_empty());
    }

    /// The text shown while the list is empty.
    pub fn set_placeholder(&self, text: &str) {
        self.placeholder.set_label(text);
        self.placeholder
            .set_visible(self.section.first_child().is_none() && !text.is_empty());
    }

    /// `PopupSeparatorMenuItem`, below the list.
    pub fn add_separator(&self) {
        self.footer.append(&popup_menu::separator(None));
    }

    /// A plain entry below the list (`addAction`, `addSettingsAction`).
    /// Returns its button so the caller can hide or disable it.
    pub fn add_action(&self, label: &str, activate: impl Fn() + 'static) -> gtk::Button {
        let button = item(&[gtk::Label::new(Some(label)).upcast()]);
        button.connect_clicked(move |_| activate());
        self.footer.append(&button);
        button
    }
}
