// SPDX-License-Identifier: GPL-3.0-or-later

//! The applications' indicators in the bar: as many as `[tray] max_icons`
//! says, left of the system status button, and a "⋯" button whose menu
//! has the others. Port of `IndicatorStatusIcon` in GNOME's AppIndicator
//! extension, in compact mode, its default.
//!
//! ```text
//! box.tray-box
//!   button.panel-button.tray-button       one indicator
//!     box
//!       image.system-status-icon            its icon
//!       label.tray-label                    its text, where it has one
//!   button.panel-button.tray-overflow     "⋯"
//! ```
//!
//! A click activates an indicator (it shows its application's window,
//! say), or opens its menu where it is only a menu or cannot be
//! activated; a secondary click opens its menu; a middle click is its
//! secondary activation; the wheel scrolls it. While the pointer rests on
//! one, what it says about itself shows under the bar.
//!
//! An indicator dragged along the bar moves among the others as the
//! pointer goes, and one let go of on "⋯" goes to the head of the
//! overflow; the "⋯" shows for as long as the drag lasts. One dragged out
//! of the overflow's menu shows in the bar where it would go
//! ([`preview`]). Where each goes is kept in the state file.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::notifications::markup;
use gniri_services::tray::{Command, Item};
use gtk::{gdk, glib};

use super::{button, set_checked};
use crate::menus::{Menu, TrayMenu};
use crate::services::Services;
use crate::surfaces::tooltip::Tooltip;
use crate::tray::{self, activation_token, point_under, show_icon};
use crate::widgets::boxpointer::Rect;

/// dash.js `DASH_ITEM_HOVER_TIMEOUT`: how long the pointer rests on an
/// indicator before what it says shows, and how long after leaving one the
/// next one's shows at once.
const HOVER_TIMEOUT: Duration = Duration::from_millis(300);
/// How long an indicator that turned out not to be activated after all
/// may take to say so, for its menu to open instead.
const ACTIVATION_ANSWER: Duration = Duration::from_secs(3);

thread_local! {
    /// Each bar's indicators, by the bar's output, for `gniri msg debug
    /// open-tray-menu`.
    static BARS: RefCell<HashMap<Option<String>, Weak<Inner>>> = RefCell::default();
}

/// Opens the menu of the indicator `item` (its key, or the id it is
/// arranged by) in the bar on `output`, or the overflow's menu.
pub fn open_menu(output: Option<&str>, item: Option<&str>) -> Result<(), String> {
    let inner = bar(output).ok_or("there is no bar on that output")?;
    let open = |key: Option<String>, widget: &gtk::Button| {
        let showing = inner
            .services
            .menus
            .with(|menus| menus.tray().is_some_and(|menu| menu.item == key));
        if !showing {
            inner.toggle_menu(key, widget);
        }
    };
    let Some(item) = item else {
        if !inner.overflow.is_visible() {
            return Err("nothing is in the overflow".to_owned());
        }
        open(None, &inner.overflow);
        return Ok(());
    };
    let indicators = inner.indicators.borrow();
    let indicator = indicators
        .iter()
        .find(|indicator| indicator.key == item || indicator.button.widget_name() == item)
        .ok_or("no indicator in the bar is called that")?;
    let has_menu = inner
        .item(&indicator.key)
        .is_some_and(|item| item.has_menu());
    if !has_menu {
        return Err("that indicator has no menu".to_owned());
    }
    open(Some(indicator.key.clone()), &indicator.button);
    Ok(())
}

/// The bar on `output`, while there is one.
fn bar(output: Option<&str>) -> Option<Rc<Inner>> {
    BARS.with(|bars| {
        bars.borrow()
            .get(&output.map(str::to_owned))
            .and_then(Weak::upgrade)
    })
}

/// Where an indicator dragged to `x`, on the output, would go among those
/// of the bar on `output`: its place among them. Over "⋯" (or past it)
/// that is `None`, the overflow. With no bar there, the first place.
pub fn place_at(output: Option<&str>, x: f64) -> Option<usize> {
    let Some(inner) = bar(output) else {
        return Some(0);
    };
    inner.place_at(x, None)
}

