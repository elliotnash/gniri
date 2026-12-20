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

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gniri_core::{Subscription, tr};
use gniri_services::claude::{self, Attention};
use gniri_services::{apps, search};
use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib, pango};
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};

use crate::dialogs::Modals;
use crate::menus::{SearchMenu, SearchMenuKind};
use crate::monitors;
use crate::overview::icon as app_icon;
use crate::overview::search_results::highlight;
use crate::quick_search::actions::Action;
use crate::quick_search::results::{self, Block, ShowAll, Sources, Status, Step, Target};
use crate::quick_search::{self, Section, section_name};
use crate::search_keys::{self, Along, Numbers, Taker};
use crate::services::Services;
use crate::style::pixels;
use crate::surfaces::layer::{self, Anchor, Zone};
use crate::surfaces::tips::Tips;
use crate::widgets::boxpointer::Rect;
use crate::widgets::frosted::{self, Frosted, Place};
use crate::widgets::keyed::Keyed;
use crate::widgets::picture;
use crate::widgets::scroll_fade::{Curve, ScrollFade};
use crate::widgets::set_class;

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
const APP_ICON_SIZE: i32 = 64;
/// A result's picture, and the symbolic icon in a round badge instead.
const ROW_ICON_SIZE: i32 = 32;
const SYMBOL_SIZE: i32 = 16;
/// `.quick-search-card-button { min-width }`, and its card's padding.
const CARD_BUTTON_SIZE: i32 = 36;
const CARD_BUTTON_MARGIN: i32 = 14;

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

fn label(text: &str, class: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .css_classes([class])
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        // The card's width decides, not the text's.
        .max_width_chars(1)
        .hexpand(true)
        .build()
}

/// A symbolic icon in a round badge: the image is the badge, and draws
/// its icon in its middle.
fn symbol(name: &str) -> gtk::Widget {
    gtk::Image::builder()
        .icon_name(name)
        .pixel_size(SYMBOL_SIZE)
        .css_classes(["quick-search-symbol"])
        .valign(gtk::Align::Center)
        .build()
        .upcast()
}

