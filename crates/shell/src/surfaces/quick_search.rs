// SPDX-License-Identifier: GPL-3.0-or-later

//! The quick search's surface: a frosted card in the upper part of one
//! output, over whatever is there, with the keyboard while it is open.
//! What it shows is decided in `crate::quick_search`.
//!
//! The surface covers its output, so that a click beside the card closes
//! it, and draws nothing but the card: the desktop around it stays as it
//! is. The card starts as the entry alone and grows down as results come,
//! up to a height past which they scroll.
//!
//! Widget tree:
//!
//! ```text
//! window.gniri-quick-search-window
//!   box.quick-search-stage                  the output; a click closes
//!     box.quick-search (Frosted)              the card
//!       box.quick-search-content
//!         box.quick-search-bar
//!           box.quick-search-entry
//!             image                             edit-find-symbolic
//!             text
//!             image.quick-search-clear          edit-clear-symbolic
//!           button.quick-search-help          ⓘ: the keys, the hidden
//!         box.quick-search-filters
//!           button.quick-search-filter        one a section (.selected)
//!         scrolledwindow.quick-search-scroll
//!           box.quick-search-results
//!             grid.quick-search-apps
//!               button.quick-search-app
//!                 label.search-number          while Ctrl is held
//!             overlay
//!               button.quick-search-card.quick-search-calculation
//!                 label.quick-search-expression
//!                 label.quick-search-answer
//!               button.quick-search-card-button   opens Calculator
//!             button.quick-search-card.quick-search-action
//!             box.quick-search-section
//!               box.quick-search-section-header
//!                 label.quick-search-section-title
//!                 button.quick-search-show-all
//!                 button.quick-search-section-menu     ⋮
//!               button.quick-search-row
//!             label.quick-search-status          "Searching", "No results"
//!             button.quick-search-card.quick-search-web
//! ```
//!
//! What the keys are on has the `selected` class.

mod keys;
mod rows;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gniri_core::{Subscription, tr};
use gniri_services::{apps, search};
use gtk::prelude::*;
use gtk::{cairo, gdk, glib};
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};

use crate::dialogs::Modals;
use crate::menus::{SearchMenu, SearchMenuKind};
use crate::monitors;
use crate::quick_search::results::{self, ShowAll, Sources, Target};
use crate::quick_search::{self, Section};
use crate::search_keys::{self, Numbers};
use crate::services::Services;
use crate::style::pixels;
use crate::surfaces::layer::{self, Anchor, Zone};
use crate::surfaces::tips::Tips;
use crate::widgets::boxpointer::Rect;
use crate::widgets::frosted::{self, Frosted, Place};
use crate::widgets::keyed::Keyed;
use crate::widgets::scroll_fade::{Curve, ScrollFade};
use rows::{Part, Shown};

/// How long the card takes to fade in and out: a popup's
/// (`$popup_animation_time`).
const FADE: Duration = Duration::from_millis(150);
/// The card's width, where the output has room for it.
const CARD_WIDTH: i32 = 640;
/// The least room left beside the card on a narrow output.
const SIDE_MARGIN: i32 = 24;
/// `.quick-search { padding }`.
const CARD_PADDING: i32 = 12;
/// About how tall the entry and the filters are: what the card has
/// besides its results.
const BAR_HEIGHT: i32 = 100;
/// The least height the results get before they scroll.
const MIN_RESULTS_HEIGHT: i32 = 160;
/// An application's tile, and the gap between two.
const APP_TILE_WIDTH: i32 = 96;
const APP_SPACING: i32 = 6;

/// Where the card goes on an output of `width` by `height`: its width, the
/// gap above it, and the most its results may take before they scroll.
fn geometry(width: i32, height: i32) -> (i32, i32, i32) {
    let card = CARD_WIDTH.min(width - 2 * SIDE_MARGIN).max(1);
    let top = height / 5;
    // Down to a tenth of the output above its bottom edge.
    let results = (height * 7 / 10 - BAR_HEIGHT).max(MIN_RESULTS_HEIGHT);
    (card, top, results)
}

/// How many application tiles fit a row of a card `width` wide.
fn app_columns(width: i32) -> usize {
    let room = width - 2 * CARD_PADDING + APP_SPACING;
    usize::try_from(room / (APP_TILE_WIDTH + APP_SPACING))
        .unwrap_or(1)
        .max(1)
}

