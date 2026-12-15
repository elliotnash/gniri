// SPDX-License-Identifier: GPL-3.0-or-later

//! The menu of an application's indicator, and the overflow's.
//!
//! An indicator's menu is its DBusMenu drawn as GNOME's menus are, which is
//! what `dbusMenu.js` makes of it: its entries, a line between parts, a
//! check mark or a dot after what is on, and submenus that unfold in place
//! under their entry (`PopupSubMenuMenuItem`), one at a time. The
//! overflow's menu has a row for each indicator the bar has no room for,
//! which unfolds that indicator's menu in the same way.
//!
//! Widget tree, with the actors it stands for:
//!
//! ```text
//! GniriFrosted.popup-menu-content.tray-menu      the menu's box pointer and bin
//!   clamp
//!     box.tray-menu-items                          PopupMenu.box
//!       button.popup-menu-item                       an entry
//!       box.popup-separator-menu-item                a line
//!       button.popup-menu-item.popup-submenu-menu-item   PopupSubMenuMenuItem
//!       revealer                                       its submenu, unfolding
//!         box.popup-sub-menu                           PopupSubMenu
//!           box.popup-sub-menu-box                       its box
//! ```
//!
//! The menu follows its indicator while it shows: an application that
//! changes an entry, or fills its menu in only once asked
//! (`AboutToShow`), has the change show at once. What was unfolded, and
//! the entry the keyboard was on, stay so.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::tray::{self, Command, Item, MenuItem, Toggle};
use gtk::{gdk, glib};

use super::{activation_token, point_under, show_icon};
use crate::menus::TrayMenu;
use crate::services::Services;
use crate::widgets::boxpointer::Side;
use crate::widgets::frosted::Frosted;
use crate::widgets::popup_menu;

/// popupMenu.js: a submenu unfolds and folds in this long.
const SUBMENU_ANIMATION: u32 = 250;
/// `.app-menu { max-width: 27.25em }` at the theme's 11pt, in points, as
/// the application menus have it: the most the menu takes, whatever the
/// entries' labels.
const MAX_WIDTH: f64 = 27.25 * 11.0;
/// `.popup-menu-content`'s padding and border on both sides: 14px, in
/// points.
const CONTENT_FRAME: f64 = 14.0 * 0.75;

/// Something unfolded: an indicator (by its key), and the entry of its
/// menu; 0 is its row in the overflow's menu.
type Place = (String, i32);

/// A submenu's row and what unfolds under it.
struct Fold {
    row: gtk::Button,
    revealer: gtk::Revealer,
    /// The first of its entries the keyboard can go to.
    content: gtk::Box,
}

struct View {
    services: Rc<Services>,
    /// The indicator whose menu it is, or `None` for the overflow's.
    item: Option<String>,
    /// For the overflow's: the indicators it lists.
    listed: Vec<String>,
    items: gtk::Box,
    /// What is unfolded, from the outermost in: at most one in each
    /// submenu, as in GNOME.
    open: RefCell<Vec<Place>>,
    folds: RefCell<HashMap<Place, Fold>>,
    /// Every entry's row, to give the keyboard back to after a rebuild.
    rows: RefCell<HashMap<Place, gtk::Button>>,
}

/// Keeps a tray menu up to date while it shows. Dropping it stops that,
/// and tells the applications their menus closed.
pub struct Live {
    view: Rc<View>,
    _subscription: Subscription,
}

impl Drop for Live {
    fn drop(&mut self) {
        let view = &self.view;
        let open = view.open.take();
        for (key, id) in open.into_iter().rev() {
            view.services.tray.send(Command::MenuClosed { key, id });
        }
        if let Some(key) = &view.item {
            view.services.tray.send(Command::MenuClosed {
                key: key.clone(),
                id: 0,
            });
        }
    }
}

impl View {
    fn send(&self, command: Command) {
        self.services.tray.send(command);
    }

    /// Folds what is unfolded from `depth` in, telling the applications,
    /// the innermost first.
    fn fold_from(&self, depth: usize, animate: bool) {
        let folded: Vec<Place> = {
            let mut open = self.open.borrow_mut();
            let at = depth.min(open.len());
            open.split_off(at)
        };
        let folds = self.folds.borrow();
        for (index, place) in folded.iter().enumerate().rev() {
            if let Some(fold) = folds.get(place) {
                // Only the outermost one is seen folding.
                set_unfolded(fold, false, animate && index == 0);
            }
            self.send(Command::MenuClosed {
                key: place.0.clone(),
                id: place.1,
            });
        }
    }

