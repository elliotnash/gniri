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
use gtk4_layer_shell::Layer;

use super::{button, set_checked};
use crate::menus::{Menu, TrayMenu};
use crate::services::Services;
use crate::surfaces::tips::Tips;
use crate::tray::{self, Icon, Placement, Spot, activation_token, point_under};
use crate::widgets::press_drag::press_to_drag;
use crate::widgets::set_class;
use crate::widgets::sliding;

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
        if !sliding::shown(&inner.overflow) {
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

/// Where an indicator dragged to `x`, on the output, would go if it were let go
/// of over the bar on `output`.
pub fn place_at(output: Option<&str>, x: f64) -> Spot {
    bar(output).map_or(Spot::Bar(0), |inner| inner.place_at(x, None))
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

/// One indicator's button.
struct Indicator {
    key: String,
    button: gtk::Button,
    icon: Icon,
    label: gtk::Label,
}

struct StandIn {
    button: gtk::Button,
    icon: Icon,
}

struct Inner {
    services: Rc<Services>,
    output: Option<String>,
    row: gtk::Box,
    indicators: RefCell<Vec<Indicator>>,
    overflow: gtk::Button,
    tips: Rc<Tips>,
    /// An indicator that was asked to activate, and when: if it says it
    /// cannot be, its menu opens instead.
    activating: RefCell<Option<(String, Instant)>>,
    /// Where the indicator that is being dragged goes if it is let go of now.
    drag: Cell<Option<Spot>>,
    /// What stands in for an indicator dragged out of the overflow's menu,
    /// while it is over the bar.
    stand_in: RefCell<Option<StandIn>>,
}

impl Inner {
    fn item(&self, key: &str) -> Option<Item> {
        self.services
            .tray
            .state
            .with(|state| state.item(key).cloned())
    }

    /// The button of the indicator `key`.
    fn button(&self, key: &str) -> Option<gtk::Button> {
        self.indicators
            .borrow()
            .iter()
            .find(|indicator| indicator.key == key)
            .map(|indicator| indicator.button.clone())
    }

    /// Opens the menu of the indicator `key` (or the overflow's) under
    /// `widget`, or closes it if it is the one showing.
    fn toggle_menu(&self, key: Option<String>, widget: &impl IsA<gtk::Widget>) {
        let Some(source) = super::source(widget) else {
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

    /// What the indicator `key` says about itself: nothing over its own menu.
    fn says(&self, key: &str) -> Option<String> {
        let menu_open = self.services.menus.with(|menus| {
            menus
                .tray()
                .is_some_and(|menu| menu.item.as_deref() == Some(key))
        });
        (!menu_open)
            .then(|| self.item(key))
            .flatten()
            .map(|item| tooltip_markup(&item))
    }

    fn indicator(self: &Rc<Self>, key: &str) -> Indicator {
        let icon = Icon::new(&["system-status-icon"]);
        let label = gtk::Label::builder()
            .css_classes(["tray-label"])
            .visible(false)
            .build();
        let content = sliding::row(0);
        content.append(&icon.image);
        content.append(&label);
        let button = button(&content);
        button.add_css_class("tray-button");

        button.connect_clicked({
            let (inner, key) = (Rc::downgrade(self), key.to_owned());
            move |button| {
                if let Some(inner) = inner.upgrade() {
                    inner.primary(&key, button);
                }
            }
        });
        // The other buttons, which the button's own click leaves alone.
        let click = gtk::GestureClick::builder().button(0).build();
        click.connect_released({
            let (inner, key) = (Rc::downgrade(self), key.to_owned());
            move |gesture, _, _, _| {
                let button = gesture.widget().and_downcast::<gtk::Button>();
                let (Some(inner), Some(button)) = (inner.upgrade(), button) else {
                    return;
                };
                match gesture.current_button() {
                    gdk::BUTTON_SECONDARY => {
                        inner.tips.hide();
                        inner.secondary(&key, &button);
                    }
                    gdk::BUTTON_MIDDLE => {
                        inner.tips.hide();
                        inner.middle(&key, &button);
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

        self.tips.explain(&button, {
            let (inner, key) = (Rc::downgrade(self), key.to_owned());
            move || inner.upgrade()?.says(&key)
        });

        Indicator {
            key: key.to_owned(),
            button,
            icon,
            label,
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

    /// Where something dragged to `x`, on the output, would go: in the overflow
    /// from "⋯" on, else among the bar's indicators but `except`, after those
    /// whose middle it is past. Over the stand-in it stays where that is: making
    /// room for it moves the indicators before it, and the place would otherwise
    /// swing between two.
    fn place_at(&self, x: f64, except: Option<&str>) -> Spot {
        let stand_in = self.stand_in.borrow();
        if let Some(StandIn { button, .. }) = stand_in.as_ref()
            && let Some(bounds) = sliding::at_rest(button)
            && x >= f64::from(bounds.x())
            && x < f64::from(bounds.x() + bounds.width())
        {
            let before = std::iter::successors(button.prev_sibling(), |child| child.prev_sibling());
            return Spot::Bar(before.filter(sliding::shown).count());
        }
        let rtl = self.row.direction() == gtk::TextDirection::Rtl;
        let past = |x_there: f32| {
            let there = f64::from(x_there);
            if rtl { x < there } else { x > there }
        };
        if sliding::shown(&self.overflow)
            && let Some(bounds) = sliding::at_rest(&self.overflow)
            && past(bounds.x() + if rtl { bounds.width() } else { 0.0 })
        {
            return Spot::Overflow(0);
        }
        let indicators = self.indicators.borrow();
        let passed = indicators
            .iter()
            .filter(|indicator| Some(indicator.key.as_str()) != except)
            .filter(|indicator| sliding::shown(&indicator.button))
            .filter_map(|indicator| sliding::at_rest(&indicator.button))
            .filter(|bounds| past(bounds.center().x()))
            .count();
        Spot::Bar(passed)
    }

    /// Puts `widget` at `place` among the bar's indicators but `except`.
    fn put(&self, widget: &gtk::Button, place: usize, except: Option<&str>) {
        let indicators = self.indicators.borrow();
        let before = place.checked_sub(1).and_then(|before| {
            indicators
                .iter()
                .filter(|indicator| Some(indicator.key.as_str()) != except)
                .nth(before)
        });
        let before = before.map(|indicator| indicator.button.upcast_ref());
        sliding::put_after(&self.row, widget, before);
    }

    /// The indicator `key` is dragged to `(x, y)` on the row: it moves to where
    /// it would go, or "⋯" shows that it would take it.
    fn drag_to(&self, key: &str, (x, y): (f64, f64)) {
        let (Some(dragged), Some(native)) = (self.button(key), self.row.native()) else {
            return;
        };
        if self.drag.get().is_none() {
            self.tips.hide();
            self.close_menus();
            dragged.add_css_class("tray-dragging");
            // "⋯" takes it even when nothing else is in the overflow.
            sliding::show(&self.overflow, true);
            sliding::show(&self.row, true);
        }
        let x = self
            .row
            .compute_point(&native, &gtk::graphene::Point::new(x as f32, y as f32))
            .map_or(x, |point| f64::from(point.x()));
        let to = self.place_at(x, Some(key));
        if let Spot::Bar(place) = to {
            self.put(&dragged, place, Some(key));
        }
        set_class(
            &self.overflow,
            "tray-drop-target",
            matches!(to, Spot::Overflow(_)),
        );
        self.drag.set(Some(to));
    }

    /// The indicator `key` was let go of, or its drag given up.
    fn end_drag(self: &Rc<Self>, key: &str, let_go: bool) {
        let to = self.drag.take();
        self.overflow.remove_css_class("tray-drop-target");
        if let Some(dragged) = self.button(key) {
            dragged.remove_css_class("tray-dragging");
            if let Some(to) = to.filter(|_| let_go) {
                tray::move_to(&self.services, &dragged.widget_name(), to);
            }
        }
        self.update(&tray::place(&self.services));
    }

    /// See [`preview`].
    fn preview(&self, shown: Option<(&Item, usize)>) {
        let room = tray::room(&self.services);
        let Some((item, place)) = shown.filter(|_| room > 0) else {
            if let Some(stand_in) = self.stand_in.take() {
                self.row.remove(&stand_in.button);
            }
            for indicator in self.indicators.borrow().iter() {
                sliding::show(&indicator.button, true);
            }
            return;
        };
        let mut stand_in = self.stand_in.borrow_mut();
        let stand_in = stand_in.get_or_insert_with(|| {
            let icon = Icon::new(&["system-status-icon"]);
            let button = button(&icon.image);
            button.add_css_class("tray-button");
            button.add_css_class("tray-dragging");
            button.set_can_target(false);
            StandIn { button, icon }
        });
        stand_in.icon.show(item);
        // A full bar gives up its last indicator to make room.
        let indicators = self.indicators.borrow();
        for (index, indicator) in indicators.iter().enumerate() {
            let gives_way = indicators.len() >= room && index + 1 == indicators.len();
            sliding::show(&indicator.button, !gives_way);
        }
        self.put(&stand_in.button, place, None);
    }

    fn update(self: &Rc<Self>, placement: &Placement) {
        // Not under a drag of the bar's own: it puts them right as it ends.
        if self.drag.get().is_some() {
            return;
        }
        let mut old = self.indicators.take();
        let mut new = Vec::new();
        for (id, item) in &placement.bar {
            let indicator = match old.iter().position(|indicator| indicator.key == item.key) {
                Some(index) => old.remove(index),
                None => self.indicator(&item.key),
            };
            // Its application, by which the dump tells it apart.
            indicator.button.set_widget_name(id);
            show(&indicator, item);
            new.push(indicator);
        }
        for gone in old {
            self.tips.left(gone.button.upcast_ref());
            sliding::remove(&self.row, &gone.button);
        }
        // In order, the overflow's button last.
        let mut previous: Option<gtk::Widget> = None;
        for indicator in &new {
            sliding::put_after(&self.row, &indicator.button, previous.as_ref());
            previous = Some(indicator.button.clone().upcast());
        }
        sliding::put_after(&self.row, &self.overflow, previous.as_ref());
        let overflows = !placement.overflow.is_empty();
        sliding::show(&self.overflow, overflows);
        sliding::show(&self.row, overflows || !new.is_empty());
        self.indicators.replace(new);
        self.show_menu_state();
    }

    /// Shows the indicator whose menu is open as pressed.
    fn show_menu_state(&self) {
        let open = self
            .services
            .menus
            .with(|menus| match menus.on(self.output.as_deref()) {
                Some(Menu::Tray(menu)) => Some(menu.item.clone()),
                _ => None,
            });
        let open = open.as_ref().map(Option::as_deref);
        for indicator in self.indicators.borrow().iter() {
            let key = indicator.key.as_str();
            set_checked(&indicator.button, open == Some(Some(key)));
        }
        set_checked(&self.overflow, open == Some(None));
    }
}

/// What an indicator says about itself, as markup: its tooltip, else its name.
fn tooltip_markup(item: &Item) -> String {
    let Some(tooltip) = item.tooltip.as_ref().filter(|tooltip| !tooltip.is_empty()) else {
        return markup::escape(item.name());
    };
    let title = markup::fix(tooltip.title.trim(), false);
    let text = ["<br>", "<br/>", "<br />"]
        .iter()
        .fold(tooltip.text.clone(), |text, line_break| {
            text.replace(line_break, "\n")
        });
    let text = markup::fix(text.trim(), true);
    match (title.is_empty(), text.is_empty()) {
        (false, false) => format!("<b>{title}</b>\n{text}"),
        (false, true) => title,
        _ => text,
    }
}

fn show(indicator: &Indicator, item: &Item) {
    indicator.icon.show(item);
    if let Some(text) = item.label.as_deref() {
        indicator.label.set_label(text);
    }
    sliding::show(&indicator.label, item.label.is_some());
    indicator
        .button
        .update_property(&[gtk::accessible::Property::Label(item.name())]);
}

pub fn build(
    services: &Rc<Services>,
    output: Option<&str>,
    subscriptions: &mut Vec<Subscription>,
) -> gtk::Box {
    let row = sliding::row(0);
    row.add_css_class("tray-box");
    row.set_visible(false);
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
        tips: Tips::new(Layer::Top),
        activating: RefCell::default(),
        drag: Cell::new(None),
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
                inner.toggle_menu(None, button);
            }
        }
    });

    press_to_drag(
        &row,
        {
            let inner = Rc::downgrade(&inner);
            move |at| inner.upgrade()?.indicator_at(at)
        },
        {
            let inner = Rc::downgrade(&inner);
            move |key: &String, at| {
                if let Some(inner) = inner.upgrade() {
                    inner.drag_to(key, at);
                }
            }
        },
        {
            let inner = Rc::downgrade(&inner);
            move |key: &String, let_go| {
                if let Some(inner) = inner.upgrade() {
                    inner.end_drag(key, let_go);
                }
            }
        },
    );

    // The subscriptions, which the bar keeps, keep the indicators.
    subscriptions.extend(tray::follow(services, {
        let inner = Rc::clone(&inner);
        move |placement| inner.update(placement)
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
                if let Some(button) = inner.button(&key)
                    && inner.item(&key).is_some_and(|item| item.has_menu())
                {
                    inner.toggle_menu(Some(key), &button);
                }
            }
        },
    ));
    row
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
        assert_eq!(tooltip_markup(&item), "Chat &amp; more");
        item.tooltip = Some(Said {
            title: "Chat".to_owned(),
            text: "3 <b>unread</b><br>from Ana".to_owned(),
        });
        assert_eq!(
            tooltip_markup(&item),
            "<b>Chat</b>\n3 <b>unread</b>\nfrom Ana"
        );
        item.tooltip = Some(Said {
            title: String::new(),
            text: "<script>".to_owned(),
        });
        assert_eq!(tooltip_markup(&item), "&lt;script>");
    }
}
