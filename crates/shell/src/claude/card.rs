// SPDX-License-Identifier: GPL-3.0-or-later

//! The card Claude Code's questions, plans and permission prompts pop up
//! on, under the Claude indicator of the output the user is looking at:
//! one ask at a time, oldest first. It takes the keyboard only when asked
//! to, by Super+G or a click on what needs typing, so it never takes keys
//! meant for a window.
//!
//! ```text
//! window.gniri-claude-card-window                   gniri-claude-card
//!   box.claude-card-area                              room for the shadow
//!     GniriFrosted.popup-menu-content.claude-card(.open)
//!       box.claude-card-header
//!         image.claude-card-icon
//!         box > label.claude-card-title, label.claude-card-subtitle
//!         label.claude-card-count                       "1 of 3"
//!         button.claude-card-button.claude-card-(next|terminal|close)
//!       stack
//!         box.claude-card-body                          one per ask
//!           label.claude-card-header-chip
//!           label.claude-card-question
//!           scrolledwindow > label.claude-card-detail(.plan|.command)
//!           box.claude-card-options
//!             button.claude-card-option(.checked)
//!               label.claude-card-key
//!               box > label.claude-card-option-label,
//!                     label.claude-card-option-description
//!           revealer > box.st-entry.claude-card-entry > text
//!           box.claude-card-footer
//!             box.claude-card-steps > box.claude-card-step(.done|.current)
//!             button.claude-card-send
//! ```

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::claude::{Answer, Ask, AskKind, Command, Question, Session, State};
use gtk::{cairo, gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use super::menu::AGES;
use super::window;
use crate::dialogs::Modals;
use crate::outputs::{ClaudeSpot, Outputs};
use crate::services::Services;
use crate::style::pixels;
use crate::surfaces::layer::{self, Anchor, Zone};
use crate::timer::Timer;
use crate::widgets::frosted::{self, Frosted, Place};
use crate::widgets::set_class;

/// As long as a notification banner's.
pub(super) const ANIMATION_TIME: Duration = Duration::from_millis(200);
/// The widest the card gets.
pub(super) const MAX_WIDTH: i32 = 440;
/// How tall a plan or a command gets before it scrolls.
const DETAIL_HEIGHT: i32 = 240;
/// How often the indicator is looked for while the bar has not placed it,
/// and how many times.
const LAID_OUT: Duration = Duration::from_millis(100);
const TRIES: usize = 20;

/// What the card is doing, which the rest of the shell can change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Card {
    /// The ask on the card, if it shows.
    pub shown: Option<u64>,
    /// The card has the keyboard, when nothing else needs it.
    pub engaged: bool,
    /// Asks that do not pop up by themselves: put away, or asked while
    /// their session's terminal had the focus.
    pub quiet: BTreeSet<u64>,
}

/// Gives the card the keyboard, if it shows and has not got it: what
/// Super+G does first.
pub fn engage(services: &Services) -> bool {
    let showing = services
        .claude_card
        .with(|card| card.shown.is_some() && !card.engaged);
    if showing {
        services.claude_card.update(|card| card.engaged = true);
    }
    showing
}

pub fn show(services: &Services, ask: u64) {
    services.claude_card.update(|card| {
        card.quiet.remove(&ask);
        card.shown = Some(ask);
    });
}

/// The asks there are, oldest first, each with its session.
fn asks(state: &State) -> Vec<(Session, Ask)> {
    state
        .asks()
        .into_iter()
        .map(|(session, ask)| (session.clone(), ask.clone()))
        .collect()
}

/// The card as it should be once `state` has these asks: what is new is
/// quiet if its terminal has the focus (`focused`), what is gone is
/// forgotten, and the oldest ask that may pop shows if nothing does.
fn settle(
    card: &Card,
    state: &State,
    known: &HashSet<u64>,
    focused: impl Fn(&Session) -> bool,
) -> Card {
    let asks = state.asks();
    let mut card = card.clone();
    for (session, ask) in &asks {
        if !known.contains(&ask.id) && focused(session) {
            card.quiet.insert(ask.id);
        }
    }
    card.quiet
        .retain(|id| asks.iter().any(|(_, ask)| ask.id == *id));
    if card
        .shown
        .is_none_or(|id| !asks.iter().any(|(_, ask)| ask.id == id))
    {
        card.shown = asks
            .iter()
            .find(|(_, ask)| !card.quiet.contains(&ask.id))
            .map(|(_, ask)| ask.id);
    }
    if card.shown.is_none() {
        card.engaged = false;
    }
    card
}

/// The card's surface while it shows.
struct Surface {
    window: gtk::ApplicationWindow,
    frosted: Frosted,
    stack: gtk::Stack,
    title: gtk::Label,
    subtitle: gtk::Label,
    count: gtk::Label,
    next: gtk::Button,
    output: Option<String>,
    /// Where the surface's corner is on its output.
    corner: (i32, i32),
    view: RefCell<Rc<View>>,
    /// The key that was pressed last, until it is let go.
    held: Cell<Option<gdk::Key>>,
}