    /// What a click on a submenu's row does: unfold it in place of any
    /// other at its depth, or fold it if it is unfolded.
    fn toggle(&self, place: &Place, depth: usize) -> bool {
        let unfolded = self.open.borrow().get(depth) == Some(place);
        self.fold_from(depth, true);
        if unfolded {
            return false;
        }
        self.open.borrow_mut().push(place.clone());
        if let Some(fold) = self.folds.borrow().get(place) {
            set_unfolded(fold, true, true);
        }
        self.send(Command::MenuOpened {
            key: place.0.clone(),
            id: place.1,
        });
        true
    }

    /// Chooses an entry: the application is told, and the menu closes
    /// (`PopupMenuBase.itemActivated`).
    fn choose(&self, key: &str, id: i32) {
        self.send(Command::Click {
            key: key.to_owned(),
            id,
            token: activation_token(),
        });
        self.services.menus.update(|menus| menus.close());
    }

    /// Fills the menu in again from what its indicators are now, keeping
    /// what was unfolded and the entry the keyboard was on. `None` for an
    /// indicator that has gone.
    fn rebuild(self: &Rc<Self>, items: &[Option<Item>]) {
        let focused = self
            .rows
            .borrow()
            .iter()
            .find(|(_, row)| row.has_focus())
            .map(|(place, _)| place.clone());
        while let Some(child) = self.items.first_child() {
            self.items.remove(&child);
        }
        self.folds.borrow_mut().clear();
        self.rows.borrow_mut().clear();

        match &self.item {
            Some(key) => {
                if let Some(menu) = items
                    .first()
                    .and_then(Option::as_ref)
                    .and_then(|item| item.menu.as_ref())
                {
                    self.fill(&self.items, key, &menu.items, 0);
                }
            }
            None => {
                for item in items.iter().flatten() {
                    self.overflow_row(item);
                }
            }
        }

        // Unfolded as before, as far as it still can be.
        let open = self.open.take();
        let folds = self.folds.borrow();
        let mut kept = Vec::new();
        for place in open {
            match folds.get(&place) {
                Some(fold) => {
                    set_unfolded(fold, true, false);
                    kept.push(place);
                }
                None => break,
            }
        }
        drop(folds);
        self.open.replace(kept);
        if let Some(row) = focused.and_then(|place| self.rows.borrow().get(&place).cloned()) {
            row.grab_focus();
        }
    }

    /// Puts the entries of a menu in `container`.
    fn fill(self: &Rc<Self>, container: &gtk::Box, key: &str, entries: &[MenuItem], depth: usize) {
        for entry in tray::shown(entries) {
            let place = (key.to_owned(), entry.id);
            if entry.separator {
                container.append(&popup_menu::separator(None));
            } else if entry.is_submenu() {
                // `PopupSubMenuMenuItem`: no ornament, and no icon.
                let fold = self.fold_row(&place, depth, None, &entry.text(), container);
                fold.row.set_sensitive(entry.enabled);
                self.fill(&fold.content, key, &entry.children, depth + 1);
                self.folds.borrow_mut().insert(place, fold);
            } else {
                let button = entry_button(entry);
                button.connect_clicked({
                    let (view, key, id) = (Rc::downgrade(self), key.to_owned(), entry.id);
                    move |_| {
                        if let Some(view) = view.upgrade() {
                            view.choose(&key, id);
                        }
                    }
                });
                container.append(&button);
                self.rows.borrow_mut().insert(place, button);
            }
        }
    }

    /// An indicator's row in the overflow's menu: its menu unfolds under
    /// it, or where it has none it is activated.
    fn overflow_row(self: &Rc<Self>, item: &Item) {
        let image = gtk::Image::builder()
            .css_classes(["popup-menu-icon", "tray-menu-icon"])
            .valign(gtk::Align::Center)
            .build();
        if show_icon(&image, item) {
            image.add_css_class("symbolic");
        }
        let place = (item.key.clone(), 0);
        let menu = item.menu.as_ref().filter(|_| item.has_menu());
        if let Some(menu) = menu {
            let fold = self.fold_row(&place, 0, Some(image.upcast()), item.name(), &self.items);
            self.fill(&fold.content, &item.key, &menu.items, 1);
            self.folds.borrow_mut().insert(place, fold);
            return;
        }
        let label = gtk::Label::builder()
            .label(item.name())
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .hexpand(true)
            .build();
        let button = popup_menu::item(&[image.upcast(), label.upcast()]);
        button.set_sensitive(item.activates);
        button.connect_clicked({
            let (view, key) = (Rc::downgrade(self), item.key.clone());
            move |button| {
                if let Some(view) = view.upgrade() {
                    view.send(Command::Activate {
                        key: key.clone(),
                        at: point_under(button),
                        token: activation_token(),
                    });
                    view.services.menus.update(|menus| menus.close());
                }
            }
        });
        self.items.append(&button);
        self.rows.borrow_mut().insert(place, button);
    }

