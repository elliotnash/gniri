// SPDX-License-Identifier: GPL-3.0-or-later

//! The stage: a full-screen overlay surface that holds whichever menu is
//! open on its output, and is unmapped while none is. The menus are the
//! panel's two, which open under the panel, that of an application's icon
//! in the overview, which opens beside the icon (`app_menu.rs`), and the
//! quick search's, which open under their buttons (`quick_search::menu`).
//!
//! The menu is an ordinary widget on it, and the compositor blurs behind the
//! menu alone (docs/DECISIONS.md, S2). As a menu closes, a picture of the
//! screen stands in for it and its blur, so that the blur fades with it
//! ([`Frosted`]). The rest of the surface is transparent
//! and catches the click that closes the menu. The strip over the panel is
//! left out of the input region, so the panel's own buttons still work while
//! a menu is open (S12).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gniri_core::Subscription;
use gtk::{cairo, gdk, glib};
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};

use super::layer::{self, Anchor, Zone};
use crate::app_menu;
use crate::date_menu::{self, DateMenu};
use crate::dialogs::Modals;
use crate::menus::{AppMenu, Menu};
use crate::quick_search;
use crate::quick_settings::{self, QuickSettings};
use crate::services::Services;
use crate::tray;
use crate::widgets::boxpointer::{self, Rect, Side};
use crate::widgets::frosted::{self, Frosted, Place, Shot};

/// boxpointer.js `POPUP_ANIMATION_TIME`: how long a menu takes to fade in or
/// out. The theme's transition on `.popup-menu-content` lasts as long.
const POPUP_ANIMATION: Duration = Duration::from_millis(150);
/// `.popup-menu-boxpointer { -arrow-rise }`: the gap between a menu and the
/// panel, and between a menu and the screen edge.
const ARROW_RISE: i32 = 6;

struct Inner {
    window: gtk::ApplicationWindow,
    /// The transparent, screen-sized child the menu is placed in.
    root: gtk::Box,
    services: Rc<Services>,
    /// Height of this output's panel right now, 0 without one.
    panel_height: Box<dyn Fn() -> i32>,
    /// The output the stage covers.
    monitor: gdk::Monitor,
    /// Built when first opened, then kept.
    quick_settings: RefCell<Option<QuickSettings>>,
    date_menu: RefCell<Option<DateMenu>>,
    /// The menu that opens beside something, an application's icon's, one
    /// of the quick search's or one of the bar's indicators': built each
    /// time one opens, and kept until the next.
    beside: RefCell<Option<Frosted>>,
    /// What keeps an indicator's menu up to date while it shows; dropped
    /// as it closes, which tells the application so.
    tray_live: RefCell<Option<tray::menu::Live>>,
    /// What keeps the Claude menu up to date while it shows.
    claude_live: RefCell<Option<crate::claude::menu::Live>>,
    /// The menu that is showing.
    shown: Cell<Option<Menu>>,
    /// Counts opens and closes, so a close that was overtaken by a new open
    /// does not unmap the surface.
    generation: Cell<u64>,
}

/// One output's stage. Dropping it stops it following the menu state;
/// `window` must still be destroyed by whoever owns it.
pub struct Stage {
    pub window: gtk::ApplicationWindow,
    _subscriptions: [Subscription; 2],
}

impl Inner {
    /// Everything but the panel strip takes input.
    fn update_input_region(&self) {
        let Some(surface) = self.window.surface() else {
            return;
        };
        if layer::pointer_ignored() {
            surface.set_input_region(Some(&cairo::Region::create()));
            return;
        }
        let top = (self.panel_height)();
        let region = cairo::Region::create_rectangle(&cairo::RectangleInt::new(
            0,
            top,
            self.window.width(),
            (self.window.height() - top).max(0),
        ));
        surface.set_input_region(Some(&region));
    }

    /// The widget of `menu`, if it has been built.
    fn widget(&self, menu: Menu) -> Option<Frosted> {
        match menu {
            Menu::QuickSettings => self
                .quick_settings
                .borrow()
                .as_ref()
                .map(|menu| menu.widget.clone()),
            Menu::DateMenu => self
                .date_menu
                .borrow()
                .as_ref()
                .map(|menu| menu.widget.clone()),
            Menu::App | Menu::Search | Menu::Tray | Menu::Claude => self.beside.borrow().clone(),
        }
    }

