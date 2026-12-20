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
//!
//! A row of the overflow's menu can be dragged: up and down it moves among
//! the others, and up over the bar it shows in the bar where it would go
//! (`panel::tray::preview`), the icon following the pointer. The stage
//! covers the bar, so the whole drag is the stage's.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::tray::{self, Command, Item, MenuItem, Toggle};
use gtk::{gdk, glib};

use super::{Icon, activation_token, point_under};
use crate::menus::TrayMenu;
use crate::panel;
use crate::services::Services;
use crate::style::pixels;
use crate::widgets::boxpointer::Side;
use crate::widgets::frosted::Frosted;
use crate::widgets::popup_menu;
use crate::widgets::set_class;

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

/// A drag of one of the overflow menu's rows.
struct RowDrag {
    /// The indicator's key on the bus.
    key: String,
    /// Where it was pressed, on the menu's box.
    start: (f64, f64),
    started: bool,
    /// Where it goes if let go of now: a place among those of the bar
    /// (`true`) or of the overflow. `None` before the pointer has gone
    /// anywhere.
    to: Option<(bool, usize)>,
    /// What follows the pointer, on the stage.
    ghost: Option<gtk::Box>,
}

/// What a menu shows but for the overflow's icons: those can change several
/// times a second, and rows that are built anew lose the click they are in.
#[derive(Debug, PartialEq)]
enum Shown {
    Own(tray::Menu),
    Overflow(Vec<Row>),
}

#[derive(Debug, PartialEq)]
struct Row {
    key: String,
    name: String,
    activates: bool,
    menu: Option<tray::Menu>,
}

impl Row {
    fn of(item: &Item) -> Self {
        Self {
            key: item.key.clone(),
            name: item.name().to_owned(),
            activates: item.activates,
            menu: item.menu.clone().filter(|menu| !menu.is_empty()),
        }
    }
}

struct View {
    services: Rc<Services>,
    /// The output whose stage shows it.
    output: Option<String>,
    /// The indicator whose menu it is, or `None` for the overflow's.
    item: Option<String>,
    /// What it shows now. Unset, the rows may not be in order.
    shown: RefCell<Option<Shown>>,
    /// The overflow's, by their indicators' keys.
    icons: RefCell<HashMap<String, Icon>>,
    items: gtk::Box,
    /// What is unfolded, from the outermost in: at most one in each
    /// submenu, as in GNOME.
    open: RefCell<Vec<Place>>,
    folds: RefCell<HashMap<Place, Fold>>,
    /// Every entry's row, to give the keyboard back to after a rebuild.
    rows: RefCell<HashMap<Place, gtk::Button>>,
    drag: RefCell<Option<RowDrag>>,
}

/// Keeps a tray menu up to date while it shows. Dropping it stops that,
/// and tells the applications their menus closed.
pub struct Live {
    view: Rc<View>,
    _subscriptions: Vec<Subscription>,
}