/// Reads everything the quick search draws from.
fn with_sources<R>(services: &Services, read: impl FnOnce(&Sources<'_>) -> R) -> R {
    let (web, claude) = services.config.with(|config| {
        (
            !config.quick_search.web_search.is_empty(),
            config.claude.enabled,
        )
    });
    services.claude.state.with(|claude_state| {
        services.apps.state.with(|apps| {
            services.with_habits(|habits| {
                services.search.state.with(|search| {
                    services.niri.with(|niri| {
                        services.session.state.with(|session| {
                            services.quick_search.with(|state| {
                                read(&Sources {
                                    apps,
                                    habits,
                                    search,
                                    windows: &niri.windows,
                                    session,
                                    web,
                                    lookup: &state.lookup,
                                    claude: claude.then_some(claude_state),
                                })
                            })
                        })
                    })
                })
            })
        })
    })
}

/// The card, open on one output.
struct View {
    services: Rc<Services>,
    window: gtk::ApplicationWindow,
    card: Frosted,
    text: gtk::Text,
    clear: gtk::Image,
    tips: Rc<Tips>,
    filters: gtk::Box,
    scroll: gtk::ScrolledWindow,
    fade: ScrollFade,
    results: gtk::Box,
    parts: Keyed<Part, Shown>,
    /// How many application tiles make a row.
    columns: usize,
    /// What the keys go through, with the widget that shows each.
    targets: RefCell<Vec<(Target, gtk::Widget)>>,
    /// Each section's header: whether it shows all or goes back, and its
    /// menu's button if it has a menu.
    headers: RefCell<Vec<(Section, ShowAll, Option<gtk::Button>)>>,
    /// The applications' numbers.
    numbers: Numbers,
    /// The output the card is on, where its menus open.
    output: Option<String>,
    /// Set while the text is put in the entry from the state, which is no
    /// typing.
    setting: Cell<bool>,
    /// A rebuild is waiting for the main loop.
    pending: Cell<bool>,
    /// A line of text stands where results would be.
    without_results: Cell<bool>,
    /// What was typed and the filter the results were last built for.
    built_for: RefCell<Option<(String, Option<Section>)>>,
    closed: Cell<bool>,
    subscriptions: RefCell<Vec<Subscription>>,
}

impl View {
    fn open(app: &adw::Application, monitor: &gdk::Monitor, services: &Rc<Services>) -> Rc<Self> {
        let window = layer::window(
            app,
            monitor,
            "quick-search",
            Layer::Overlay,
            Anchor::Fill,
            Zone::Ignore,
        );
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let screen = monitor.geometry();
        let (width, top, most) = geometry(screen.width(), screen.height());

        let text = gtk::Text::builder()
            .placeholder_text(tr("Type to search"))
            .input_hints(gtk::InputHints::NO_EMOJI | gtk::InputHints::NO_SPELLCHECK)
            .enable_emoji_completion(false)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .width_chars(1)
            .max_width_chars(1)
            .build();
        let clear = gtk::Image::builder()
            .icon_name("edit-clear-symbolic")
            .css_classes(["quick-search-clear"])
            .visible(false)
            .build();
        let entry = gtk::Box::builder()
            .css_classes(["quick-search-entry"])
            .hexpand(true)
            .build();
        entry.append(&gtk::Image::from_icon_name("edit-find-symbolic"));
        entry.append(&text);
        entry.append(&clear);
        let help = gtk::Button::builder()
            .css_classes(["quick-search-help"])
            .icon_name("help-about-symbolic")
            .focusable(false)
            .valign(gtk::Align::Center)
            .build();
        let bar = gtk::Box::builder()
            .css_classes(["quick-search-bar"])
            .build();
        bar.append(&entry);
        bar.append(&help);

        let filters = gtk::Box::builder()
            .css_classes(["quick-search-filters"])
            .halign(gtk::Align::Center)
            .visible(false)
            .build();
        let results_box = gtk::Box::builder()
            .css_classes(["quick-search-results"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .css_classes(["quick-search-scroll"])
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(most)
            .visible(false)
            .build();
        let fade = ScrollFade::wrap(&scroll, &results_box, Curve::Linear);
        let content = gtk::Box::builder()
            .css_classes(["quick-search-content"])
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .build();
        content.append(&bar);
        content.append(&filters);
        content.append(&scroll);

        let card = Frosted::new(&["quick-search"], pixels("quick-search-radius"));
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Start);
        card.set_size_request(width, -1);
        card.append(&content);
        let stage = gtk::Box::builder()
            .css_classes(["quick-search-stage"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        card.set_margin_top(top);
        stage.append(&card);
        let tips = Tips::new(&window, monitor);
        tips.name(&clear, "Clear");
        tips.name(&help, "Search help");
        let layers = gtk::Overlay::builder().child(&stage).build();
        layers.add_overlay(&layer::ink());
        window.set_child(Some(&layers));
        frosted::prepare();

        let view = Rc::new(Self {
            services: Rc::clone(services),
            window: window.clone(),
            card,
            text: text.clone(),
            clear: clear.clone(),
            tips,
            filters,
            scroll,
            fade,
            parts: Keyed::new(&results_box),
            results: results_box,
            columns: app_columns(width),
            targets: RefCell::default(),
            headers: RefCell::default(),
            numbers: Numbers::default(),
            output: monitor.connector().map(Into::into),
            setting: Cell::new(false),
            pending: Cell::new(false),
            without_results: Cell::new(false),
            built_for: RefCell::default(),
            closed: Cell::new(false),
            subscriptions: RefCell::default(),
        });

        help.connect_clicked({
            let view = Rc::downgrade(&view);
            move |help| {
                if let Some(view) = view.upgrade() {
                    view.open_menu(SearchMenuKind::Help, help.upcast_ref(), false);
                }
            }
        });

        // What is typed is searched for.
        text.connect_changed({
            let view = Rc::downgrade(&view);
            move |text| {
                if let Some(view) = view.upgrade()
                    && !view.setting.get()
                {
                    let query = text.text();
                    view.services
                        .quick_search
                        .update(|state| state.set_query(&query));
                }
            }
        });
        let click = gtk::GestureClick::new();
        click.connect_released({
            let services = Rc::clone(services);
            move |_, _, _, _| services.quick_search.update(|state| state.set_query(""))
        });
        clear.add_controller(click);

        // A click beside the card closes it.
        let click = gtk::GestureClick::builder().button(0).build();
        click.connect_pressed({
            let services = Rc::clone(services);
            move |click, _, x, y| {
                let Some(stage) = click.widget() else {
                    return;
                };
                let on_card = stage
                    .pick(x, y, gtk::PickFlags::DEFAULT)
                    .is_some_and(|picked| picked != stage);
                if !on_card {
                    quick_search::close(&services);
                }
            }
        });
        stage.add_controller(click);

        // The keys that move and choose, before the entry sees them.
        let keys = gtk::EventControllerKey::builder()
            .propagation_phase(gtk::PropagationPhase::Capture)
            .build();
        keys.connect_key_pressed({
            let view = Rc::downgrade(&view);
            move |keys, key, keycode, modifiers| {
                let Some(view) = view.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                // A key can come before the main loop is idle, and is for
                // what was typed before it.
                view.rebuild_if_pending();
                view.numbers.pressed(key, modifiers);
                match search_keys::numbered(keys, key, keycode, modifiers) {
                    Some(index) => view.open_app(index),
                    None => view.key(key, modifiers),
                }
            }
        });
        search_keys::hide_on_release(&keys, &window, {
            let view = Rc::downgrade(&view);
            move |hide| {
                if let Some(view) = view.upgrade() {
                    hide(&view.numbers);
                }
            }
        });
        window.add_controller(keys);

        view.subscribe();
        view.rebuild();
        // The text has the focus before the window is shown: a window
        // that is shown without one gives it to the text in the way that
        // selects all of it, and the next key would type over it.
        text.grab_focus_without_selecting();
        view.card.present(&window);
        text.set_position(-1);
        view
    }

    fn subscribe(self: &Rc<Self>) {
        let rebuild = {
            let view = Rc::downgrade(self);
            move || {
                if let Some(view) = view.upgrade() {
                    view.queue_rebuild();
                }
            }
        };
        let services = &self.services;
        let subscriptions = vec![
            services.quick_search.select(
                |state| {
                    (
                        state.query.clone(),
                        state.filter.clone(),
                        state.lookup.clone(),
                    )
                },
                {
                    let rebuild = rebuild.clone();
                    move |_| rebuild()
                },
            ),
            services.quick_search.select(|state| state.query.clone(), {
                let view = Rc::downgrade(self);
                move |query: &String| {
                    if let Some(view) = view.upgrade() {
                        view.show_query(query);
                    }
                }
            }),
            services
                .quick_search
                .select(|state| state.selected.clone(), {
                    let view = Rc::downgrade(self);
                    move |_| {
                        if let Some(view) = view.upgrade() {
                            view.select();
                        }
                    }
                }),
            services.search.state.select(
                |search| {
                    let asked: Vec<String> = search
                        .providers
                        .iter()
                        .map(|provider| provider.id.clone())
                        .collect();
                    (asked, search.results())
                },
                {
                    let rebuild = rebuild.clone();
                    move |_| rebuild()
                },
            ),
            services.search.state.select(search::State::searching, {
                let view = Rc::downgrade(self);
                move |_| {
                    if let Some(view) = view.upgrade()
                        && view.without_results.get()
                    {
                        view.queue_rebuild();
                    }
                }
            }),
            services.apps.state.select(|apps| apps.installed.clone(), {
                let rebuild = rebuild.clone();
                move |_| rebuild()
            }),
            services.niri.select(
                {
                    let services = Rc::clone(services);
                    move |niri| {
                        let query = services.quick_search.with(|state| state.query.clone());
                        let found = |apps: &apps::State| -> Vec<_> {
                            results::windows(apps, &niri.windows, &apps::terms(&query))
                                .into_iter()
                                .map(|window| {
                                    (window.id, window.title.clone(), window.app_id.clone())
                                })
                                .collect()
                        };
                        services.apps.state.with(found)
                    }
                },
                {
                    let rebuild = rebuild.clone();
                    move |_| rebuild()
                },
            ),
            services.session.state.select(
                |session| {
                    (
                        session.can_suspend,
                        session.can_restart,
                        session.can_power_off,
                    )
                },
                {
                    let rebuild = rebuild.clone();
                    move |_| rebuild()
                },
            ),
            services.claude.state.select(
                |claude| {
                    let sessions: Vec<_> = claude
                        .sessions
                        .iter()
                        .map(|session| {
                            (
                                session.id.clone(),
                                session.name.clone(),
                                session.attention(),
                            )
                        })
                        .collect();
                    (sessions, claude.history.clone(), claude.projects.clone())
                },
                {
                    let rebuild = rebuild.clone();
                    move |_| rebuild()
                },
            ),
            services.config.select(
                |config| {
                    (
                        config.quick_search.web_search.clone(),
                        config.claude.enabled,
                    )
                },
                move |_| rebuild(),
            ),
            services.menus.select(|menus| menus.search().is_some(), {
                let view = Rc::downgrade(self);
                move |_| {
                    if let Some(view) = view.upgrade() {
                        view.yield_keyboard();
                    }
                }
            }),
            services.modals.select(Modals::any, {
                let view = Rc::downgrade(self);
                move |_| {
                    if let Some(view) = view.upgrade() {
                        view.yield_keyboard();
                    }
                }
            }),
        ];
        self.subscriptions.replace(subscriptions);
    }

    /// Puts `query` in the entry, unless it is there already.
    fn show_query(&self, query: &str) {
        if self.text.text().as_str() != query {
            self.setting.set(true);
            self.text.set_text(query);
            self.text.set_position(-1);
            self.setting.set(false);
        }
        self.clear.set_visible(!query.is_empty());
    }

    /// Builds the results again once the main loop comes round: several
    /// things change at once when a search is answered.
    fn queue_rebuild(self: &Rc<Self>) {
        if self.pending.replace(true) {
            return;
        }
        glib::idle_add_local_once({
            let view = Rc::downgrade(self);
            move || {
                if let Some(view) = view.upgrade() {
                    view.rebuild_if_pending();
                }
            }
        });
    }

    fn rebuild_if_pending(self: &Rc<Self>) {
        if self.pending.get() {
            self.rebuild();
        }
    }

    /// Opens one of the quick search's menus under `button`. The stage
    /// shows it, over this surface and on the same output.
    fn open_menu(&self, kind: SearchMenuKind, button: &gtk::Widget, keyboard: bool) {
        let Some(bounds) = button.compute_bounds(&self.window) else {
            return;
        };
        self.tips.hide();
        // Both surfaces cover the output from its corner: a place on this
        // one is the same place on the stage. Whole pixels outward.
        let (x, y) = (bounds.x().floor(), bounds.y().floor());
        let source = Rect {
            x: x as i32,
            y: y as i32,
            width: (bounds.x() + bounds.width() - x).ceil() as i32,
            height: (bounds.y() + bounds.height() - y).ceil() as i32,
        };
        let menu = SearchMenu {
            kind,
            source,
            keyboard,
        };
        self.services
            .menus
            .update(|menus| menus.open_search(menu, self.output.as_deref()));
    }

    /// Lets go of the keyboard while a menu of the quick search's or a
    /// dialog is open, and takes it back as the last of them closes. Of two
    /// exclusive surfaces on one layer niri gives the keyboard to the one
    /// that has had it longer (docs/DECISIONS.md, "Quick search: a menu
    /// over another exclusive surface").
    fn yield_keyboard(&self) {
        if self.closed.get() {
            return;
        }
        let menu_open = self.services.menus.with(|menus| menus.search().is_some());
        if menu_open || self.services.modals.with(Modals::any) {
            self.window.set_keyboard_mode(KeyboardMode::None);
        } else {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
            self.text.grab_focus_without_selecting();
        }
    }

    /// Fades the card out and takes the surface away. It lets go of the
    /// keyboard and the pointer at once: what is typed while it fades is
    /// for what is under it.
    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.subscriptions.take();
        self.tips.hide();
        self.window.set_keyboard_mode(KeyboardMode::None);
        if let Some(surface) = self.window.surface() {
            layer::set_input_region(&surface, &cairo::Region::create());
        }
        let window = self.window.clone();
        self.card
            .fade_out(Place::Fill, FADE, move || window.destroy());
    }
}

struct Inner {
    app: adw::Application,
    services: Rc<Services>,
    /// The card, and the monitor it is on.
    shown: RefCell<Option<(gdk::Monitor, Rc<View>)>>,
}

impl Inner {
    /// Opens the card on `output`, moves it there, or with `None` closes it.
    fn show(&self, output: Option<&str>) {
        let here = self
            .shown
            .borrow()
            .as_ref()
            .and_then(|(monitor, _)| monitor.connector());
        if output.is_some() && here.as_deref() == output {
            return;
        }
        if let Some((_, view)) = self.shown.take() {
            view.close();
        }
        let Some(output) = output else { return };
        match monitors::named_or_first(Some(output)) {
            Some(monitor) => {
                let view = View::open(&self.app, &monitor, &self.services);
                self.shown.replace(Some((monitor, view)));
            }
            None => quick_search::close(&self.services),
        }
    }

    /// An output went away: the card on it closes.
    fn outputs_changed(&self) {
        let gone = self
            .shown
            .borrow()
            .as_ref()
            .is_some_and(|(monitor, _)| !monitors::present().contains(monitor));
        if gone {
            quick_search::close(&self.services);
        }
    }
}

/// Shows the quick search while its state says it is open. Dropping it
/// stops that.
pub struct Host {
    _subscription: Subscription,
    _watch: monitors::Watch,
}

pub fn host(app: &adw::Application, services: &Rc<Services>) -> Host {
    let inner = Rc::new(Inner {
        app: app.clone(),
        services: Rc::clone(services),
        shown: RefCell::new(None),
    });
    let subscription = services.quick_search.select(|state| state.output.clone(), {
        let inner = Rc::clone(&inner);
        move |output: &Option<String>| inner.show(output.as_deref())
    });
    let watch = monitors::watch(move || inner.outputs_changed());
    Host {
        _subscription: subscription,
        _watch: watch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_is_narrower_on_a_narrow_output_and_its_results_end_above_the_bottom() {
        assert_eq!(geometry(1920, 1080), (640, 216, 656));
        let (width, top, most) = geometry(600, 800);
        assert_eq!((width, top), (552, 160));
        assert!(top + BAR_HEIGHT + most <= 800 * 9 / 10);
        // A tiny output still gets some results.
        assert_eq!(geometry(320, 300).2, MIN_RESULTS_HEIGHT);
    }

    #[test]
    fn six_tiles_fit_the_card() {
        assert_eq!(app_columns(640), 6);
        assert_eq!(app_columns(552), 5);
        assert_eq!(app_columns(10), 1);
    }
}