struct Inner {
    app: adw::Application,
    services: Rc<Services>,
    outputs: std::rc::Weak<Outputs>,
    /// Every ask seen so far, to tell the new ones.
    known: RefCell<HashSet<u64>>,
    /// The window that last had the focus, with its title. A surface such as
    /// the card takes it away from every window for a while, and gives it back.
    focused: RefCell<Option<(u64, Option<String>)>>,
    surface: RefCell<Option<Rc<Surface>>>,
    /// The card while a menu covers it, to show again after that.
    covered: RefCell<Option<Rc<Surface>>>,
    ages: Timer,
    laid_out: Timer,
}

/// Shows the card while there is something on it. Dropping it stops that.
pub struct Cards {
    _inner: Rc<Inner>,
    _subscriptions: Vec<Subscription>,
}

pub fn start(app: &adw::Application, services: &Rc<Services>, outputs: &Rc<Outputs>) -> Cards {
    frosted::prepare();
    let inner = Rc::new(Inner {
        app: app.clone(),
        services: Rc::clone(services),
        outputs: Rc::downgrade(outputs),
        known: RefCell::default(),
        focused: RefCell::default(),
        surface: RefCell::default(),
        covered: RefCell::default(),
        ages: Timer::default(),
        laid_out: Timer::default(),
    });
    let weak = || {
        let inner = Rc::downgrade(&inner);
        move || inner.upgrade()
    };
    let subscriptions = vec![
        services.claude.state.subscribe({
            let inner = weak();
            move |_| {
                if let Some(inner) = inner() {
                    inner.settle();
                }
            }
        }),
        services.niri.select(
            |niri| {
                niri.windows
                    .iter()
                    .find(|window| window.focused)
                    .map(|window| (window.id, window::name(window)))
            },
            {
                let inner = weak();
                move |focused: &Option<(u64, Option<String>)>| {
                    if let Some(inner) = inner()
                        && focused.is_some()
                        && inner.focused.replace(focused.clone()) != *focused
                    {
                        inner.leave_for_terminal();
                    }
                }
            },
        ),
        services.screens.subscribe({
            let inner = weak();
            move |_| {
                if let Some(inner) = inner() {
                    inner.outputs_changed();
                }
            }
        }),
        services.claude_card.subscribe({
            let inner = weak();
            move |_| {
                if let Some(inner) = inner() {
                    inner.render();
                }
            }
        }),
        services
            .config
            .select(|config| config.claude.enabled && config.claude.cards, {
                let inner = weak();
                move |_| {
                    if let Some(inner) = inner() {
                        inner.render();
                    }
                }
            }),
        services.session.state.select(|session| session.locked, {
            let inner = weak();
            move |_| {
                if let Some(inner) = inner() {
                    inner.render();
                }
            }
        }),
        services.menus.select(|menus| menus.open.is_some(), {
            let inner = weak();
            move |_| {
                if let Some(inner) = inner() {
                    inner.keyboard();
                }
            }
        }),
        // The Claude menu opens where the card is, and lists the same.
        services.menus.select(|menus| menus.claude().is_some(), {
            let inner = weak();
            move |_| {
                if let Some(inner) = inner() {
                    inner.render();
                }
            }
        }),
        services.modals.select(Modals::any, {
            let inner = weak();
            move |_| {
                if let Some(inner) = inner() {
                    inner.keyboard();
                }
            }
        }),
        // So does the quick search, which finds the same sessions.
        services
            .quick_search
            .select(crate::quick_search::QuickSearch::is_open, {
                let inner = weak();
                move |_| {
                    if let Some(inner) = inner() {
                        inner.render();
                    }
                }
            }),
    ];
    inner.settle();
    Cards {
        _inner: inner,
        _subscriptions: subscriptions,
    }
}

impl Inner {
    fn settle(self: &Rc<Self>) {
        let services = &self.services;
        let card = services.claude_card.get();
        let settled = services.claude.state.with(|state| {
            let known = self.known.borrow();
            settle(&card, state, &known, |session| {
                window::has_focus(services, session)
            })
        });
        self.known.replace(
            services
                .claude
                .state
                .with(|state| state.asks().iter().map(|(_, ask)| ask.id).collect()),
        );
        if settled != card {
            services.claude_card.update(|card| *card = settled);
        } else {
            self.render();
        }
    }

    /// Puts the ask away once its session's terminal has the focus: it is
    /// answered there.
    fn leave_for_terminal(self: &Rc<Self>) {
        let services = &self.services;
        let Some(shown) = services.claude_card.with(|card| card.shown) else {
            return;
        };
        let session = services.claude.state.with(|state| {
            state
                .asks()
                .into_iter()
                .find(|(_, ask)| ask.id == shown)
                .map(|(session, _)| session.clone())
        });
        if session.is_some_and(|session| window::has_focus(services, &session)) {
            self.put_away(shown);
        }
    }

    fn put_away(self: &Rc<Self>, ask: u64) {
        self.services.claude_card.update(|card| {
            card.quiet.insert(ask);
            if card.shown == Some(ask) {
                card.shown = None;
            }
        });
        self.settle();
    }

    fn enabled(&self) -> bool {
        let services = &self.services;
        services
            .config
            .with(|config| config.claude.enabled && config.claude.cards)
            && !services.session.state.with(|session| session.locked)
            && services.menus.with(|menus| menus.claude().is_none())
            && !services
                .quick_search
                .with(crate::quick_search::QuickSearch::is_open)
    }