/// Shows in the bar on `output` where `key`'s indicator, dragged out of
/// the overflow's menu, would go: a stand-in at `place`, with the
/// indicator a full bar would give up hidden. `None` shows the bar as it
/// is.
pub fn preview(output: Option<&str>, shown: Option<(&Item, usize)>) {
    if let Some(inner) = bar(output) {
        inner.preview(shown);
    }
}

/// How tall the bar on `output` is: a drag above that is over it.
pub fn bar_bottom(output: Option<&str>) -> f64 {
    bar(output)
        .and_then(|inner| {
            let native = inner.row.native()?;
            let bounds = inner.row.compute_bounds(&native)?;
            Some(f64::from(bounds.y() + bounds.height()))
        })
        .unwrap_or(0.0)
}

/// Writes down that the indicator arranged as `id` was let go of at
/// `place` among those of the bar (`to_bar`) or of the overflow.
pub fn move_to(services: &Services, id: &str, to_bar: bool, place: usize) {
    let placed = tray::place(services).ids();
    let room = tray::room(services);
    let moved = services
        .tray_arrangement
        .with(|arrangement| arrangement.moved(&placed, id, to_bar, place, room));
    services
        .tray_arrangement
        .update(|arrangement| *arrangement = moved);
}

/// A drag of one of the bar's own indicators.
struct Drag {
    /// Its key on the bus.
    key: String,
    /// Where it was pressed, on the row.
    start: (f64, f64),
    /// Whether the pointer has gone far enough for it to be a drag.
    started: bool,
    /// Where it goes if let go of now: a place among the bar's others, or
    /// the overflow.
    to: Option<usize>,
}

/// One indicator's button.
struct Indicator {
    key: String,
    button: gtk::Button,
    image: gtk::Image,
    label: gtk::Label,
    /// What it was last shown as, its menu aside.
    shown: RefCell<Option<Item>>,
}

struct Inner {
    services: Rc<Services>,
    output: Option<String>,
    row: gtk::Box,
    indicators: RefCell<Vec<Indicator>>,
    overflow: gtk::Button,
    tooltip: RefCell<Option<Rc<Tooltip>>>,
    /// The indicator the pointer is on, once what it says shows.
    labelled: RefCell<Option<String>>,
    /// Runs out when what the indicator under the pointer says is to show.
    label_timer: RefCell<Option<glib::SourceId>>,
    /// A label showed a moment ago: the next shows without waiting.
    label_showing: Cell<bool>,
    label_generation: Cell<u64>,
    /// An indicator that was asked to activate, and when: if it says it
    /// cannot be, its menu opens instead.
    activating: RefCell<Option<(String, Instant)>>,
    /// The indicator being dragged, from the press on.
    drag: RefCell<Option<Drag>>,
    /// What stands in for an indicator dragged out of the overflow's menu,
    /// while it is over the bar.
    stand_in: RefCell<Option<gtk::Button>>,
}

impl Inner {
    fn item(&self, key: &str) -> Option<Item> {
        self.services
            .tray
            .state
            .with(|state| state.item(key).cloned())
    }

    /// The button on the panel's surface, which starts at the output's
    /// corner, as the stage takes it.
    fn source(widget: &impl IsA<gtk::Widget>) -> Option<Rect> {
        let widget = widget.as_ref();
        let native = widget.native()?;
        let bounds = widget.compute_bounds(&native)?;
        let (x, y) = (bounds.x().floor(), bounds.y().floor());
        Some(Rect {
            x: x as i32,
            y: y as i32,
            width: (bounds.x() + bounds.width() - x).ceil() as i32,
            height: (bounds.y() + bounds.height() - y).ceil() as i32,
        })
    }

    /// Opens the menu of the indicator `key` (or the overflow's) under
    /// `widget`, or closes it if it is the one showing.
    fn toggle_menu(&self, key: Option<String>, widget: &impl IsA<gtk::Widget>) {
        let Some(source) = Self::source(widget) else {
            return;
        };
        let menu = TrayMenu { item: key, source };
        let output = self.output.clone();
        self.services
            .menus
            .update(|menus| menus.toggle_tray(menu, output.as_deref()));
    }

    fn close_menus(&self) {
        if self.services.menus.with(|menus| menus.open.is_some()) {
            self.services.menus.update(|menus| menus.close());
        }
    }

