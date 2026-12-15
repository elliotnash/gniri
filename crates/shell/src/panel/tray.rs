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
    let inner = BARS
        .with(|bars| {
            bars.borrow()
                .get(&output.map(str::to_owned))
                .and_then(Weak::upgrade)
        })
        .ok_or("there is no bar on that output")?;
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

    /// Puts the indicators where they go now.
    fn update(self: &Rc<Self>) {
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