    /// Brings the surface in line with the card.
    fn render(self: &Rc<Self>) {
        let card = self.services.claude_card.get();
        let asks = self.services.claude.state.with(asks);
        let target = card
            .shown
            .filter(|_| self.enabled())
            .and_then(|id| asks.iter().position(|(_, ask)| ask.id == id));
        let Some(index) = target else {
            self.hide();
            return;
        };
        let (session, ask) = &asks[index];
        let existing = self.surface.borrow().clone();
        let Some(surface) = existing.or_else(|| self.uncover()).or_else(|| self.build()) else {
            self.wait_for_indicator();
            return;
        };
        surface.title.set_label(&session.name);
        surface
            .subtitle
            .set_label(&subtitle(session, ask, self.services.unix_now()));
        surface
            .count
            .set_label(&format!("{} of {}", index + 1, asks.len()));
        surface.count.set_visible(asks.len() > 1);
        surface.next.set_visible(asks.len() > 1);
        if surface.view.borrow().ask.id != ask.id {
            let view = View::new(self, ask.clone());
            let old = surface.view.replace(Rc::clone(&view));
            surface.stack.add_child(&view.root);
            surface.stack.set_visible_child(&view.root);
            if view.has_keyboard() {
                view.focus();
            }
            let stack = surface.stack.clone();
            glib::timeout_add_local_once(ANIMATION_TIME, move || {
                if old.root.parent().is_some() {
                    stack.remove(&old.root);
                }
            });
        }
        self.keyboard();
    }