    /// A primary click (`IndicatorStatusIcon.vfunc_button_press_event`,
    /// with the single click activating).
    fn primary(&self, key: &str, button: &gtk::Button) {
        let Some(item) = self.item(key) else {
            return;
        };
        if item.click_opens_menu() {
            self.toggle_menu(Some(key.to_owned()), button);
            return;
        }
        self.close_menus();
        if item.activates {
            self.activating
                .replace(Some((key.to_owned(), Instant::now())));
            self.services.tray.send(Command::Activate {
                key: key.to_owned(),
                at: point_under(button),
                token: activation_token(),
            });
        }
    }

    /// A secondary click opens the menu; an item without one may show a
    /// menu of its own.
    fn secondary(&self, key: &str, button: &gtk::Button) {
        let Some(item) = self.item(key) else {
            return;
        };
        if item.has_menu() {
            self.toggle_menu(Some(key.to_owned()), button);
        } else if item.context_menu {
            self.close_menus();
            self.services.tray.send(Command::ContextMenu {
                key: key.to_owned(),
                at: point_under(button),
            });
        }
    }

    fn middle(&self, key: &str, button: &gtk::Button) {
        self.close_menus();
        self.services.tray.send(Command::SecondaryActivate {
            key: key.to_owned(),
            at: point_under(button),
            token: activation_token(),
        });
    }

    /// The tooltip surface of this bar's output, made when first needed.
    fn tooltip(&self) -> Option<Rc<Tooltip>> {
        if let Some(tooltip) = self.tooltip.borrow().as_ref() {
            return Some(Rc::clone(tooltip));
        }
        let window = self.row.root()?.downcast::<gtk::ApplicationWindow>().ok()?;
        let app = window.application()?.downcast::<adw::Application>().ok()?;
        let surface = window.surface()?;
        let monitor = surface.display().monitor_at_surface(&surface)?;
        let tooltip = Tooltip::new(&app, &monitor);
        self.tooltip.replace(Some(Rc::clone(&tooltip)));
        Some(tooltip)
    }

    /// What an indicator says about itself, as markup: its tooltip, else
    /// its name.
    fn tooltip_markup(item: &Item) -> String {
        match item.tooltip.as_ref().filter(|tooltip| !tooltip.is_empty()) {
            Some(tooltip) => {
                let title = markup::fix(tooltip.title.trim(), false);
                // A little HTML is allowed in its text; a line break is
                // one more line.
                let text = tooltip
                    .text
                    .replace("<br>", "\n")
                    .replace("<br/>", "\n")
                    .replace("<br />", "\n");
                let text = markup::fix(text.trim(), true);
                match (title.is_empty(), text.is_empty()) {
                    (false, false) => format!("<b>{title}</b>\n{text}"),
                    (false, true) => title,
                    _ => text,
                }
            }
            None => markup::escape(item.name()),
        }
    }

    fn show_label(&self, key: &str) {
        let Some(item) = self.item(key) else {
            return;
        };
        let button = self
            .indicators
            .borrow()
            .iter()
            .find(|indicator| indicator.key == key)
            .map(|indicator| indicator.button.clone());
        let (Some(button), Some(tooltip)) = (button, self.tooltip()) else {
            return;
        };
        let Some(source) = Self::source(&button) else {
            return;
        };
        self.label_generation.set(self.label_generation.get() + 1);
        self.label_showing.set(true);
        self.labelled.replace(Some(key.to_owned()));
        tooltip.show(
            &Self::tooltip_markup(&item),
            source.x + source.width / 2,
            source.y + source.height,
        );
    }

    fn hide_label(self: &Rc<Self>) {
        if let Some(timer) = self.label_timer.take() {
            timer.remove();
        }
        if self.labelled.take().is_none() {
            return;
        }
        let generation = self.label_generation.get() + 1;
        self.label_generation.set(generation);
        if let Some(tooltip) = self.tooltip.borrow().as_ref() {
            tooltip.hide();
        }
        let inner = Rc::downgrade(self);
        glib::timeout_add_local_once(HOVER_TIMEOUT, move || {
            if let Some(inner) = inner.upgrade()
                && inner.label_generation.get() == generation
            {
                inner.label_showing.set(false);
            }
        });
    }