    /// A submenu's row in `container`, and under it the box its entries
    /// go in, folded.
    fn fold_row(
        self: &Rc<Self>,
        place: &Place,
        depth: usize,
        icon: Option<gtk::Widget>,
        label: &str,
        container: &gtk::Box,
    ) -> Fold {
        let mut children: Vec<gtk::Widget> = icon.into_iter().collect();
        children.push(
            gtk::Label::builder()
                .label(label)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .xalign(0.0)
                .hexpand(true)
                .build()
                .upcast(),
        );
        children.push(
            gtk::Image::builder()
                .icon_name("pan-end-symbolic")
                .css_classes(["popup-menu-arrow"])
                .valign(gtk::Align::Center)
                .build()
                .upcast(),
        );
        let row = popup_menu::item(&children);
        row.add_css_class("popup-submenu-menu-item");
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["popup-sub-menu-box"])
            .build();
        let sub_menu = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["popup-sub-menu"])
            .build();
        sub_menu.append(&content);
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(SUBMENU_ANIMATION)
            .reveal_child(false)
            .child(&sub_menu)
            .build();

        row.connect_clicked({
            let (view, place) = (Rc::downgrade(self), place.clone());
            move |_| {
                if let Some(view) = view.upgrade() {
                    view.toggle(&place, depth);
                }
            }
        });
        // The right arrow goes into a submenu (`PopupSubMenuMenuItem`),
        // the left one back out to its row (`PopupSubMenu._onKeyPress`).
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed({
            let (view, place, content) = (Rc::downgrade(self), place.clone(), content.clone());
            move |controller, key, _, _| {
                let Some(view) = view.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let rtl = controller
                    .widget()
                    .is_some_and(|widget| widget.direction() == gtk::TextDirection::Rtl);
                let inward = if rtl { gdk::Key::Left } else { gdk::Key::Right };
                if key == inward {
                    if view.open.borrow().get(depth) != Some(&place) {
                        view.toggle(&place, depth);
                    }
                    content.child_focus(gtk::DirectionType::TabForward);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        });
        row.add_controller(keys);
        let back = gtk::EventControllerKey::new();
        back.connect_key_pressed({
            let (view, place, row) = (Rc::downgrade(self), place.clone(), row.clone());
            move |controller, key, _, _| {
                let Some(view) = view.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let rtl = controller
                    .widget()
                    .is_some_and(|widget| widget.direction() == gtk::TextDirection::Rtl);
                let outward = if rtl { gdk::Key::Right } else { gdk::Key::Left };
                if key == outward && view.open.borrow().get(depth) == Some(&place) {
                    view.toggle(&place, depth);
                    row.grab_focus();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        });
        sub_menu.add_controller(back);

        container.append(&row);
        container.append(&revealer);
        self.rows.borrow_mut().insert(place.clone(), row.clone());
        Fold {
            row,
            revealer,
            content,
        }
    }
}

/// Shows a submenu unfolded or folded, its row's arrow turned with it.
fn set_unfolded(fold: &Fold, unfolded: bool, animate: bool) {
    let duration = fold.revealer.transition_duration();
    if !animate {
        fold.revealer.set_transition_duration(0);
    }
    fold.revealer.set_reveal_child(unfolded);
    if !animate {
        fold.revealer.set_transition_duration(duration);
    }
    if unfolded {
        fold.row.add_css_class("open");
    } else {
        fold.row.remove_css_class("open");
    }
}

/// An entry's own icon: a name of the icon theme or a picture.
fn entry_icon(entry: &MenuItem) -> Option<gtk::Widget> {
    let image = gtk::Image::builder()
        .css_classes(["popup-menu-icon"])
        .valign(gtk::Align::Center)
        .build();
    if let Some(data) = &entry.icon_data
        && let Ok(texture) = gdk::Texture::from_bytes(&glib::Bytes::from(&data[..]))
    {
        image.set_paintable(Some(&texture));
        image.add_css_class("tray-menu-picture");
        return Some(image.upcast());
    }
    let name = entry.icon_name.as_deref()?;
    let theme = gtk::IconTheme::for_display(&image.display());
    theme.has_icon(name).then(|| {
        image.set_icon_name(Some(name));
        image.upcast()
    })
}

/// An entry that is chosen, as the AppIndicator extension makes it of a
/// `PopupMenuItem`: the ornament that says whether it is on first, kept
/// empty when there is none (`Ornament.NONE`); then its label; then its
/// own icon, at the end.
fn entry_button(entry: &MenuItem) -> gtk::Button {
    let ornament = gtk::Image::builder()
        .css_classes(["popup-menu-ornament"])
        .valign(gtk::Align::Center)
        .build();
    let name = match entry.toggle {
        Toggle::Check(true) => Some("ornament-check-symbolic"),
        Toggle::Radio(true) => Some("ornament-dot-checked-symbolic"),
        Toggle::Check(false) | Toggle::Radio(false) | Toggle::None => None,
    };
    ornament.set_icon_name(name);
    let mut children: Vec<gtk::Widget> = vec![
        ornament.upcast(),
        gtk::Label::builder()
            .label(entry.text())
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .hexpand(true)
            .build()
            .upcast(),
    ];
    children.extend(entry_icon(entry));
    let button = popup_menu::item(&children);
    button.add_css_class("popup-ornamented-menu-item");
    button.set_sensitive(entry.enabled);
    match entry.toggle {
        Toggle::Check(on) | Toggle::Radio(on) => {
            let state = if on {
                gtk::AccessibleTristate::True
            } else {
                gtk::AccessibleTristate::False
            };
            button.update_state(&[gtk::accessible::State::Checked(state)]);
        }
        Toggle::None => {}
    }
    button
}

/// What the menu shows, for following it: its indicator, or the
/// overflow's.
fn subjects(state: &tray::State, keys: &[String]) -> Vec<Option<Item>> {
    keys.iter().map(|key| state.item(key).cloned()).collect()
}

/// Builds the menu `menu` says, under its button, and keeps it up to date
/// for as long as the [`Live`] is kept. `None` if there would be nothing
/// in it.
pub fn build(services: &Rc<Services>, menu: &TrayMenu) -> Option<(Frosted, Live)> {
    let (item, listed) = match &menu.item {
        Some(key) => (Some(key.clone()), vec![key.clone()]),
        None => {
            let placement = super::place(services);
            let keys: Vec<String> = placement
                .overflow
                .iter()
                .map(|(_, item)| item.key.clone())
                .collect();
            (None, keys)
        }
    };
    let first = services.tray.state.with(|state| subjects(state, &listed));
    let empty = match &item {
        Some(_) => !first
            .first()
            .and_then(Option::as_ref)
            .is_some_and(Item::has_menu),
        None => first.iter().all(Option::is_none),
    };
    if empty {
        return None;
    }

    let items = gtk::Box::builder()
        .css_classes(["tray-menu-items"])
        .orientation(gtk::Orientation::Vertical)
        .build();
    let view = Rc::new(View {
        services: Rc::clone(services),
        item: item.clone(),
        listed: listed.clone(),
        items: items.clone(),
        open: RefCell::default(),
        folds: RefCell::default(),
        rows: RefCell::default(),
    });
    if let Some(key) = &item {
        view.send(Command::MenuOpened {
            key: key.clone(),
            id: 0,
        });
    }
    // Filled in by the subscription, which is called at once.
    let subscription = services.tray.state.select(
        {
            let listed = view.listed.clone();
            move |state| subjects(state, &listed)
        },
        {
            let view = Rc::downgrade(&view);
            move |subjects: &Vec<Option<Item>>| {
                let Some(view) = view.upgrade() else {
                    return;
                };
                let gone = match &view.item {
                    Some(_) => !subjects
                        .first()
                        .and_then(Option::as_ref)
                        .is_some_and(Item::has_menu),
                    None => subjects.iter().all(Option::is_none),
                };
                if gone {
                    view.services.menus.update(|menus| menus.close());
                } else {
                    view.rebuild(subjects);
                }
            }
        },
    );

    let limit = MAX_WIDTH - CONTENT_FRAME;
    let clamp = adw::Clamp::builder()
        .unit(adw::LengthUnit::Pt)
        .maximum_size(limit.floor() as i32)
        .tightening_threshold(limit.floor() as i32)
        .child(&items)
        .build();
    let widget = Frosted::new(&["popup-menu-content", "tray-menu", Side::Top.class()]);
    widget.append(&clamp);
    Some((
        widget,
        Live {
            view,
            _subscription: subscription,
        },
    ))
}