    /// Maps the surface under the indicator, with the card for what
    /// `services.claude_card` shows.
    fn build(self: &Rc<Self>) -> Option<Rc<Surface>> {
        let spot: ClaudeSpot = self.outputs.upgrade()?.claude_indicator()?;
        let card = self.services.claude_card.get();
        let ask = self
            .services
            .claude
            .state
            .with(|state| {
                asks(state)
                    .into_iter()
                    .find(|(_, ask)| Some(ask.id) == card.shown)
            })?
            .1;

        let (window, corner) = under_indicator(&self.app, &spot, "claude-card");

        let icon = gtk::Image::builder()
            .icon_name("claude-symbolic")
            .css_classes(["claude-card-icon"])
            .valign(gtk::Align::Center)
            .build();
        let title = gtk::Label::builder()
            .css_classes(["claude-card-title"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let subtitle = gtk::Label::builder()
            .css_classes(["claude-card-subtitle"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let titles = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        titles.append(&title);
        titles.append(&subtitle);
        let count = gtk::Label::builder()
            .css_classes(["claude-card-count"])
            .valign(gtk::Align::Center)
            .build();
        let button = |icon: &str, tooltip: &str, class: &str| {
            gtk::Button::builder()
                .css_classes(["claude-card-button", class])
                .icon_name(icon)
                .tooltip_text(tooltip)
                .valign(gtk::Align::Center)
                .build()
        };
        let next = button("go-next-symbolic", "Next Question", "claude-card-next");
        let terminal = button(
            "utilities-terminal-symbolic",
            "Open Terminal",
            "claude-card-terminal",
        );
        let close = button("window-close-symbolic", "Put Away", "claude-card-close");
        let header = gtk::Box::builder()
            .css_classes(["claude-card-header"])
            .build();
        for widget in [
            icon.upcast_ref::<gtk::Widget>(),
            titles.upcast_ref(),
            count.upcast_ref(),
            next.upcast_ref(),
            terminal.upcast_ref(),
            close.upcast_ref(),
        ] {
            header.append(widget);
        }

        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(ANIMATION_TIME.as_millis() as u32)
            .interpolate_size(true)
            .vhomogeneous(false)
            .hhomogeneous(false)
            .build();
        let view = View::new(self, ask);
        stack.add_child(&view.root);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        content.append(&header);
        content.append(&stack);
        let clamp = adw::Clamp::builder()
            .maximum_size(MAX_WIDTH)
            .tightening_threshold(MAX_WIDTH)
            .child(&content)
            .build();
        let frosted = Frosted::new(
            &["popup-menu-content", "claude-card"],
            pixels("popup-menu-radius"),
        );
        frosted.append(&clamp);
        let area = gtk::Box::builder()
            .css_classes(["claude-card-area"])
            .build();
        area.append(&frosted);
        let layers = gtk::Overlay::builder().child(&area).build();
        layers.add_overlay(&layer::ink());
        window.set_child(Some(&layers));

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let inner = Rc::downgrade(self);
            move |_, key, _, modifiers| {
                inner.upgrade().map_or(glib::Propagation::Proceed, |inner| {
                    inner.key(key, modifiers)
                })
            }
        });
        window.add_controller(keys.clone());

        let inner = Rc::downgrade(self);
        next.connect_clicked({
            let inner = inner.clone();
            move |_| {
                if let Some(inner) = inner.upgrade() {
                    inner.next();
                }
            }
        });
        terminal.connect_clicked({
            let inner = inner.clone();
            move |_| {
                if let Some(inner) = inner.upgrade() {
                    inner.open_terminal();
                }
            }
        });
        close.connect_clicked(move |_| {
            if let Some(inner) = inner.upgrade() {
                let shown = inner.services.claude_card.with(|card| card.shown);
                if let Some(shown) = shown {
                    inner.put_away(shown);
                }
            }
        });

        let surface = Rc::new(Surface {
            window: window.clone(),
            frosted: frosted.clone(),
            stack,
            title,
            subtitle,
            count,
            next,
            output: spot.output.clone(),
            corner,
            view: RefCell::new(view),
            held: Cell::new(None),
        });
        keys.connect_key_released({
            let surface = Rc::downgrade(&surface);
            move |_, _, _, _| {
                if let Some(surface) = surface.upgrade() {
                    surface.held.set(None);
                }
            }
        });
        // The window that has the keyboard next is told of the release.
        window.connect_is_active_notify({
            let surface = Rc::downgrade(&surface);
            move |_| {
                if let Some(surface) = surface.upgrade() {
                    surface.held.set(None);
                }
            }
        });
        self.present(&surface);
        Some(surface)
    }

    /// A card on an output that went away goes, and shows again on one that is
    /// there.
    fn outputs_changed(self: &Rc<Self>) {
        for place in [&self.surface, &self.covered] {
            let gone = place
                .borrow_mut()
                .take_if(|surface| is_gone(&self.services, surface.output.as_deref()));
            if let Some(surface) = gone {
                surface.window.destroy();
            }
        }
        self.render();
    }

    /// A bar that was just built, or whose indicator just appeared, has not
    /// placed it yet.
    fn wait_for_indicator(self: &Rc<Self>) {
        if self.laid_out.is_set() {
            return;
        }
        let inner = Rc::downgrade(self);
        let mut tries = 0;
        self.laid_out.repeat(LAID_OUT, move || {
            let Some(inner) = inner.upgrade() else {
                return glib::ControlFlow::Break;
            };
            tries += 1;
            inner.render();
            if tries == TRIES || inner.surface.borrow().is_some() {
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
    }

    fn present(self: &Rc<Self>, surface: &Rc<Surface>) {
        self.surface.replace(Some(Rc::clone(surface)));
        surface.frosted.present(&surface.window);
        let inner = Rc::downgrade(self);
        self.ages.repeat(AGES, move || {
            if let Some(inner) = inner.upgrade() {
                inner.render();
            }
            glib::ControlFlow::Continue
        });
    }

    fn asks_shown(&self, surface: &Surface) -> bool {
        let shown = self.services.claude_card.with(|card| card.shown);
        shown == Some(surface.view.borrow().ask.id)
    }

    /// Shows the card that was covered again, if it is still about what is to
    /// show and goes where it was.
    fn uncover(self: &Rc<Self>) -> Option<Rc<Surface>> {
        let surface = self.covered.take()?;
        let spot = self.outputs.upgrade().and_then(|it| it.claude_indicator());
        let in_place = spot.is_some_and(|spot| {
            surface.window.monitor().as_ref() == Some(&spot.monitor)
                && surface.corner == corner(&spot)
        });
        if !in_place || !self.asks_shown(&surface) {
            surface.window.destroy();
            return None;
        }
        self.present(&surface);
        Some(surface)
    }

    /// Fades the card out, and lets go of it unless it is only covered.
    fn hide(self: &Rc<Self>) {
        let mut covered = self.covered.borrow_mut();
        if let Some(old) = covered.take_if(|covered| !self.asks_shown(covered)) {
            old.window.destroy();
        }
        drop(covered);
        let Some(surface) = self.surface.take() else {
            return;
        };
        self.ages.cancel();
        surface.window.set_keyboard_mode(KeyboardMode::None);
        let frosted = surface.frosted.clone();
        let (x, y) = surface.corner;
        let inner = Rc::downgrade(self);
        frosted.fade_out(Place::At { x, y }, ANIMATION_TIME, move || {
            let inner = inner
                .upgrade()
                .filter(|inner| inner.surface.borrow().is_none() && inner.asks_shown(&surface));
            let Some(inner) = inner else {
                surface.window.destroy();
                return;
            };
            surface.window.set_visible(false);
            if let Some(older) = inner.covered.replace(Some(surface)) {
                older.window.destroy();
            }
        });
    }

    /// Gives the card the keyboard while it is engaged and nothing else
    /// takes it: of two surfaces that take it on this layer niri gives it
    /// to the older (docs/DECISIONS.md, "Quick search: a menu over another
    /// exclusive surface").
    fn keyboard(&self) {
        let Some(surface) = self.surface.borrow().clone() else {
            return;
        };
        let services = &self.services;
        let engaged = services.claude_card.with(|card| card.engaged)
            && services.menus.with(|menus| menus.open.is_none())
            && !services.modals.with(Modals::any)
            && !services
                .quick_search
                .with(crate::quick_search::QuickSearch::is_open);
        let mode = if engaged {
            KeyboardMode::Exclusive
        } else {
            KeyboardMode::None
        };
        if surface.window.keyboard_mode() != mode {
            surface.window.set_keyboard_mode(mode);
            if engaged {
                surface.view.borrow().focus();
            }
        }
    }

    fn disengage(&self) {
        self.services
            .claude_card
            .update(|card| card.engaged = false);
    }

    fn key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        let Some(surface) = self.surface.borrow().clone() else {
            return glib::Propagation::Proceed;
        };
        let view = surface.view.borrow().clone();
        // A key held down after an answer must not answer what comes next.
        let repeated = surface.held.replace(Some(key)) == Some(key);
        if repeated && !view.entry.has_focus() && answers(key) {
            return glib::Propagation::Stop;
        }
        if key == gdk::Key::Escape {
            if view.words_open() {
                view.close_words();
            } else {
                self.disengage();
            }
            return glib::Propagation::Stop;
        }
        let typing = view.entry.has_focus();
        if !typing
            && view.current().multiple
            && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
        {
            view.send_chosen();
            return glib::Propagation::Stop;
        }
        let plain = !modifiers.intersects(
            gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK,
        );
        if !typing
            && plain
            && let Some(digit) = key.to_unicode().and_then(|c| c.to_digit(10))
            && digit > 0
        {
            view.pick(digit as usize - 1);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    }

    /// Shows the next ask, round to the first.
    fn next(&self) {
        let ids: Vec<u64> = self
            .services
            .claude
            .state
            .with(|state| state.asks().iter().map(|(_, ask)| ask.id).collect());
        let shown = self.services.claude_card.with(|card| card.shown);
        let at = shown.and_then(|shown| ids.iter().position(|id| *id == shown));
        if let Some(next) = at.map(|at| ids[(at + 1) % ids.len()]) {
            self.services.claude_card.update(|card| {
                card.quiet.remove(&next);
                card.shown = Some(next);
            });
        }
    }

    /// Goes to the terminal of the ask's session, and leaves the ask to it.
    fn open_terminal(self: &Rc<Self>) {
        let services = &self.services;
        let Some(shown) = services.claude_card.with(|card| card.shown) else {
            return;
        };
        let session = services.claude.state.with(|state| {
            state
                .asks()
                .into_iter()
                .find(|(_, ask)| ask.id == shown)
                .map(|(session, _)| session.clone())
        });
        self.put_away(shown);
        self.disengage();
        if let Some(session) = session {
            window::jump(services, &session);
        }
    }

    fn answer(&self, ask: u64, answer: Answer) {
        self.services.claude.send(Command::Answer { ask, answer });
    }
}

/// Whether `key` can pick an answer, or press the button that has the focus.
fn answers(key: gdk::Key) -> bool {
    let presses = matches!(
        key,
        gdk::Key::Return
            | gdk::Key::KP_Enter
            | gdk::Key::ISO_Enter
            | gdk::Key::space
            | gdk::Key::KP_Space
    );
    presses || key.to_unicode().is_some_and(|c| c.is_ascii_digit())
}

/// A surface under the Claude indicator of `spot`, as the card's and the
/// finished turns' are: on the overlay layer at the indicator's left, with
/// room for a shadow around what it shows and input only there. Also gives
/// where its corner is on the output.
pub(super) fn under_indicator(
    app: &adw::Application,
    spot: &ClaudeSpot,
    name: &str,
) -> (gtk::ApplicationWindow, (i32, i32)) {
    let room = pixels("claude-card-room");
    let gap = pixels("claude-card-gap");

    let window = layer::window(
        app,
        &spot.monitor,
        name,
        Layer::Overlay,
        Anchor::TopLeft,
        Zone::Respect,
    );
    let corner = corner(spot);
    window.set_margin(Edge::Left, corner.0);
    layer::take_input_in(&window, move |width, height| {
        cairo::RectangleInt::new(room, gap, width - 2 * room, height - room - gap)
    });
    (window, corner)
}

/// Whether `output` went away. One without a name cannot be told.
pub(super) fn is_gone(services: &Services, output: Option<&str>) -> bool {
    output.is_some_and(|output| {
        services
            .screens
            .with(|screens| !screens.iter().any(|screen| screen.name == output))
    })
}

/// Where the corner of a surface under the indicator of `spot` is.
fn corner(spot: &ClaudeSpot) -> (i32, i32) {
    let left = spot.indicator.x - pixels("claude-card-room");
    (left.max(0), spot.panel_height)
}

fn subtitle(session: &Session, ask: &Ask, now: i64) -> String {
    format!(
        "{} · {}",
        session.folder(),
        super::menu::age(ask.since, now)
    )
}

/// What picking an option does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Then {
    /// Answers the question with it, or marks it, when several can be.
    Choose(usize),
    /// Opens a field for the user's own words.
    Words,
    Allow,
}

struct Step {
    chip: Option<String>,
    question: String,
    detail: Option<(String, &'static str)>,
    options: Vec<(String, String, Then)>,
    multiple: bool,
    /// What the field for the user's own words says while empty.
    words: &'static str,
}

/// At least one.
fn steps(kind: &AskKind) -> Vec<Step> {
    match kind {
        AskKind::Questions(questions) if questions.is_empty() => vec![Step {
            chip: None,
            question: "Claude has a question for you in its terminal".to_owned(),
            detail: None,
            options: Vec::new(),
            multiple: false,
            words: "",
        }],
        AskKind::Questions(questions) => questions.iter().map(question_step).collect(),
        AskKind::Plan(plan) => vec![Step {
            chip: None,
            question: "Claude has a plan. Go ahead with it?".to_owned(),
            detail: plan.as_ref().map(|plan| (markup(plan), "plan")),
            options: vec![
                ("Yes".to_owned(), String::new(), Then::Allow),
                (
                    "No, Keep Planning…".to_owned(),
                    "Say what to change".to_owned(),
                    Then::Words,
                ),
            ],
            multiple: false,
            words: "What should change? (optional)",
        }],
        AskKind::Permission { tool, summary } => vec![Step {
            chip: None,
            question: format!("Allow {tool}?"),
            detail: (!summary.is_empty())
                .then(|| (glib::markup_escape_text(summary).to_string(), "command")),
            options: vec![
                ("Yes".to_owned(), String::new(), Then::Allow),
                (
                    "No…".to_owned(),
                    "Tell Claude what to do instead".to_owned(),
                    Then::Words,
                ),
            ],
            multiple: false,
            words: "What should Claude do instead? (optional)",
        }],
    }
}

fn question_step(question: &Question) -> Step {
    let mut options: Vec<(String, String, Then)> = question
        .options
        .iter()
        .enumerate()
        .map(|(index, choice)| {
            (
                choice.label.clone(),
                choice.description.clone(),
                Then::Choose(index),
            )
        })
        .collect();
    options.push(("Other…".to_owned(), String::new(), Then::Words));
    Step {
        chip: Some(question.header.clone()).filter(|header| !header.is_empty()),
        question: question.question.clone(),
        detail: None,
        options,
        multiple: question.multiple,
        words: "Your answer",
    }
}

/// A plan's Markdown as Pango markup: headings and bold in bold, code in
/// monospace, bullets as bullets.
fn markup(text: &str) -> String {
    let inline = |line: &str| {
        let escaped = glib::markup_escape_text(line).to_string();
        let mut out = String::new();
        for (index, part) in escaped.split('`').enumerate() {
            if index % 2 == 1 {
                out.push_str(&format!("<tt>{part}</tt>"));
            } else {
                for (index, part) in part.split("**").enumerate() {
                    if index % 2 == 1 {
                        out.push_str(&format!("<b>{part}</b>"));
                    } else {
                        out.push_str(part);
                    }
                }
            }
        }
        out
    };
    text.trim()
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if let Some(heading) = trimmed.strip_prefix('#') {
                format!("<b>{}</b>", inline(heading.trim_start_matches('#').trim()))
            } else if let Some(item) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
            {
                let indent = &line[..line.len() - trimmed.len()];
                format!("{indent}• {}", inline(item))
            } else {
                inline(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The body of the card for one ask: its steps, one at a time.
struct View {
    inner: std::rc::Weak<Inner>,
    ask: Ask,
    steps: Vec<Step>,
    root: gtk::Box,
    step: Cell<usize>,
    answers: RefCell<Vec<String>>,
    chosen: RefCell<BTreeSet<usize>>,
    options: RefCell<Vec<gtk::Button>>,
    revealer: gtk::Revealer,
    entry: gtk::Text,
    footer: gtk::Box,
    /// One for each step, if there are several.
    dots: Vec<gtk::Box>,
    send: gtk::Button,
    page: gtk::Box,
}

impl View {
    fn new(inner: &Rc<Inner>, ask: Ask) -> Rc<Self> {
        let root = gtk::Box::builder()
            .css_classes(["claude-card-body"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        let page = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["claude-card-page"])
            .build();
        let entry = gtk::Text::builder().hexpand(true).build();
        let frame = gtk::Box::builder()
            .css_classes(["st-entry", "claude-card-entry"])
            .build();
        frame.append(&entry);
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ANIMATION_TIME.as_millis() as u32)
            .child(&frame)
            .build();
        let steps = steps(&ask.kind);
        let progress = gtk::Box::builder()
            .css_classes(["claude-card-steps"])
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let dots: Vec<gtk::Box> = steps
            .iter()
            .filter(|_| steps.len() > 1)
            .map(|_| {
                gtk::Box::builder()
                    .css_classes(["claude-card-step"])
                    .build()
            })
            .collect();
        for dot in &dots {
            progress.append(dot);
        }
        let send = gtk::Button::builder()
            .css_classes(["claude-card-send"])
            .label("Send")
            .build();
        let footer = gtk::Box::builder()
            .css_classes(["claude-card-footer"])
            .build();
        footer.append(&progress);
        footer.append(&send);
        root.append(&page);
        root.append(&revealer);
        root.append(&footer);

        let view = Rc::new(Self {
            inner: Rc::downgrade(inner),
            ask,
            steps,
            root,
            step: Cell::new(0),
            answers: RefCell::default(),
            chosen: RefCell::default(),
            options: RefCell::default(),
            revealer,
            entry,
            footer,
            dots,
            send,
            page,
        });
        let weak = Rc::downgrade(&view);
        view.entry.connect_activate({
            let weak = weak.clone();
            move |_| {
                if let Some(view) = weak.upgrade() {
                    view.words_sent();
                }
            }
        });
        // Typing needs the keyboard, which the card takes only when asked.
        let click = gtk::GestureClick::new();
        click.connect_pressed({
            let weak = weak.clone();
            move |_, _, _, _| {
                if let Some(view) = weak.upgrade() {
                    view.engage();
                }
            }
        });
        view.entry.add_controller(click);
        view.send.connect_clicked(move |_| {
            if let Some(view) = weak.upgrade() {
                view.send_chosen();
            }
        });
        view.render();
        view
    }

    fn current(&self) -> &Step {
        &self.steps[self.step.get()]
    }

    fn render(self: &Rc<Self>) {
        while let Some(child) = self.page.first_child() {
            self.page.remove(&child);
        }
        let step = self.current();
        if let Some(chip) = &step.chip {
            self.page.append(
                &gtk::Label::builder()
                    .css_classes(["claude-card-chip"])
                    .label(chip)
                    .halign(gtk::Align::Start)
                    .build(),
            );
        }
        self.page.append(
            &gtk::Label::builder()
                .css_classes(["claude-card-question"])
                .label(&step.question)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .xalign(0.0)
                .build(),
        );
        if let Some((detail, class)) = &step.detail {
            let label = gtk::Label::builder()
                .css_classes(["claude-card-detail", class])
                .use_markup(true)
                .label(detail)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .xalign(0.0)
                .selectable(true)
                // A selectable label that takes the focus selects all of it.
                .focusable(false)
                .build();
            self.page.append(
                &gtk::ScrolledWindow::builder()
                    .css_classes(["claude-card-detail-scroll"])
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .propagate_natural_height(true)
                    .max_content_height(DETAIL_HEIGHT)
                    .child(&label)
                    .build(),
            );
        }
        let options = gtk::Box::builder()
            .css_classes(["claude-card-options"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        let mut buttons = Vec::new();
        for (index, (label, description, _)) in step.options.iter().enumerate() {
            let key = gtk::Label::builder()
                .css_classes(["claude-card-key"])
                .label((index + 1).to_string())
                .valign(gtk::Align::Center)
                .build();
            let name = gtk::Label::builder()
                .css_classes(["claude-card-option-label"])
                .label(label)
                .xalign(0.0)
                .wrap(true)
                .build();
            let texts = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .hexpand(true)
                .valign(gtk::Align::Center)
                .build();
            texts.append(&name);
            if !description.is_empty() {
                texts.append(
                    &gtk::Label::builder()
                        .css_classes(["claude-card-option-description"])
                        .label(description)
                        .xalign(0.0)
                        .wrap(true)
                        .build(),
                );
            }
            let check = gtk::Image::builder()
                .icon_name("object-select-symbolic")
                .css_classes(["claude-card-check"])
                .valign(gtk::Align::Center)
                .build();
            let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            line.append(&key);
            line.append(&texts);
            line.append(&check);
            let button = gtk::Button::builder()
                .css_classes(["claude-card-option"])
                .child(&line)
                .build();
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.pick(index);
                }
            });
            options.append(&button);
            buttons.push(button);
        }
        self.page.append(&options);
        self.options.replace(buttons);
        self.chosen.borrow_mut().clear();
        self.entry.set_text("");
        self.entry.set_placeholder_text(Some(self.current().words));
        self.revealer.set_reveal_child(false);
        for (index, dot) in self.dots.iter().enumerate() {
            set_class(dot, "done", index < self.step.get());
            set_class(dot, "current", index == self.step.get());
        }
        let multiple = self.current().multiple;
        self.send.set_visible(multiple);
        self.send.set_sensitive(false);
        self.send
            .set_label(if self.step.get() + 1 < self.steps.len() {
                "Next"
            } else {
                "Send"
            });
        self.footer.set_visible(multiple || self.steps.len() > 1);
        if self.has_keyboard() {
            self.focus();
        }
    }

    fn has_keyboard(&self) -> bool {
        self.root
            .root()
            .and_downcast::<gtk::ApplicationWindow>()
            .is_some_and(|window| window.keyboard_mode() == KeyboardMode::Exclusive)
    }

    /// Puts the focus on the first option, or in the field while it is
    /// open.
    fn focus(&self) {
        if self.words_open() {
            self.entry.grab_focus();
        } else if let Some(first) = self.options.borrow().first() {
            first.grab_focus();
        }
    }

    fn engage(&self) {
        if let Some(inner) = self.inner.upgrade() {
            inner
                .services
                .claude_card
                .update(|card| card.engaged = true);
        }
    }

    fn words_open(&self) -> bool {
        self.revealer.reveals_child()
    }

    fn close_words(&self) {
        self.revealer.set_reveal_child(false);
        self.focus();
    }

    /// The option at `index` was picked, by a click or its number.
    fn pick(self: &Rc<Self>, index: usize) {
        let Some((label, _, then)) = self.current().options.get(index).cloned() else {
            return;
        };
        match then {
            Then::Choose(_) if self.current().multiple => {
                let mut chosen = self.chosen.borrow_mut();
                let on = !chosen.remove(&index);
                if on {
                    chosen.insert(index);
                }
                if let Some(button) = self.options.borrow().get(index) {
                    set_class(button, "checked", on);
                }
                self.send.set_sensitive(!chosen.is_empty());
            }
            Then::Choose(_) => self.answered(label),
            Then::Words => {
                self.revealer.set_reveal_child(true);
                self.engage();
                self.entry.grab_focus();
            }
            Then::Allow => self.finish(Answer::Allow),
        }
    }

    fn words_sent(self: &Rc<Self>) {
        let words = self.entry.text().trim().to_owned();
        match &self.ask.kind {
            AskKind::Questions(_) => {
                if words.is_empty() {
                    return;
                }
                let mut parts = self.chosen_labels();
                parts.push(words);
                self.answered(parts.join(", "));
            }
            AskKind::Plan(_) | AskKind::Permission { .. } => {
                self.finish(Answer::Deny(Some(words).filter(|words| !words.is_empty())));
            }
        }
    }

    fn chosen_labels(&self) -> Vec<String> {
        let step = self.current();
        self.chosen
            .borrow()
            .iter()
            .filter_map(|index| step.options.get(*index))
            .map(|(label, _, _)| label.clone())
            .collect()
    }

    fn send_chosen(self: &Rc<Self>) {
        let mut parts = self.chosen_labels();
        let words = self.entry.text().trim().to_owned();
        if self.words_open() && !words.is_empty() {
            parts.push(words);
        }
        if !parts.is_empty() {
            self.answered(parts.join(", "));
        }
    }

    /// The current question has its answer: on to the next, or done.
    fn answered(self: &Rc<Self>, answer: String) {
        self.answers.borrow_mut().push(answer);
        if self.step.get() + 1 < self.steps.len() {
            self.step.set(self.step.get() + 1);
            self.render();
        } else {
            let answers = self.answers.take();
            self.finish(Answer::Questions(answers));
        }
    }

    fn finish(&self, answer: Answer) {
        if let Some(inner) = self.inner.upgrade() {
            inner.answer(self.ask.id, answer);
        }
    }
}

#[cfg(test)]
mod tests {
    use gniri_services::claude::{Choice, Status};

    use super::*;

    fn session(id: &str, asks: &[(u64, i64)]) -> Session {
        Session {
            id: id.to_owned(),
            status: Status::Waiting,
            asks: asks
                .iter()
                .map(|(id, since)| Ask {
                    id: *id,
                    since: *since,
                    kind: AskKind::Questions(vec![Question {
                        question: "Which?".to_owned(),
                        options: vec![Choice {
                            label: "This".to_owned(),
                            ..Choice::default()
                        }],
                        ..Question::default()
                    }]),
                })
                .collect(),
            ..Session::default()
        }
    }

    #[test]
    fn the_oldest_ask_pops_up_unless_its_terminal_has_the_focus() {
        let state = State {
            sessions: vec![session("a", &[(2, 20)]), session("b", &[(1, 10)])],
            ..State::default()
        };
        let none = HashSet::new();
        let card = settle(&Card::default(), &state, &none, |_| false);
        assert_eq!(card.shown, Some(1));

        let card = settle(&Card::default(), &state, &none, |session| session.id == "b");
        assert_eq!(card.shown, Some(2));
        assert_eq!(card.quiet, BTreeSet::from([1]));

        // What was there before keeps its place, focused or not.
        let known = HashSet::from([1, 2]);
        let card = settle(
            &Card {
                shown: Some(2),
                ..Card::default()
            },
            &state,
            &known,
            |_| true,
        );
        assert_eq!(card.shown, Some(2));
        assert!(card.quiet.is_empty());
    }

    #[test]
    fn an_answered_ask_makes_way_for_the_next_and_the_last_takes_the_keyboard_along() {
        let state = State {
            sessions: vec![session("a", &[(2, 20)])],
            ..State::default()
        };
        let known = HashSet::from([1, 2]);
        let card = Card {
            shown: Some(1),
            engaged: true,
            quiet: BTreeSet::from([1]),
        };
        let card = settle(&card, &state, &known, |_| false);
        assert_eq!(
            card,
            Card {
                shown: Some(2),
                engaged: true,
                quiet: BTreeSet::new(),
            }
        );
        let card = settle(&card, &State::default(), &known, |_| false);
        assert_eq!(card, Card::default());
    }

    #[test]
    fn an_ask_put_away_does_not_pop_up_again() {
        let state = State {
            sessions: vec![session("a", &[(1, 10)])],
            ..State::default()
        };
        let known = HashSet::from([1]);
        let card = Card {
            shown: None,
            engaged: false,
            quiet: BTreeSet::from([1]),
        };
        assert_eq!(settle(&card, &state, &known, |_| false), card);
    }

    #[test]
    fn an_ask_with_no_question_has_a_step_all_the_same() {
        let steps = steps(&AskKind::Questions(Vec::new()));
        assert_eq!(steps.len(), 1);
        assert!(steps[0].options.is_empty());
    }

    #[test]
    fn a_plan_reads_as_text() {
        assert_eq!(
            markup("# Plan\n\n- Add **tests** for `a < b`\n  - nested"),
            "<b>Plan</b>\n\n• Add <b>tests</b> for <tt>a &lt; b</tt>\n  • nested"
        );
    }
}