    /// Builds the menu of an application's icon and puts it beside the
    /// icon (`BoxPointer._reposition`). `None` if the application has
    /// nothing to put in a menu.
    fn app_menu(&self, app: &AppMenu) -> Option<Frosted> {
        self.take_beside();
        let rtl = self.root.direction() == gtk::TextDirection::Rtl;
        let side = app.side.in_direction(rtl);
        let widget = app_menu::build(&self.services, &app.app, side)?;
        Some(self.put_beside(widget, app.source, side))
    }

    /// Takes away the last menu that opened beside something.
    fn take_beside(&self) {
        if let Some(old) = self.beside.take() {
            // The keyboard may still be on the item that was chosen from
            // it. GTK moves the focus on from a widget that is taken away,
            // later, and would put it on an item of the new menu.
            gtk::prelude::GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
            self.root.remove(&old);
        }
    }

    /// Puts `widget` beside `source`, which is on its `side`.
    fn put_beside(&self, widget: Frosted, source: Rect, side: Side) -> Frosted {
        let rtl = self.root.direction() == gtk::TextDirection::Rtl;
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        widget.set_halign(gtk::Align::Start);
        widget.set_valign(gtk::Align::Start);
        // In the tree before it is measured: its texts are the stage's.
        self.root.append(&widget);
        let (_, width, _, _) = widget.measure(gtk::Orientation::Horizontal, -1);
        let (_, height, _, _) = widget.measure(gtk::Orientation::Vertical, width);

        // The stage covers its output; menus keep clear of the panel.
        let screen = self.monitor.geometry();
        let top = (self.panel_height)();
        let work_area = Rect {
            x: 0,
            y: top,
            width: screen.width(),
            height: screen.height() - top,
        };
        let placed = boxpointer::place(side, source, (width, height), work_area, ARROW_RISE);
        if placed.side != side {
            widget.remove_css_class(side.class());
            widget.add_css_class(placed.side.class());
        }
        // The box's start is at the right where text runs that way.
        widget.set_margin_start(if rtl {
            screen.width() - placed.x - width
        } else {
            placed.x
        });
        widget.set_margin_top(placed.y);
        self.beside.replace(Some(widget.clone()));
        widget
    }