/// What a row shows. A row that goes on showing the same is kept, and with it
/// a press on it that is not let go yet.
#[derive(Clone, Debug, PartialEq)]
struct Look {
    icon: Icon,
    title: String,
    /// In markup.
    description: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Icon {
    App(Option<String>),
    Symbol(&'static str),
    /// As `gio::Icon` writes it.
    File(Option<String>),
    Provider(Option<search::Image>),
}

impl Icon {
    fn widget(&self) -> gtk::Widget {
        match self {
            Self::App(icon) => {
                let image = app_icon::image(ROW_ICON_SIZE);
                picture::show_app(&image, icon.as_deref());
                image.upcast()
            }
            Self::Symbol(name) => symbol(name),
            Self::File(icon) => {
                let image = app_icon::image(ROW_ICON_SIZE);
                match icon.as_deref().map(gio::Icon::for_string) {
                    Some(Ok(icon)) => image.set_from_gicon(&icon),
                    _ => image.set_icon_name(Some("text-x-generic")),
                }
                image.upcast()
            }
            // A symbolic icon goes in a badge.
            Self::Provider(icon) => {
                let image = app_icon::image(ROW_ICON_SIZE);
                if picture::show(&image, icon.as_ref(), picture::UNKNOWN_APP) {
                    image.set_pixel_size(SYMBOL_SIZE);
                    image.add_css_class("quick-search-symbol");
                }
                image.upcast()
            }
        }
    }
}

/// A line of a list, or a card.
fn row(look: &Look, classes: &[&str]) -> gtk::Button {
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();
    text.append(&label(&look.title, "quick-search-title"));
    if let Some(markup) = &look.description {
        let line = label("", "quick-search-description");
        line.set_markup(markup);
        text.append(&line);
    }
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&look.icon.widget());
    content.append(&text);
    gtk::Button::builder()
        .css_classes(classes)
        .child(&content)
        .focusable(false)
        .build()
}

/// A block of results as far as it shows. One that goes on showing the same
/// is kept; a section is kept line by line.
#[derive(Clone, Debug, PartialEq)]
enum Part {
    /// Each application's id, name and icon.
    Apps(Vec<(String, String, Option<String>)>),
    Calculation {
        target: Target,
        expression: String,
        answer: String,
    },
    Action(Action),
    Section(Section),
    Status(Status),
    /// What its row says.
    Web(String),
}

/// A block of results on the card.
#[derive(Clone)]
struct Shown {
    widget: gtk::Widget,
    /// What the keys go through in it, but for a section's.
    targets: Rc<[(Target, gtk::Widget)]>,
    lines: Option<Rc<Keyed<Line, Drawn>>>,
}

impl AsRef<gtk::Widget> for Shown {
    fn as_ref(&self) -> &gtk::Widget {
        &self.widget
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Line {
    Header {
        title: String,
        show_all: ShowAll,
        menu: bool,
    },
    Row(Target, Look),
}

/// A line of a section, with its header's menu.
#[derive(Clone)]
struct Drawn {
    widget: gtk::Widget,
    menu: Option<gtk::Button>,
}

impl AsRef<gtk::Widget> for Drawn {
    fn as_ref(&self) -> &gtk::Widget {
        &self.widget
    }
}

/// What the keys go through and the sections' headers, as they are shown.
#[derive(Default)]
struct Found {
    targets: Vec<(Target, gtk::Widget)>,
    headers: Vec<(Section, ShowAll, Option<gtk::Button>)>,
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

    fn rebuild(self: &Rc<Self>) {
        self.pending.set(false);
        if self.closed.get() {
            return;
        }
        let (query, filter) = self
            .services
            .quick_search
            .with(|state| (state.query.clone(), state.filter.clone()));
        let (blocks, sections) = with_sources(&self.services, |sources| {
            results::blocks(sources, &query, filter.as_ref(), self.columns)
        });
        let without_results = |block: &Block| matches!(block, Block::Status(_));
        self.without_results.set(blocks.iter().any(without_results));
        self.build_filters(sections, filter.as_ref());

        let terms: Vec<String> = query.split_whitespace().map(str::to_owned).collect();
        let parts: Vec<(Part, &Block)> = blocks
            .iter()
            .map(|block| (self.part(block, &query), block))
            .collect();
        let found = RefCell::new(Found::default());
        self.parts.show(
            &parts,
            |(part, _)| part.clone(),
            |(part, _)| self.build(part),
            |shown, (_, block)| match (&shown.lines, block) {
                (
                    Some(lines),
                    Block::Section {
                        section,
                        show_all,
                        rows,
                    },
                ) => self.show_lines(lines, section, *show_all, rows, &terms, &found),
                _ => found
                    .borrow_mut()
                    .targets
                    .extend(shown.targets.iter().cloned()),
            },
        );
        if !blocks
            .iter()
            .any(|block| matches!(block, Block::Apps { .. }))
        {
            self.numbers.clear();
        }
        let found = found.into_inner();
        self.headers.replace(found.headers);
        self.scroll.set_visible(!blocks.is_empty());
        self.targets.replace(found.targets);
        // Results that come for the same search leave the scroll alone, but
        // for what the keys are on.
        let built_for = Some((query, filter));
        let fresh = *self.built_for.borrow() != built_for;
        self.built_for.replace(built_for);
        match self.mark() {
            _ if fresh => self.scroll.vadjustment().set_value(0.0),
            Some((index, true)) => self.reveal(index),
            _ => {}
        }
    }

    /// The filters: one a section that found something, while there is
    /// more than one of them or one is chosen.
    fn build_filters(self: &Rc<Self>, mut sections: Vec<Section>, filter: Option<&Section>) {
        while let Some(child) = self.filters.first_child() {
            self.filters.remove(&child);
        }
        if let Some(filter) = filter
            && !sections.contains(filter)
        {
            sections.push(filter.clone());
        }
        self.filters
            .set_visible(sections.len() > 1 || filter.is_some());
        for section in sections {
            let button = gtk::Button::builder()
                .css_classes(["quick-search-filter"])
                .label(section_name(&self.services, &section))
                .focusable(false)
                .build();
            set_class(&button, "selected", filter == Some(&section));
            button.connect_clicked({
                let services = Rc::clone(&self.services);
                move |_| {
                    services.quick_search.update(|state| {
                        let chosen = state.filter.as_ref() == Some(&section);
                        state.set_filter((!chosen).then(|| section.clone()));
                    });
                }
            });
            self.filters.append(&button);
        }
    }

    /// Runs `target` on a click, or with `second` its second action.
    fn on_click(&self, button: &gtk::Button, target: Target, second: bool) {
        let services = Rc::clone(&self.services);
        button.connect_clicked(move |_| quick_search::activate(&services, &target, second));
    }

    fn part(&self, block: &Block, query: &str) -> Part {
        match block {
            Block::Apps { apps, .. } => Part::Apps(self.services.apps.state.with(|state| {
                apps.iter()
                    .map(|id| match state.app(id) {
                        Some(app) => (id.clone(), app.name.clone(), app.icon.clone()),
                        None => (id.clone(), id.clone(), None),
                    })
                    .collect()
            })),
            Block::Calculation { provider, result } => Part::Calculation {
                target: Target::Calculation {
                    provider: provider.clone(),
                    result: result.id.clone(),
                },
                expression: format!("{} =", result.name),
                answer: result
                    .description
                    .as_deref()
                    .map(|line| line.trim().trim_start_matches('=').trim())
                    .filter(|line| !line.is_empty())
                    .or(result.clipboard_text.as_deref())
                    .unwrap_or_default()
                    .to_owned(),
            },
            Block::Action(action) => Part::Action(*action),
            Block::Section { section, .. } => Part::Section(section.clone()),
            Block::Status(status) => Part::Status(*status),
            Block::Web => Part::Web(format!("Search the web for “{}”", query.trim())),
        }
    }

    fn build(self: &Rc<Self>, part: &Part) -> Shown {
        let shown = |widget: &gtk::Widget, targets: Vec<(Target, gtk::Widget)>| Shown {
            widget: widget.clone(),
            targets: targets.into(),
            lines: None,
        };
        match part {
            Part::Apps(apps) => {
                let grid = gtk::Grid::builder()
                    .css_classes(["quick-search-apps"])
                    .column_spacing(APP_SPACING)
                    .row_spacing(APP_SPACING)
                    .halign(gtk::Align::Center)
                    .build();
                self.numbers.clear();
                let mut targets = Vec::new();
                for (index, (id, name, icon)) in apps.iter().enumerate() {
                    let tile = self.app_tile(id, name, icon.as_deref());
                    let (column, line) = (index % self.columns, index / self.columns);
                    // At most a few hundred: they fit an i32.
                    grid.attach(&tile, column as i32, line as i32, 1, 1);
                    targets.push((Target::App(id.clone()), tile.upcast()));
                }
                shown(grid.upcast_ref(), targets)
            }
            Part::Calculation {
                target,
                expression,
                answer,
            } => {
                let text = gtk::Box::builder()
                    .orientation(gtk::Orientation::Vertical)
                    .hexpand(true)
                    .build();
                let expression = label(expression, "quick-search-expression");
                let answer = label(answer, "quick-search-answer");
                for line in [&expression, &answer] {
                    line.set_xalign(0.5);
                    text.append(line);
                }
                let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                let room = || gtk::Box::builder().width_request(CARD_BUTTON_SIZE).build();
                // On both sides, so the answer is in the middle.
                content.append(&room());
                content.append(&text);
                content.append(&room());
                let card = gtk::Button::builder()
                    .css_classes(["quick-search-card", "quick-search-calculation"])
                    .child(&content)
                    .focusable(false)
                    .build();
                self.on_click(&card, target.clone(), false);
                let open = gtk::Button::builder()
                    .css_classes(["quick-search-card-button"])
                    .icon_name("accessories-calculator-symbolic")
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::Center)
                    .margin_end(CARD_BUTTON_MARGIN)
                    .focusable(false)
                    .build();
                self.tips.name(&open, "Open in Calculator");
                self.on_click(&open, target.clone(), true);
                // Not inside the card: a GTK button takes the clicks on any
                // button it holds.
                let overlay = gtk::Overlay::builder().child(&card).build();
                overlay.add_overlay(&open);
                shown(overlay.upcast_ref(), vec![(target.clone(), card.upcast())])
            }
            Part::Action(action) => {
                let look = Look {
                    icon: Icon::Symbol(action.icon()),
                    title: action.name(),
                    description: None,
                };
                let card = row(&look, &["quick-search-card", "quick-search-action"]);
                self.on_click(&card, Target::Action(*action), false);
                shown(
                    card.upcast_ref(),
                    vec![(Target::Action(*action), card.clone().upcast())],
                )
            }
            Part::Section(_) => {
                let widget = gtk::Box::builder()
                    .css_classes(["quick-search-section"])
                    .orientation(gtk::Orientation::Vertical)
                    .build();
                Shown {
                    lines: Some(Rc::new(Keyed::new(&widget))),
                    ..shown(widget.upcast_ref(), Vec::new())
                }
            }
            Part::Status(status) => {
                let text = match status {
                    Status::Searching => tr("Searching"),
                    Status::NoResults => tr("No results"),
                };
                let status = label(&text, "quick-search-status");
                status.set_xalign(0.5);
                shown(status.upcast_ref(), Vec::new())
            }
            Part::Web(title) => {
                let look = Look {
                    icon: Icon::Symbol("web-browser-symbolic"),
                    title: title.clone(),
                    description: None,
                };
                let card = row(&look, &["quick-search-card", "quick-search-web"]);
                self.on_click(&card, Target::Web, false);
                shown(
                    card.upcast_ref(),
                    vec![(Target::Web, card.clone().upcast())],
                )
            }
        }
    }

    fn app_tile(&self, id: &str, name: &str, icon: Option<&str>) -> gtk::Button {
        let image = app_icon::image(APP_ICON_SIZE);
        picture::show_app(&image, icon);
        let name_label = label(name, "quick-search-app-name");
        name_label.set_xalign(0.5);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        content.append(&image);
        content.append(&name_label);
        let overlay = gtk::Overlay::builder().child(&content).build();
        if let Some(number) = self.numbers.next() {
            overlay.add_overlay(&number);
        }
        let tile = gtk::Button::builder()
            .css_classes(["quick-search-app"])
            .child(&overlay)
            .width_request(APP_TILE_WIDTH)
            .focusable(false)
            .build();
        tile.update_property(&[gtk::accessible::Property::Label(name)]);
        self.on_click(&tile, Target::App(id.to_owned()), false);
        tile
    }

    fn show_lines(
        self: &Rc<Self>,
        lines: &Keyed<Line, Drawn>,
        section: &Section,
        show_all: ShowAll,
        rows: &[Target],
        terms: &[String],
        found: &RefCell<Found>,
    ) {
        let header = Line::Header {
            title: section_name(&self.services, section),
            show_all,
            menu: self.has_menu(section),
        };
        let items: Vec<Line> =
            std::iter::once(header)
                .chain(rows.iter().filter_map(|target| {
                    Some(Line::Row(target.clone(), self.look(target, terms)?))
                }))
                .collect();
        lines.show(
            &items,
            Line::clone,
            |line| self.draw(section, line),
            |drawn, line| {
                let mut found = found.borrow_mut();
                let target = match line {
                    Line::Header { show_all, .. } => {
                        found
                            .headers
                            .push((section.clone(), *show_all, drawn.menu.clone()));
                        Target::Header(section.clone())
                    }
                    Line::Row(target, _) => target.clone(),
                };
                found.targets.push((target, drawn.widget.clone()));
            },
        );
    }

    /// A provider's section has a menu: its application, and hiding it.
    /// Files has a path that was typed even if it is no provider.
    fn has_menu(&self, section: &Section) -> bool {
        let Section::Provider(id) = section else {
            return false;
        };
        self.services
            .search
            .state
            .with(|search| search.providers.iter().any(|provider| provider.id == *id))
    }

    fn draw(self: &Rc<Self>, section: &Section, line: &Line) -> Drawn {
        match line {
            Line::Header {
                title,
                show_all,
                menu,
            } => self.draw_header(section, title, *show_all, *menu),
            Line::Row(target, look) => {
                let row = row(look, &["quick-search-row"]);
                self.on_click(&row, target.clone(), false);
                Drawn {
                    widget: row.upcast(),
                    menu: None,
                }
            }
        }
    }

    fn draw_header(
        self: &Rc<Self>,
        section: &Section,
        title: &str,
        show_all: ShowAll,
        menu: bool,
    ) -> Drawn {
        let header = gtk::Box::builder()
            .css_classes(["quick-search-section-header"])
            .build();
        header.append(&label(title, "quick-search-section-title"));
        let toggle = match show_all {
            ShowAll::None => None,
            ShowAll::Show => Some("Show All"),
            ShowAll::Hide => Some("Hide All"),
        };
        if let Some(text) = toggle {
            let button = gtk::Button::builder()
                .css_classes(["quick-search-show-all"])
                .label(text)
                .valign(gtk::Align::Center)
                .focusable(false)
                .build();
            self.on_click(&button, Target::Header(section.clone()), false);
            header.append(&button);
        }
        let menu = match section {
            Section::Provider(provider) if menu => {
                let menu = gtk::Button::builder()
                    .css_classes(["quick-search-section-menu"])
                    .icon_name("view-more-symbolic")
                    .valign(gtk::Align::Center)
                    .focusable(false)
                    .build();
                self.tips.name(&menu, "More options");
                menu.connect_clicked({
                    let (view, provider) = (Rc::downgrade(self), provider.clone());
                    move |menu| {
                        if let Some(view) = view.upgrade() {
                            let kind = SearchMenuKind::Section(provider.clone());
                            view.open_menu(kind, menu.upcast_ref(), false);
                        }
                    }
                });
                header.append(&menu);
                Some(menu)
            }
            _ => None,
        };
        Drawn {
            widget: header.upcast(),
            menu,
        }
    }

    /// What a line of a section shows: a window, a path's file or folder,
    /// or a provider's result.
    fn look(&self, target: &Target, terms: &[String]) -> Option<Look> {
        match target {
            Target::Window(id) => {
                let window = self
                    .services
                    .niri
                    .with(|niri| niri.windows.iter().find(|window| window.id == *id).cloned())?;
                let app = self
                    .services
                    .apps
                    .state
                    .with(|apps| apps.app_of_window(&window).cloned());
                let icon = Icon::App(app.as_ref().and_then(|app| app.icon.clone()));
                let app_name = app
                    .map(|app| app.name)
                    .or(window.app_id.clone())
                    .unwrap_or_default();
                Some(Look {
                    icon,
                    title: window.title.clone().unwrap_or_else(|| app_name.clone()),
                    description: Some(highlight(&app_name, terms)),
                })
            }
            Target::Session(id) => {
                let session = self
                    .services
                    .claude
                    .state
                    .with(|state| state.session(id).cloned())?;
                let now = self.services.unix_now();
                let what = match session.attention() {
                    Attention::Waiting => session
                        .waiting_for
                        .clone()
                        .unwrap_or_else(|| "waiting".to_owned()),
                    Attention::Finished => "finished".to_owned(),
                    Attention::None if session.status == claude::Status::Working => {
                        "working".to_owned()
                    }
                    Attention::None => crate::claude::menu::age(session.since, now),
                };
                Some(Look {
                    icon: Icon::Symbol("claude-symbolic"),
                    title: session.name.clone(),
                    description: Some(format!(
                        "{} · {}",
                        highlight(&session.folder(), terms),
                        glib::markup_escape_text(&what)
                    )),
                })
            }
            Target::Resume(id) => {
                let past = self
                    .services
                    .claude
                    .state
                    .with(|state| state.history.iter().find(|past| past.id == *id).cloned())?;
                let now = self.services.unix_now();
                Some(Look {
                    icon: Icon::Symbol("document-open-recent-symbolic"),
                    title: past.title.clone(),
                    description: Some(format!(
                        "Resume · {} · {}",
                        highlight(&claude::folder_name(&past.cwd), terms),
                        crate::claude::menu::age(past.modified * 1000, now)
                    )),
                })
            }
            Target::NewSession { project, prompt } => Some(Look {
                icon: Icon::Symbol("list-add-symbolic"),
                title: format!("New Session in {}", claude::folder_name(project)),
                description: Some(glib::markup_escape_text(prompt).into()),
            }),
            Target::Place(place) => Some(Look {
                icon: Icon::File(place.icon.clone()),
                title: place.name(),
                description: place
                    .description()
                    .map(|text| glib::markup_escape_text(&text).into()),
            }),
            Target::Result { provider, result } => {
                let item = self.services.search.state.with(|search| {
                    search
                        .providers
                        .iter()
                        .find(|other| other.id == *provider)?
                        .results
                        .iter()
                        .find(|other| other.id == *result)
                        .cloned()
                })?;
                // Only the first line of a description, with the terms in
                // bold, as the overview has it.
                let description = item
                    .description
                    .as_deref()
                    .and_then(|description| description.lines().next())
                    .filter(|line| !line.is_empty())
                    .map(|line| highlight(line, terms));
                Some(Look {
                    icon: Icon::Provider(item.icon.clone()),
                    title: item.name.clone(),
                    description,
                })
            }
            _ => None,
        }
    }

    /// Marks what the keys moved to, and keeps it in sight. The first is
    /// shown with what is above it.
    fn select(&self) {
        match self.mark() {
            Some((index, true)) => self.reveal(index),
            _ => self.scroll.vadjustment().set_value(0.0),
        }
    }

    /// Marks what Enter would take, and says where it is and whether it is
    /// other than the first.
    fn mark(&self) -> Option<(usize, bool)> {
        let selected = self
            .services
            .quick_search
            .with(|state| state.selected.clone());
        let targets = self.targets.borrow();
        let only: Vec<Target> = targets.iter().map(|(target, _)| target.clone()).collect();
        let chosen = results::chosen(&only, selected.as_ref());
        for (index, (_, widget)) in targets.iter().enumerate() {
            set_class(widget, "selected", chosen == Some(index));
        }
        chosen.map(|index| (index, chosen != results::first(&only)))
    }

    fn reveal(&self, index: usize) {
        if let Some((_, widget)) = self.targets.borrow().get(index) {
            self.fade.reveal(widget, false);
        }
    }

    /// Opens the application number `index`, as Enter on it does. One that
    /// is not there is no reason to do anything else.
    fn open_app(&self, index: usize) -> glib::Propagation {
        let target = self
            .targets
            .borrow()
            .get(index)
            .map(|(target, _)| target.clone());
        if let Some(target @ Target::App(_)) = target {
            quick_search::activate(&self.services, &target, false);
        }
        glib::Propagation::Stop
    }

    fn key(self: &Rc<Self>, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        let ctrl = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        let targets: Vec<Target> = self
            .targets
            .borrow()
            .iter()
            .map(|(target, _)| target.clone())
            .collect();
        let selected = self
            .services
            .quick_search
            .with(|state| state.selected.clone());
        let chosen = results::chosen(&targets, selected.as_ref());
        let go = |step: Step| {
            let at = selected
                .as_ref()
                .and_then(|selected| targets.iter().position(|target| target == selected));
            let next = results::step(&targets, self.columns, at, step);
            self.services
                .quick_search
                .update(|state| state.selected = next.map(|index| targets[index].clone()));
            glib::Propagation::Stop
        };
        // Left and Right are the text's and the applications', which go on
        // where it ends. Under the applications they are the text's.
        let app = chosen.filter(|index| matches!(targets[*index], Target::App(_)));
        let rtl = self.results.direction() == gtk::TextDirection::Rtl;
        let at_end = search_keys::at_end(&self.text);
        match search_keys::taker(key, modifiers, app, at_end, rtl) {
            Some(Taker::Apps(Along::Back)) => return go(Step::Back),
            Some(Taker::Apps(Along::Forward)) => return go(Step::Forward),
            Some(Taker::Text) => {
                self.services
                    .quick_search
                    .update(|state| state.selected = None);
                return glib::Propagation::Proceed;
            }
            None => {}
        }
        match key {
            gdk::Key::Escape => {
                let went_back = Cell::new(false);
                self.services
                    .quick_search
                    .update(|state| went_back.set(state.back()));
                if !went_back.get() {
                    quick_search::close(&self.services);
                }
                glib::Propagation::Stop
            }
            gdk::Key::Up | gdk::Key::KP_Up => go(if ctrl {
                Step::PreviousSection
            } else {
                Step::Up
            }),
            gdk::Key::Down | gdk::Key::KP_Down => {
                go(if ctrl { Step::NextSection } else { Step::Down })
            }
            gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::ISO_Enter => {
                let Some(target) = chosen.map(|index| &targets[index]) else {
                    return glib::Propagation::Stop;
                };
                // A header shows all of its section, or all sections again;
                // one that cannot opens its menu.
                let header = match target {
                    Target::Header(section) => self.header(section),
                    _ => None,
                };
                match (target, header) {
                    (Target::Header(section), Some((ShowAll::None, Some(menu)))) => {
                        self.open_section_menu(section, &menu);
                    }
                    (Target::Header(_), Some((ShowAll::None, None)) | None) => {}
                    (target, _) => quick_search::activate(&self.services, target, ctrl),
                }
                glib::Propagation::Stop
            }
            // The menu of the section the keys are in.
            gdk::Key::Menu | gdk::Key::F10
                if key == gdk::Key::Menu || modifiers.contains(gdk::ModifierType::SHIFT_MASK) =>
            {
                let section = chosen.and_then(|index| results::section_of(&targets, index));
                if let Some(section) = section
                    && let Some((_, Some(menu))) = self.header(&section)
                {
                    self.open_section_menu(&section, &menu);
                }
                glib::Propagation::Stop
            }
            gdk::Key::Tab | gdk::Key::ISO_Left_Tab => {
                let forward =
                    key == gdk::Key::Tab && !modifiers.contains(gdk::ModifierType::SHIFT_MASK);
                let query = self.services.quick_search.with(|state| state.query.clone());
                let sections =
                    with_sources(&self.services, |sources| results::sections(sources, &query));
                self.services.quick_search.update(|state| {
                    let next = results::next_filter(&sections, state.filter.as_ref(), forward);
                    state.set_filter(next);
                });
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    /// What a section's header has: a way to show all, and a menu.
    fn header(&self, section: &Section) -> Option<(ShowAll, Option<gtk::Button>)> {
        self.headers
            .borrow()
            .iter()
            .find(|(other, _, _)| other == section)
            .map(|(_, show_all, menu)| (*show_all, menu.clone()))
    }

    /// Opens a section's menu from the keyboard, which goes to its first
    /// item.
    fn open_section_menu(&self, section: &Section, button: &gtk::Button) {
        if let Section::Provider(provider) = section {
            self.open_menu(
                SearchMenuKind::Section(provider.clone()),
                button.upcast_ref(),
                true,
            );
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