impl Drop for Live {
    fn drop(&mut self) {
        let view = &self.view;
        view.clear_drag();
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

    /// Shows what there is to show now, or closes the menu if that is nothing.
    /// Not while a row is dragged, which does this as it ends.
    fn refresh(self: &Rc<Self>) {
        if self.drag.borrow().as_ref().is_some_and(|drag| drag.started) {
            return;
        }
        let now = match &self.item {
            Some(key) => self
                .services
                .tray
                .state
                .with(|state| state.item(key)?.menu.clone())
                .filter(|menu| !menu.is_empty())
                .map(Shown::Own),
            None => {
                let overflow = super::place(&self.services).overflow;
                let mut icons = self.icons.borrow_mut();
                icons.retain(|key, _| overflow.iter().any(|(_, item)| item.key == *key));
                for (_, item) in &overflow {
                    icons
                        .entry(item.key.clone())
                        .or_insert_with(|| {
                            let icon = Icon::new(&["popup-menu-icon", "tray-menu-icon"]);
                            icon.image.set_valign(gtk::Align::Center);
                            icon
                        })
                        .show(item);
                }
                let rows: Vec<Row> = overflow.iter().map(|(_, item)| Row::of(item)).collect();
                (!rows.is_empty()).then_some(Shown::Overflow(rows))
            }
        };
        let Some(now) = now else {
            self.services.menus.update(|menus| menus.close());
            return;
        };
        if self.shown.borrow().as_ref() != Some(&now) {
            self.rebuild(&now);
            self.shown.replace(Some(now));
        }
    }

    /// The indicators the overflow's menu has a row for.
    fn listed(&self) -> Vec<String> {
        match self.shown.borrow().as_ref() {
            Some(Shown::Overflow(rows)) => rows.iter().map(|row| row.key.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// The overflow's row of the indicator under `(x, y)` on the menu's
    /// box.
    fn row_at(&self, (x, y): (f64, f64)) -> Option<String> {
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let rows = self.rows.borrow();
        self.listed().into_iter().find(|key| {
            rows.get(&(key.clone(), 0))
                .and_then(|row| row.compute_bounds(&self.items))
                .is_some_and(|bounds| bounds.contains_point(&point))
        })
    }

    /// The widgets of an indicator's row, the row and what unfolds under
    /// it, in order.
    fn row_widgets(&self, key: &str) -> Vec<gtk::Widget> {
        let place = (key.to_owned(), 0);
        if let Some(fold) = self.folds.borrow().get(&place) {
            return vec![fold.row.clone().upcast(), fold.revealer.clone().upcast()];
        }
        self.rows
            .borrow()
            .get(&place)
            .map(|row| vec![row.clone().upcast()])
            .unwrap_or_default()
    }

    /// The pointer of a drag is at `(x, y)` on the menu's box.
    fn drag_to(self: &Rc<Self>, (x, y): (f64, f64)) {
        let Some(key) = self.drag.borrow().as_ref().map(|drag| drag.key.clone()) else {
            return;
        };
        let Some(item) = self
            .services
            .tray
            .state
            .with(|state| state.item(&key).cloned())
        else {
            return;
        };
        let Some(overlay) = self
            .items
            .ancestor(gtk::Overlay::static_type())
            .and_downcast::<gtk::Overlay>()
        else {
            return;
        };
        let started = self.drag.borrow().as_ref().is_some_and(|drag| drag.started);
        if !started {
            // Nothing is unfolded while rows move.
            self.fold_from(0, false);
            for widget in self.row_widgets(&key) {
                widget.add_css_class("tray-dragging");
            }
            let icon = Icon::new(&["system-status-icon"]);
            icon.show(&item);
            let ghost = gtk::Box::builder()
                .css_classes(["tray-drag-ghost"])
                .halign(gtk::Align::Start)
                .valign(gtk::Align::Start)
                .can_target(false)
                .build();
            ghost.append(&icon.image);
            overlay.add_overlay(&ghost);
            if let Some(drag) = self.drag.borrow_mut().as_mut() {
                drag.started = true;
                drag.ghost = Some(ghost);
            }
        }

        // On the stage, which is the output from its corner.
        let (px, py) = self
            .items
            .compute_point(&overlay, &gtk::graphene::Point::new(x as f32, y as f32))
            .map_or((x, y), |point| (f64::from(point.x()), f64::from(point.y())));
        if let Some(ghost) = self
            .drag
            .borrow()
            .as_ref()
            .and_then(|drag| drag.ghost.clone())
        {
            // Its size, without the margins that place it, which a
            // measure counts in.
            let (_, width, _, _) = ghost.measure(gtk::Orientation::Horizontal, -1);
            let width = width - ghost.margin_start() - ghost.margin_end();
            let (_, height, _, _) = ghost.measure(gtk::Orientation::Vertical, -1);
            let height = height - ghost.margin_top() - ghost.margin_bottom();
            let rtl = overlay.direction() == gtk::TextDirection::Rtl;
            let left = (px - f64::from(width) / 2.0).round() as i32;
            ghost.set_margin_start(if rtl {
                overlay.width() - left - width
            } else {
                left
            });
            ghost.set_margin_top((py - f64::from(height) / 2.0).round() as i32);
        }

        let output = self.output.as_deref();
        let to = if py < panel::tray::bar_bottom(output) {
            // Over the bar: where in it, or the head of the overflow over
            // "⋯".
            let place = panel::tray::place_at(output, px);
            panel::tray::preview(output, place.map(|place| (&item, place)));
            match place {
                Some(place) => (true, place),
                None => (false, 0),
            }
        } else {
            panel::tray::preview(output, None);
            // Among the overflow's other rows: below each whose middle it
            // is past.
            let listed = self.listed();
            let others: Vec<&String> = listed.iter().filter(|other| **other != key).collect();
            let middle = |other: &str| {
                self.rows
                    .borrow()
                    .get(&(other.to_owned(), 0))
                    .and_then(|row| row.compute_bounds(&self.items))
                    .map(|bounds| f64::from(bounds.y() + bounds.height() / 2.0))
            };
            let place = others
                .iter()
                .filter(|other| middle(other).is_some_and(|middle| y > middle))
                .count();
            // The row moves there as the pointer goes.
            let mut after = place
                .checked_sub(1)
                .and_then(|before| others.get(before))
                .and_then(|before| self.row_widgets(before).last().cloned());
            for widget in self.row_widgets(&key) {
                self.items.reorder_child_after(&widget, after.as_ref());
                after = Some(widget);
            }
            (false, place)
        };
        if let Some(drag) = self.drag.borrow_mut().as_mut() {
            drag.to = Some(to);
        }
    }

    /// Takes away what a drag shows, on the stage and in the bar, and
    /// returns the drag.
    fn clear_drag(&self) -> Option<RowDrag> {
        let drag = self.drag.take()?;
        if let Some(ghost) = &drag.ghost
            && let Some(overlay) = ghost.parent().and_downcast::<gtk::Overlay>()
        {
            overlay.remove_overlay(ghost);
        }
        if drag.started {
            panel::tray::preview(self.output.as_deref(), None);
        }
        for widget in self.row_widgets(&drag.key) {
            widget.remove_css_class("tray-dragging");
        }
        Some(drag)
    }

    /// The drag is over: let go of (`drop`) or given up.
    fn end_drag(self: &Rc<Self>, drop: bool) {
        let Some(drag) = self.clear_drag() else {
            return;
        };
        if !drag.started {
            return;
        }
        if drop && let Some((to_bar, place)) = drag.to {
            let id = super::place(&self.services)
                .overflow
                .into_iter()
                .find(|(_, item)| item.key == drag.key)
                .map(|(id, _)| id);
            if let Some(id) = id {
                panel::tray::move_to(&self.services, &id, to_bar, place);
            }
        }
        // The rows were moved about: shown again as they are now.
        self.shown.take();
        self.refresh();
    }

    /// Fills the menu in again, keeping what was unfolded and the entry the
    /// keyboard was on.
    fn rebuild(self: &Rc<Self>, shown: &Shown) {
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

        match shown {
            Shown::Own(menu) => {
                let key = self.item.as_deref().unwrap_or_default();
                self.fill(&self.items, key, &menu.items, 0);
            }
            Shown::Overflow(rows) => {
                for row in rows {
                    self.overflow_row(row);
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
                // `PopupSubMenuMenuItem`, which inherits the ornament at
                // the start of every item, and which the extension sets
                // as it sets any entry's: so its label lines up with
                // theirs. It has no icon.
                let lead = ornament(entry.toggle).upcast();
                let fold = self.fold_row(&place, depth, Some(lead), &entry.text(), container);
                fold.row.add_css_class("popup-ornamented-menu-item");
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
    fn overflow_row(self: &Rc<Self>, row: &Row) {
        let Some(icon) = self
            .icons
            .borrow()
            .get(&row.key)
            .map(|icon| icon.image.clone())
        else {
            return;
        };
        // Still in the row that this one takes the place of.
        if let Some(old) = icon.parent().and_downcast::<gtk::Box>() {
            old.remove(&icon);
        }
        let place = (row.key.clone(), 0);
        if let Some(menu) = &row.menu {
            let fold = self.fold_row(&place, 0, Some(icon.upcast()), &row.name, &self.items);
            self.fill(&fold.content, &row.key, &menu.items, 1);
            self.folds.borrow_mut().insert(place, fold);
            return;
        }
        let label = gtk::Label::builder()
            .label(&row.name)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .xalign(0.0)
            .hexpand(true)
            .build();
        let button = popup_menu::item(&[icon.upcast(), label.upcast()]);
        button.set_sensitive(row.activates);
        button.connect_clicked({
            let (view, key) = (Rc::downgrade(self), row.key.clone());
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

    /// A submenu's row in `container`, with `lead` before its label (an
    /// entry's ornament, or an indicator's icon in the overflow), and
    /// under it the box its entries go in, folded.
    fn fold_row(
        self: &Rc<Self>,
        place: &Place,
        depth: usize,
        lead: Option<gtk::Widget>,
        label: &str,
        container: &gtk::Box,
    ) -> Fold {
        let mut children: Vec<gtk::Widget> = lead.into_iter().collect();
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
    set_class(&fold.row, "open", unfolded);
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
    let mut children: Vec<gtk::Widget> = vec![
        ornament(entry.toggle).upcast(),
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

/// The extension's `_updateOrnament`: a check mark or a dot where the
/// entry is on, else the room for one, empty (`Ornament.NONE`).
fn ornament(toggle: Toggle) -> gtk::Image {
    let name = match toggle {
        Toggle::Check(true) => Some("ornament-check-symbolic"),
        Toggle::Radio(true) => Some("ornament-dot-checked-symbolic"),
        Toggle::Check(false) | Toggle::Radio(false) | Toggle::None => None,
    };
    let image = gtk::Image::builder()
        .css_classes(["popup-menu-ornament"])
        .valign(gtk::Align::Center)
        .build();
    image.set_icon_name(name);
    image
}

/// Builds the menu `menu` says, under its button on `output`, and keeps
/// it up to date for as long as the [`Live`] is kept. `None` if there
/// would be nothing in it.
pub fn build(
    services: &Rc<Services>,
    menu: &TrayMenu,
    output: Option<&str>,
) -> Option<(Frosted, Live)> {
    let items = gtk::Box::builder()
        .css_classes(["tray-menu-items"])
        .orientation(gtk::Orientation::Vertical)
        .build();
    let view = Rc::new(View {
        services: Rc::clone(services),
        output: output.map(str::to_owned),
        item: menu.item.clone(),
        shown: RefCell::default(),
        icons: RefCell::default(),
        items: items.clone(),
        open: RefCell::default(),
        folds: RefCell::default(),
        rows: RefCell::default(),
        drag: RefCell::default(),
    });
    view.refresh();
    if view.shown.borrow().is_none() {
        return None;
    }
    if let Some(key) = &menu.item {
        view.send(Command::MenuOpened {
            key: key.clone(),
            id: 0,
        });
    }
    let refresh = {
        let view = Rc::downgrade(&view);
        move || {
            if let Some(view) = view.upgrade() {
                view.refresh();
            }
        }
    };
    let refresh = Rc::new(refresh);
    let mut subscriptions = vec![services.tray.state.subscribe({
        let refresh = Rc::clone(&refresh);
        move |_| refresh()
    })];
    // The overflow's indicators change as they are dragged about.
    if menu.item.is_none() {
        subscriptions.push(services.tray_arrangement.subscribe({
            let refresh = Rc::clone(&refresh);
            move |_| refresh()
        }));
        items.add_controller(row_drag(&view));
    }

    let limit = MAX_WIDTH - CONTENT_FRAME;
    let clamp = adw::Clamp::builder()
        .unit(adw::LengthUnit::Pt)
        .maximum_size(limit.floor() as i32)
        .tightening_threshold(limit.floor() as i32)
        .child(&items)
        .build();
    let widget = Frosted::new(
        &["popup-menu-content", "tray-menu", Side::Top.class()],
        pixels("popup-menu-radius"),
    );
    widget.append(&clamp);
    Some((
        widget,
        Live {
            view,
            _subscriptions: subscriptions,
        },
    ))
}

/// dnd.js: a press on one of the overflow's rows becomes a drag once the
/// pointer has gone further than the drag threshold, and is then no
/// longer a click.
fn row_drag(view: &Rc<View>) -> gtk::GestureDrag {
    let gesture = gtk::GestureDrag::builder()
        .button(gdk::BUTTON_PRIMARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    gesture.connect_drag_begin({
        let view = Rc::downgrade(view);
        move |gesture, x, y| {
            let key = view.upgrade().and_then(|view| {
                let key = view.row_at((x, y))?;
                view.drag.replace(Some(RowDrag {
                    key: key.clone(),
                    start: (x, y),
                    started: false,
                    to: None,
                    ghost: None,
                }));
                Some(key)
            });
            if key.is_none() {
                gesture.set_state(gtk::EventSequenceState::Denied);
            }
        }
    });
    gesture.connect_drag_update({
        let view = Rc::downgrade(view);
        move |gesture, dx, dy| {
            let Some(view) = view.upgrade() else {
                return;
            };
            let Some((start, started)) = view
                .drag
                .borrow()
                .as_ref()
                .map(|drag| (drag.start, drag.started))
            else {
                return;
            };
            if !started {
                let threshold = gtk::Settings::default()
                    .map_or(8, |settings| settings.gtk_dnd_drag_threshold());
                if dx.abs() <= f64::from(threshold) && dy.abs() <= f64::from(threshold) {
                    return;
                }
                // The row's own click is over.
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
            view.drag_to((start.0 + dx, start.1 + dy));
        }
    });
    gesture.connect_drag_end({
        let view = Rc::downgrade(view);
        move |_, _, _| {
            if let Some(view) = view.upgrade() {
                view.end_drag(true);
            }
        }
    });
    gesture.connect_cancel({
        let view = Rc::downgrade(view);
        move |_, _| {
            if let Some(view) = view.upgrade() {
                view.end_drag(false);
            }
        }
    });
    gesture
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_not_built_anew_for_another_icon() {
        let entries = |label: &str| tray::Menu {
            items: vec![MenuItem {
                label: label.to_owned(),
                ..MenuItem::default()
            }],
        };
        let item = |icon: &str, label: &str| Item {
            id: "sync".to_owned(),
            icon: tray::Icon {
                name: Some(icon.to_owned()),
                ..tray::Icon::default()
            },
            menu: Some(entries(label)),
            ..Item::default()
        };
        let row = Row::of(&item("syncing-1", "Pause"));
        assert_eq!(row, Row::of(&item("syncing-2", "Pause")));
        assert_ne!(row, Row::of(&item("syncing-1", "Resume")));
    }
}