    /// Shows what the indicator says after the pointer has rested on it,
    /// or at once if another's showed a moment ago (`Dash._onHover`).
    fn hovered(self: &Rc<Self>, key: &str) {
        if let Some(timer) = self.label_timer.take() {
            timer.remove();
        }
        // Not over its own menu.
        let menu_open = self.services.menus.with(|menus| {
            menus
                .tray()
                .is_some_and(|menu| menu.item.as_deref() == Some(key))
        });
        if menu_open {
            return;
        }
        if self.label_showing.get() {
            self.show_label(key);
            return;
        }
        let inner = Rc::downgrade(self);
        let key = key.to_owned();
        let timer = glib::timeout_add_local_once(HOVER_TIMEOUT, move || {
            if let Some(inner) = inner.upgrade() {
                inner.label_timer.take();
                inner.show_label(&key);
            }
        });
        self.label_timer.replace(Some(timer));
    }

    fn indicator(self: &Rc<Self>, key: &str) -> Indicator {
        let image = gtk::Image::builder()
            .css_classes(["system-status-icon"])
            .build();
        let label = gtk::Label::builder()
            .css_classes(["tray-label"])
            .visible(false)
            .build();
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        content.append(&image);
        content.append(&label);
        let button = button(&content);
        button.add_css_class("tray-button");

        button.connect_clicked({
            let (inner, key) = (Rc::downgrade(self), key.to_owned());
            move |button| {
                if let Some(inner) = inner.upgrade() {
                    inner.hide_label();
                    inner.primary(&key, button);
                }
            }
        });
        // The other buttons, which the button's own click leaves alone.
        let click = gtk::GestureClick::builder().button(0).build();
        click.connect_released({
            let (inner, key, widget) = (Rc::downgrade(self), key.to_owned(), button.clone());
            move |gesture, _, _, _| {
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                match gesture.current_button() {
                    gdk::BUTTON_SECONDARY => {
                        inner.hide_label();
                        inner.secondary(&key, &widget);
                    }
                    gdk::BUTTON_MIDDLE => {
                        inner.hide_label();
                        inner.middle(&key, &widget);
                    }
                    _ => {}
                }
            }
        });
        button.add_controller(click);

        // The wheel, a step at a time however finely it turns.
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        let turned = Rc::new(Cell::new((0.0_f64, 0.0_f64)));
        scroll.connect_scroll({
            let (inner, key) = (Rc::downgrade(self), key.to_owned());
            move |_, dx, dy| {
                let Some(inner) = inner.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                let (x, y) = turned.get();
                let (x, y) = (x + dx, y + dy);
                let (steps_x, steps_y) = (x.trunc(), y.trunc());
                turned.set((x - steps_x, y - steps_y));
                for (steps, horizontal) in [(steps_x, true), (steps_y, false)] {
                    if steps != 0.0 {
                        inner.services.tray.send(Command::Scroll {
                            key: key.clone(),
                            delta: steps as i32,
                            horizontal,
                        });
                    }
                }
                glib::Propagation::Stop
            }
        });
        button.add_controller(scroll);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter({
            let (inner, key) = (Rc::downgrade(self), key.to_owned());
            move |_, _, _| {
                if let Some(inner) = inner.upgrade() {
                    inner.hovered(&key);
                }
            }
        });
        motion.connect_leave({
            let inner = Rc::downgrade(self);
            move |_| {
                if let Some(inner) = inner.upgrade() {
                    inner.hide_label();
                }
            }
        });
        button.add_controller(motion);

        Indicator {
            key: key.to_owned(),
            button,
            image,
            label,
            shown: RefCell::new(None),
        }
    }

    /// The indicator whose button has `(x, y)` on the row.
    fn indicator_at(&self, (x, y): (f64, f64)) -> Option<String> {
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        self.indicators
            .borrow()
            .iter()
            .find(|indicator| {
                indicator
                    .button
                    .compute_bounds(&self.row)
                    .is_some_and(|bounds| bounds.contains_point(&point))
            })
            .map(|indicator| indicator.key.clone())
    }