    fn show(self: &Rc<Self>, menu: Menu) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);

        // Only one menu shows; another, if it was open, goes at once.
        self.shown.set(Some(menu));
        self.tray_live.take();
        self.claude_live.take();
        for other in [
            Menu::QuickSettings,
            Menu::DateMenu,
            Menu::App,
            Menu::Search,
            Menu::Tray,
            Menu::Claude,
        ] {
            if other != menu
                && let Some(widget) = self.widget(other)
            {
                widget.close(None);
                widget.set_visible(false);
            }
        }

        if matches!(menu, Menu::App | Menu::Search | Menu::Tray | Menu::Claude) {
            let built = if menu == Menu::App {
                let app = self.services.menus.with(|menus| menus.app().cloned());
                app.and_then(|app| self.app_menu(&app).map(|widget| (app.keyboard, widget)))
            } else if menu == Menu::Claude {
                let claude = self.services.menus.with(|menus| menus.claude());
                claude.map(|claude| {
                    self.take_beside();
                    let (widget, live) = crate::claude::menu::build(&self.services, claude.unfold);
                    self.claude_live.replace(Some(live));
                    (
                        claude.keyboard,
                        self.put_beside(widget, claude.source, Side::Top),
                    )
                })
            } else if menu == Menu::Tray {
                let tray = self.services.menus.with(|menus| menus.tray().cloned());
                tray.and_then(|tray| {
                    self.take_beside();
                    let output = self.monitor.connector();
                    let (widget, live) =
                        tray::menu::build(&self.services, &tray, output.as_deref())?;
                    self.tray_live.replace(Some(live));
                    // It opens under its button in the bar.
                    Some((false, self.put_beside(widget, tray.source, Side::Top)))
                })
            } else {
                let search = self.services.menus.with(|menus| menus.search().cloned());
                search.map(|search| {
                    self.take_beside();
                    // It opens under its button.
                    let widget = quick_search::menu::build(&self.services, &search.kind);
                    let widget = self.put_beside(widget, search.source, Side::Top);
                    (search.keyboard, widget)
                })
            };
            let Some((keyboard, widget)) = built else {
                // Nothing to show: then no menu is open.
                self.shown.set(None);
                self.services.menus.update(|menus| menus.close());
                return;
            };
            self.present(&widget, generation);
            // A window that is shown gives the keyboard to the first
            // thing that takes it, without showing so. A menu the pointer
            // opened has it on nothing, and an arrow key starts at the
            // first item (`PopupMenuManager`): the focus is taken away
            // again, and the way down to where it was, or the next arrow
            // key would go on from there.
            gtk::prelude::GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
            let mut on_the_way = Some(self.window.clone().upcast::<gtk::Widget>());
            while let Some(widget) = on_the_way {
                on_the_way = widget.focus_child();
                widget.set_focus_child(None::<&gtk::Widget>);
            }
            // A menu the keyboard opened has it on its first item, for
            // all to see (`AppIcon._onKeyboardPopupMenu`).
            if keyboard {
                widget.child_focus(gtk::DirectionType::TabForward);
                self.window.set_focus_visible(true);
            }
            return;
        }

        let (widget, align) = match menu {
            Menu::QuickSettings => {
                // Something else may have changed the backlight since the
                // slider last heard of it.
                self.services
                    .brightness
                    .send(gniri_services::brightness::Command::Refresh);
                let mut quick_settings = self.quick_settings.borrow_mut();
                let quick_settings =
                    quick_settings.get_or_insert_with(|| quick_settings::build(&self.services));
                // It opens under the status area: the right end of the
                // panel.
                (quick_settings.widget.clone(), gtk::Align::End)
            }
            Menu::DateMenu => {
                let mut date_menu = self.date_menu.borrow_mut();
                let date_menu = date_menu.get_or_insert_with(|| date_menu::build(&self.services));
                date_menu.opened();
                // It opens under the clock: the middle of the panel.
                (date_menu.widget.clone(), gtk::Align::Center)
            }
            Menu::App | Menu::Search | Menu::Tray | Menu::Claude => return,
        };
        if widget.parent().is_none() {
            widget.set_hexpand(true);
            widget.set_vexpand(true);
            widget.set_halign(align);
            widget.set_valign(gtk::Align::Start);
            if align == gtk::Align::End {
                widget.set_margin_end(ARROW_RISE);
            }
            self.root.append(&widget);
        }
        // A picture may be left from when it last closed.
        widget.show_live();
        widget.set_visible(true);
        widget.set_margin_top((self.panel_height)() + ARROW_RISE);
        self.present(&widget, generation);
    }

    /// Maps the stage with `widget` on it, and starts the menu's opening.
    fn present(self: &Rc<Self>, widget: &Frosted, generation: u64) {
        let widget = widget.clone();
        self.window.present();
        self.update_input_region();
        // The surface must be on screen with the menu in its closed look
        // before the class that starts the transition is added.
        glib::idle_add_local_once({
            let inner = Rc::clone(self);
            move || {
                if inner.generation.get() == generation {
                    widget.open();
                }
            }
        });
    }

    fn hide(self: &Rc<Self>) {
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        // The application hears its menu closed as it starts to fade.
        self.tray_live.take();
        self.claude_live.take();
        if !self.window.is_visible() {
            return;
        }
        let widget = self.shown.take().and_then(|menu| self.widget(menu));

        // Starts the fade, of the menu's picture if there is one.
        let close = {
            let (inner, widget) = (Rc::clone(self), widget.clone());
            move |shot: Option<Shot>| {
                // A menu opened while the picture was on its way.
                if inner.generation.get() != generation {
                    return;
                }
                if let Some(widget) = &widget {
                    widget.close(shot);
                }
                let unmap = {
                    let inner = Rc::clone(&inner);
                    move || {
                        // A mapped surface with nothing to draw is never
                        // repainted (S3), so it goes away with its menu.
                        if inner.generation.get() == generation {
                            inner.window.set_visible(false);
                        }
                    }
                };
                let animated = gtk::Settings::default()
                    .is_some_and(|settings| settings.is_gtk_enable_animations());
                if animated {
                    glib::timeout_add_local_once(POPUP_ANIMATION, unmap);
                } else {
                    unmap();
                }
            }
        };
        match &widget {
            // The stage covers its output.
            Some(widget) => widget.shoot(Place::Fill, POPUP_ANIMATION, close),
            None => close(None),
        }
    }
}