    /// Where something dragged to `x`, on the output, would go: its place
    /// among the bar's indicators but `except`, or `None` over "⋯" and
    /// past it. Each indicator whose middle it is past counts, so that
    /// the place under the pointer is the one the dragged thing takes.
    /// Over the stand-in of something dragged out of the overflow's menu
    /// it is where that is: the bar is laid out from its end, and making
    /// room moves the indicators before the stand-in, so the place would
    /// otherwise swing between two.
    fn place_at(&self, x: f64, except: Option<&str>) -> Option<usize> {
        let native = self.row.native()?;
        if let Some(stand_in) = self.stand_in.borrow().as_ref()
            && stand_in.parent().is_some()
            && let Some(bounds) = stand_in.compute_bounds(&native)
            && x >= f64::from(bounds.x())
            && x < f64::from(bounds.x() + bounds.width())
        {
            let mut place = 0;
            let mut child = self.row.first_child();
            while let Some(current) = child {
                if current == *stand_in.upcast_ref::<gtk::Widget>() {
                    return Some(place);
                }
                if current.is_visible() && current != *self.overflow.upcast_ref::<gtk::Widget>() {
                    place += 1;
                }
                child = current.next_sibling();
            }
        }
        let middle = |widget: &gtk::Widget| {
            widget
                .compute_bounds(&native)
                .map(|bounds| f64::from(bounds.x() + bounds.width() / 2.0))
        };
        let rtl = self.row.direction() == gtk::TextDirection::Rtl;
        let past = |middle: f64| if rtl { x < middle } else { x > middle };
        if self.overflow.is_visible()
            && let Some(bounds) = self.overflow.compute_bounds(&native)
        {
            let start = f64::from(if rtl {
                bounds.x() + bounds.width()
            } else {
                bounds.x()
            });
            if past(start) {
                return None;
            }
        }
        Some(
            self.indicators
                .borrow()
                .iter()
                .filter(|indicator| Some(indicator.key.as_str()) != except)
                .filter(|indicator| indicator.button.is_visible())
                .filter_map(|indicator| middle(indicator.button.upcast_ref()))
                .filter(|middle| past(*middle))
                .count(),
        )
    }

    /// Takes the press at `at` on the row as the start of a drag, if it is
    /// on an indicator.
    fn press(&self, at: (f64, f64)) -> bool {
        let Some(key) = self.indicator_at(at) else {
            return false;
        };
        self.drag.replace(Some(Drag {
            key,
            start: at,
            started: false,
            to: None,
        }));
        true
    }

    /// The pointer of a drag is at `(x, y)` on the row: the dragged
    /// indicator moves to where it would go, or "⋯" shows it would take
    /// it.
    fn drag_to(self: &Rc<Self>, (x, y): (f64, f64)) {
        let (key, start) = match self.drag.borrow().as_ref() {
            Some(drag) => (drag.key.clone(), drag.started),
            None => return,
        };
        if !start {
            self.hide_label();
            self.close_menus();
            // "⋯" takes it even when nothing else is in the overflow.
            self.overflow.set_visible(true);
            self.row.set_visible(true);
        }
        let Some(native) = self.row.native() else {
            return;
        };
        let x = self
            .row
            .compute_point(&native, &gtk::graphene::Point::new(x as f32, y as f32))
            .map_or(x, |point| f64::from(point.x()));
        let to = self.place_at(x, Some(&key));
        let indicators = self.indicators.borrow();
        if let Some(dragged) = indicators.iter().find(|indicator| indicator.key == key) {
            dragged.button.add_css_class("tray-dragging");
            if let Some(place) = to {
                let others: Vec<&Indicator> = indicators
                    .iter()
                    .filter(|indicator| indicator.key != key)
                    .collect();
                let after = place
                    .checked_sub(1)
                    .and_then(|before| others.get(before))
                    .map(|indicator| indicator.button.clone().upcast::<gtk::Widget>());
                self.row
                    .reorder_child_after(&dragged.button, after.as_ref());
            }
        }
        if to.is_none() {
            self.overflow.add_css_class("tray-drop-target");
        } else {
            self.overflow.remove_css_class("tray-drop-target");
        }
        if let Some(drag) = self.drag.borrow_mut().as_mut() {
            drag.started = true;
            drag.to = to;
        }
    }

    /// The drag is over: let go of (`drop`) or given up. The bar shows
    /// the arrangement as it is then.
    fn end_drag(self: &Rc<Self>, drop: bool) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        self.overflow.remove_css_class("tray-drop-target");
        for indicator in self.indicators.borrow().iter() {
            indicator.button.remove_css_class("tray-dragging");
        }
        if drag.started && drop {
            let id = self
                .indicators
                .borrow()
                .iter()
                .find(|indicator| indicator.key == drag.key)
                .map(|indicator| indicator.button.widget_name().to_string());
            if let Some(id) = id {
                move_to(&self.services, &id, drag.to.is_some(), drag.to.unwrap_or(0));
            }
        }
        // What the drag moved goes back to where the arrangement says,
        // which may be where it was let go of.
        self.update();
    }

    /// Shows where an indicator dragged out of the overflow's menu would
    /// go, or the bar as it is (`None`).
    fn preview(self: &Rc<Self>, shown: Option<(&Item, usize)>) {
        let Some((item, place)) = shown else {
            if let Some(stand_in) = self.stand_in.take() {
                self.row.remove(&stand_in);
            }
            for indicator in self.indicators.borrow().iter() {
                indicator.button.set_visible(true);
            }
            return;
        };
        let stand_in = self
            .stand_in
            .borrow_mut()
            .get_or_insert_with(|| {
                let image = gtk::Image::builder()
                    .css_classes(["system-status-icon"])
                    .build();
                let stand_in = button(&image);
                stand_in.add_css_class("tray-button");
                stand_in.add_css_class("tray-dragging");
                stand_in.set_can_target(false);
                stand_in
            })
            .clone();
        if let Some(image) = stand_in.child().and_downcast::<gtk::Image>() {
            if show_icon(&image, item) {
                image.add_css_class("symbolic");
            } else {
                image.remove_css_class("symbolic");
            }
        }
        // A full bar gives up its last indicator to make room.
        let room = tray::room(&self.services);
        let indicators = self.indicators.borrow();
        if room == 0 {
            if stand_in.parent().is_some() {
                self.row.remove(&stand_in);
            }
            return;
        }
        let full = indicators.len() >= room;
        for (index, indicator) in indicators.iter().enumerate() {
            indicator
                .button
                .set_visible(!(full && index + 1 == indicators.len()));
        }
        let after = place
            .checked_sub(1)
            .and_then(|before| indicators.get(before))
            .map(|indicator| indicator.button.clone().upcast::<gtk::Widget>());
        if stand_in.parent().is_none() {
            self.row.insert_child_after(&stand_in, after.as_ref());
        } else {
            self.row.reorder_child_after(&stand_in, after.as_ref());
        }
    }

    /// Puts the indicators where they go now.
    fn update(self: &Rc<Self>) {
        // Not under a drag of the bar's own: it puts them right as it ends.
        if self.drag.borrow().as_ref().is_some_and(|drag| drag.started) {
            return;
        }
        let placement = tray::place(&self.services);
        let mut old = self.indicators.take();
        let mut new = Vec::new();
        for (id, item) in placement.bar {
            let indicator = match old.iter().position(|indicator| indicator.key == item.key) {
                Some(index) => old.remove(index),
                None => self.indicator(&item.key),
            };
            // Its application, by which the dump tells it apart.
            indicator.button.set_widget_name(&id);
            show(&indicator, &item);
            new.push(indicator);
        }
        for gone in old {
            if self.labelled.borrow().as_deref() == Some(gone.key.as_str()) {
                self.hide_label();
            }
            self.row.remove(&gone.button);
        }
        // In order, the overflow's button last.
        let mut previous: Option<gtk::Widget> = None;
        for indicator in &new {
            if indicator.button.parent().is_none() {
                self.row
                    .insert_child_after(&indicator.button, previous.as_ref());
            } else {
                self.row
                    .reorder_child_after(&indicator.button, previous.as_ref());
            }
            previous = Some(indicator.button.clone().upcast());
        }
        self.row
            .reorder_child_after(&self.overflow, previous.as_ref());
        self.overflow.set_visible(!placement.overflow.is_empty());
        self.indicators.replace(new);
        self.row
            .set_visible(self.overflow.is_visible() || !self.indicators.borrow().is_empty());
        self.show_menu_state();
    }

    /// Shows the indicator whose menu is open as pressed.
    fn show_menu_state(&self) {
        let open = self.services.menus.with(|menus| {
            menus
                .open
                .as_ref()
                .filter(|open| open.menu == Menu::Tray && open.output == self.output)
                .and_then(|open| open.tray.as_ref())
                .map(|menu| menu.item.clone())
        });
        for indicator in self.indicators.borrow().iter() {
            set_checked(
                &indicator.button,
                open.as_ref() == Some(&Some(indicator.key.clone())),
            );
        }
        set_checked(&self.overflow, open == Some(None));
    }
}