/// Builds the stage for `monitor`, unmapped. `panel_height` is asked for the
/// height of the output's panel whenever a menu opens.
pub fn build(
    app: &adw::Application,
    monitor: &gdk::Monitor,
    services: &Rc<Services>,
    panel_height: impl Fn() -> i32 + 'static,
) -> Stage {
    let window = layer::window(
        app,
        monitor,
        "stage",
        Layer::Overlay,
        Anchor::Fill,
        Zone::Ignore,
    );
    // A menu takes the keyboard while it is open, as GNOME's grab does,
    // but not from a dialog open over it: of two surfaces that take it on
    // this layer niri gives it to the older (`dialogs::Modals`).
    let keyboard = services.modals.select(Modals::any, {
        let window = window.downgrade();
        move |dialog_open| {
            if let Some(window) = window.upgrade() {
                window.set_keyboard_mode(if *dialog_open {
                    KeyboardMode::None
                } else {
                    KeyboardMode::Exclusive
                });
            }
        }
    });
    frosted::prepare();

    let root = gtk::Box::builder().hexpand(true).vexpand(true).build();
    // A menu in its closed look is not drawn at all, and a frame with
    // nothing in it is never committed: the compositor then never maps
    // the surface, and GTK waits for ever to be told the frame was shown
    // (docs/DECISIONS.md, S3). Whether a menu's first frame has the menu
    // in it is a race between that frame and the idle that opens the
    // menu. So the stage always draws one pixel, in its corner over the
    // panel, and every frame of it is one the compositor gets.
    let ink = gtk::Box::builder()
        .css_classes(["stage-ink"])
        .width_request(1)
        .height_request(1)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .can_target(false)
        .build();
    // Both over nothing: a menu taller than the screen would otherwise
    // stretch the surface, which then gets new buffers on every frame.
    let layers = gtk::Overlay::new();
    layers.add_overlay(&root);
    layers.add_overlay(&ink);
    window.set_child(Some(&layers));

    let inner = Rc::new(Inner {
        window: window.clone(),
        root: root.clone(),
        services: Rc::clone(services),
        panel_height: Box::new(panel_height),
        monitor: monitor.clone(),
        quick_settings: RefCell::new(None),
        date_menu: RefCell::new(None),
        beside: RefCell::new(None),
        tray_live: RefCell::new(None),
        claude_live: RefCell::new(None),
        shown: Cell::new(None),
        generation: Cell::new(0),
    });

    // GTK may replace the input region when the surface is resized.
    window.connect_realize({
        let inner = Rc::downgrade(&inner);
        move |window| {
            let Some(surface) = window.surface() else {
                return;
            };
            let inner = inner.clone();
            surface.connect_layout(move |_, _, _| {
                if let Some(inner) = inner.upgrade() {
                    inner.update_input_region();
                }
            });
        }
    });

    // A click on the stage itself, outside the menu, closes the menu.
    let click = gtk::GestureClick::builder().button(0).build();
    click.connect_pressed({
        let (root, services) = (root.clone(), Rc::clone(services));
        move |_, _, x, y| {
            let on_menu = root
                .pick(x, y, gtk::PickFlags::DEFAULT)
                .is_some_and(|picked| picked != *root.upcast_ref::<gtk::Widget>());
            if !on_menu {
                services.menus.update(|menus| menus.close());
            }
        }
    });
    root.add_controller(click);

    // Escape closes the innermost open thing, before any widget sees it.
    let keys = gtk::EventControllerKey::builder()
        .propagation_phase(gtk::PropagationPhase::Capture)
        .build();
    keys.connect_key_pressed({
        let services = Rc::clone(services);
        move |_, key, _, _| {
            if key == gdk::Key::Escape {
                services.menus.update(|menus| menus.back());
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        }
    });
    window.add_controller(keys);

    let output: Option<String> = monitor.connector().map(Into::into);
    let subscription = services.menus.select(
        // Another application's menu is another menu.
        move |menus| {
            menus
                .open
                .as_ref()
                .filter(|open| open.output == output)
                .map(|open| {
                    (
                        open.menu,
                        open.app.clone(),
                        open.search.clone(),
                        open.tray.clone(),
                        open.claude,
                    )
                })
        },
        move |menu| match menu {
            Some((menu, ..)) => inner.show(*menu),
            None => inner.hide(),
        },
    );

    Stage {
        window,
        _subscriptions: [subscription, keyboard],
    }
}