/// Shows `item` in its button, where something about it changed.
fn show(indicator: &Indicator, item: &Item) {
    let mut bare = item.clone();
    bare.menu = None;
    if indicator.shown.borrow().as_ref() == Some(&bare) {
        return;
    }
    if show_icon(&indicator.image, item) {
        indicator.image.add_css_class("symbolic");
    } else {
        indicator.image.remove_css_class("symbolic");
    }
    match item.label.as_deref() {
        Some(text) => {
            indicator.label.set_label(text);
            indicator.label.set_visible(true);
        }
        None => indicator.label.set_visible(false),
    }
    indicator
        .button
        .update_property(&[gtk::accessible::Property::Label(item.name())]);
    indicator.shown.replace(Some(bare));
}

pub fn build(
    services: &Rc<Services>,
    output: Option<&str>,
    subscriptions: &mut Vec<Subscription>,
) -> gtk::Box {
    let row = gtk::Box::builder()
        .css_classes(["tray-box"])
        .visible(false)
        .build();
    let more = gtk::Image::builder()
        .icon_name("view-more-horizontal-symbolic")
        .css_classes(["system-status-icon"])
        .build();
    let overflow = button(&more);
    overflow.add_css_class("tray-overflow");
    overflow.set_visible(false);
    overflow.update_property(&[gtk::accessible::Property::Label("⋯")]);
    row.append(&overflow);

    let inner = Rc::new(Inner {
        services: Rc::clone(services),
        output: output.map(str::to_owned),
        row: row.clone(),
        indicators: RefCell::default(),
        overflow: overflow.clone(),
        tooltip: RefCell::default(),
        labelled: RefCell::default(),
        label_timer: RefCell::default(),
        label_showing: Cell::new(false),
        label_generation: Cell::new(0),
        activating: RefCell::default(),
        drag: RefCell::default(),
        stand_in: RefCell::default(),
    });
    BARS.with(|bars| {
        bars.borrow_mut()
            .insert(output.map(str::to_owned), Rc::downgrade(&inner))
    });
    overflow.connect_clicked({
        let inner = Rc::downgrade(&inner);
        move |button| {
            if let Some(inner) = inner.upgrade() {
                inner.hide_label();
                inner.toggle_menu(None, button);
            }
        }
    });

    // dnd.js: a press on an indicator becomes a drag once the pointer has
    // gone further than the drag threshold, and is then no longer a click.
    // While the button is held the bar's surface has the pointer wherever
    // it goes.
    let gesture = gtk::GestureDrag::builder()
        .button(gdk::BUTTON_PRIMARY)
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    gesture.connect_drag_begin({
        let inner = Rc::downgrade(&inner);
        move |gesture, x, y| {
            if !inner.upgrade().is_some_and(|inner| inner.press((x, y))) {
                gesture.set_state(gtk::EventSequenceState::Denied);
            }
        }
    });
    gesture.connect_drag_update({
        let inner = Rc::downgrade(&inner);
        move |gesture, dx, dy| {
            let Some(inner) = inner.upgrade() else {
                return;
            };
            let Some((start, started)) = inner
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
                // The indicator's own click is over.
                gesture.set_state(gtk::EventSequenceState::Claimed);
            }
            inner.drag_to((start.0 + dx, start.1 + dy));
        }
    });
    gesture.connect_drag_end({
        let inner = Rc::downgrade(&inner);
        move |_, _, _| {
            if let Some(inner) = inner.upgrade() {
                inner.end_drag(true);
            }
        }
    });
    gesture.connect_cancel({
        let inner = Rc::downgrade(&inner);
        move |_, _| {
            if let Some(inner) = inner.upgrade() {
                inner.end_drag(false);
            }
        }
    });
    row.add_controller(gesture);

    // Where they go follows the indicators, the applications they are
    // found to belong to, where they were dragged and how many fit. The
    // subscriptions, which the bar keeps, keep the indicators.
    let update = {
        let inner = Rc::clone(&inner);
        move || inner.update()
    };
    let update = Rc::new(update);
    subscriptions.push(services.tray.state.select(
        |state| {
            state
                .items
                .iter()
                .map(|item| {
                    let mut item = item.clone();
                    // A menu changing moves nothing.
                    item.menu = item.menu.as_ref().map(|_| Default::default());
                    item
                })
                .collect::<Vec<_>>()
        },
        {
            let update = Rc::clone(&update);
            move |_| update()
        },
    ));
    subscriptions.push(services.apps.state.select(|apps| apps.installed.clone(), {
        let update = Rc::clone(&update);
        move |_| update()
    }));
    subscriptions.push(services.niri.select(
        |niri| {
            niri.windows
                .iter()
                .map(|window| (window.pid, window.app_id.clone()))
                .collect::<Vec<_>>()
        },
        {
            let update = Rc::clone(&update);
            move |_| update()
        },
    ));
    subscriptions.push(services.tray_arrangement.select(Clone::clone, {
        let update = Rc::clone(&update);
        move |_| update()
    }));
    subscriptions.push(services.config.select(|config| config.tray.clone(), {
        let update = Rc::clone(&update);
        move |_| update()
    }));
    subscriptions.push(services.menus.select(
        |menus| menus.tray().map(|menu| menu.item.clone()),
        {
            let inner = Rc::downgrade(&inner);
            move |_| {
                if let Some(inner) = inner.upgrade() {
                    inner.show_menu_state();
                }
            }
        },
    ));
    // An indicator that was activated and says it cannot be opens its
    // menu instead, as one that never could would have.
    subscriptions.push(services.tray.state.select(
        |state| {
            state
                .items
                .iter()
                .filter(|item| !item.activates)
                .map(|item| item.key.clone())
                .collect::<Vec<_>>()
        },
        {
            let inner = Rc::downgrade(&inner);
            move |inactive: &Vec<String>| {
                let Some(inner) = inner.upgrade() else {
                    return;
                };
                let waiting = inner.activating.take();
                let Some((key, since)) = waiting else {
                    return;
                };
                if since.elapsed() > ACTIVATION_ANSWER {
                    return;
                }
                if !inactive.contains(&key) {
                    inner.activating.replace(Some((key, since)));
                    return;
                }
                let button = inner
                    .indicators
                    .borrow()
                    .iter()
                    .find(|indicator| indicator.key == key)
                    .map(|indicator| indicator.button.clone());
                if let Some(button) = button
                    && inner.item(&key).is_some_and(|item| item.has_menu())
                {
                    inner.toggle_menu(Some(key), &button);
                }
            }
        },
    ));
    row
}

impl Drop for Inner {
    /// The tooltip's surface goes with the bar.
    fn drop(&mut self) {
        if let Some(timer) = self.label_timer.take() {
            timer.remove();
        }
        if let Some(tooltip) = self.tooltip.take() {
            tooltip.destroy();
        }
    }
}

#[cfg(test)]
mod tests {
    use gniri_services::tray::Tooltip as Said;

    use super::*;

    #[test]
    fn an_indicator_says_its_tooltip_or_its_name() {
        let mut item = Item {
            id: "chat".to_owned(),
            title: "Chat & more".to_owned(),
            ..Item::default()
        };
        assert_eq!(Inner::tooltip_markup(&item), "Chat &amp; more");
        item.tooltip = Some(Said {
            title: "Chat".to_owned(),
            text: "3 <b>unread</b><br>from Ana".to_owned(),
        });
        assert_eq!(
            Inner::tooltip_markup(&item),
            "<b>Chat</b>\n3 <b>unread</b>\nfrom Ana"
        );
        item.tooltip = Some(Said {
            title: String::new(),
            text: "<script>".to_owned(),
        });
        assert_eq!(Inner::tooltip_markup(&item), "&lt;script>");
    }
}
