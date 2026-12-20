// SPDX-License-Identifier: GPL-3.0-or-later

//! Turns that finish while their terminal is not in front pop up under the
//! Claude indicator, newest on top, each for a few seconds unless the
//! pointer is on them: the session, its folder and the start of its
//! answer. They never take the keyboard. An answer opens the Claude menu
//! with its session unfolded, ready for a reply.
//!
//! ```text
//! window.gniri-claude-peek-window                      gniri-claude-peek
//!   box.claude-card-area
//!     clamp > box.claude-peeks
//!       revealer                                         one per turn
//!         GniriFrosted.popup-menu-content.claude-card.claude-peek(.open)
//!           box.claude-card-header
//!             image.claude-card-icon
//!             box > label.claude-card-title, label.claude-card-subtitle
//!             button.claude-card-button.claude-card-(terminal|close)
//!           button.claude-peek-answer > label
//! ```

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::claude::Session;
use gtk::glib;

use super::card::{self, ANIMATION_TIME, MAX_WIDTH};
use super::menu::AGES;
use super::window;
use crate::menus::ClaudeMenu;
use crate::outputs::Outputs;
use crate::quick_search::QuickSearch;
use crate::services::Services;
use crate::style::pixels;
use crate::surfaces::layer;
use crate::timer::Timer;
use crate::widgets::boxpointer::Rect;
use crate::widgets::frosted::{self, Frosted, Place};

/// How long a finished turn shows while the pointer is elsewhere.
const SHOW_TIME: Duration = Duration::from_secs(10);
/// messageTray.js `HIDE_TIMEOUT`: how long after the pointer leaves the
/// turns whose time is up go.
const HIDE_TIMEOUT: Duration = Duration::from_millis(200);
/// The most turns shown at once. The menu lists them all.
const MOST: usize = 4;

/// One finished turn on the surface.
struct Peek {
    session: String,
    revealer: gtk::Revealer,
    frosted: Frosted,
    title: gtk::Label,
    subtitle: gtk::Label,
    answer: gtk::Button,
    text: gtk::Label,
    /// Its time is up: it goes once the pointer leaves.
    due: Cell<bool>,
    timeout: Timer,
}

struct Surface {
    window: gtk::ApplicationWindow,
    stack: gtk::Box,
    corner: (i32, i32),
    indicator: Rect,
    output: Option<String>,
    /// Newest first.
    peeks: RefCell<Vec<Rc<Peek>>>,
    hovered: Cell<bool>,
    left: Timer,
    ages: Timer,
}

struct Inner {
    app: adw::Application,
    services: Rc<Services>,
    outputs: Weak<Outputs>,
    /// The sessions with a finished turn nobody has seen, to tell the new
    /// ones.
    unread: RefCell<HashSet<String>>,
    surface: RefCell<Option<Rc<Surface>>>,
}

/// Pops finished turns up while it lives.
pub struct Peeks {
    _inner: Rc<Inner>,
    _subscriptions: Vec<Subscription>,
}

pub fn start(app: &adw::Application, services: &Rc<Services>, outputs: &Rc<Outputs>) -> Peeks {
    frosted::prepare();
    let inner = Rc::new(Inner {
        app: app.clone(),
        services: Rc::clone(services),
        outputs: Rc::downgrade(outputs),
        unread: RefCell::new(unread(services)),
        surface: RefCell::default(),
    });
    let look = {
        let inner = Rc::downgrade(&inner);
        move |_: &_| {
            if let Some(inner) = inner.upgrade() {
                inner.look();
            }
        }
    };
    let subscriptions = vec![
        services.claude.state.subscribe(look),
        services.screens.subscribe({
            let inner = Rc::downgrade(&inner);
            move |_| {
                if let Some(inner) = inner.upgrade() {
                    inner.outputs_changed();
                }
            }
        }),
        services.config.select(
            |config| {
                let claude = &config.claude;
                (claude.enabled, claude.finished, claude.cards)
            },
            settle(&inner),
        ),
        services
            .session
            .state
            .select(|session| session.locked, settle(&inner)),
        services
            .menus
            .select(|menus| menus.claude().is_some(), settle(&inner)),
        services
            .claude_card
            .select(|card| card.shown.is_some(), settle(&inner)),
        services
            .quick_search
            .select(QuickSearch::is_open, settle(&inner)),
        services
            .do_not_disturb
            .state
            .select(|toggle| toggle.on, settle(&inner)),
        services
            .niri
            .select(|niri| !niri.screencast_sessions.is_empty(), settle(&inner)),
    ];
    Peeks {
        _inner: inner,
        _subscriptions: subscriptions,
    }
}

fn unread(services: &Services) -> HashSet<String> {
    services.claude.state.with(|state| {
        state
            .sessions
            .iter()
            .filter(|session| session.unread)
            .map(|session| session.id.clone())
            .collect()
    })
}

fn settle<T>(inner: &Rc<Inner>) -> impl Fn(&T) + 'static {
    let inner = Rc::downgrade(inner);
    move |_| {
        if let Some(inner) = inner.upgrade() {
            inner.settle();
        }
    }
}

/// The sessions of `finished` whose turn is new since `known` and whose
/// terminal is not in front (`focused`).
fn fresh<'a>(
    finished: &'a [Session],
    known: &HashSet<String>,
    focused: impl Fn(&Session) -> bool,
) -> Vec<&'a Session> {
    finished
        .iter()
        .filter(|session| !known.contains(&session.id) && !focused(session))
        .collect()
}

/// The answer as one paragraph, for its first lines.
fn flattened(answer: &str) -> String {
    answer.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Inner {
    fn enabled(&self) -> bool {
        let services = &self.services;
        let (on, cards) = services.config.with(|config| {
            (
                config.claude.enabled && config.claude.finished,
                config.claude.cards,
            )
        });
        on && !services.session.state.with(|session| session.locked)
            && services.menus.with(|menus| menus.claude().is_none())
            && !(cards && services.claude_card.with(|card| card.shown.is_some()))
            && !services.quick_search.with(QuickSearch::is_open)
            && !services.do_not_disturb.state.with(|toggle| toggle.on)
    }

    /// Pops up the turns that finished since last time, and lets go of
    /// those that have been seen.
    fn look(self: &Rc<Self>) {
        let services = &self.services;
        let mut finished: Vec<Session> = services.claude.state.with(|state| {
            state
                .sessions
                .iter()
                .filter(|session| session.unread)
                .cloned()
                .collect()
        });
        finished.sort_by_key(|session| session.since);
        let known = self
            .unread
            .replace(finished.iter().map(|session| session.id.clone()).collect());
        for peek in self.peeks() {
            if !finished.iter().any(|session| session.id == peek.session) {
                self.leave(&peek);
            }
        }
        if self.enabled() {
            for session in fresh(&finished, &known, |session| {
                window::has_focus(services, session)
            }) {
                self.add(session);
            }
        }
        self.refresh();
    }

    fn settle(self: &Rc<Self>) {
        if self.enabled() {
            self.refresh();
        } else {
            for peek in self.peeks() {
                self.leave(&peek);
            }
        }
    }

    fn peeks(&self) -> Vec<Rc<Peek>> {
        self.surface
            .borrow()
            .as_ref()
            .map(|surface| surface.peeks.borrow().clone())
            .unwrap_or_default()
    }

    /// Shows the session's turn on top, or keeps showing it.
    fn add(self: &Rc<Self>, session: &Session) {
        let Some(surface) = self.surface() else {
            return;
        };
        let existing = surface
            .peeks
            .borrow()
            .iter()
            .find(|peek| peek.session == session.id)
            .cloned();
        let peek = existing.unwrap_or_else(|| self.peek(&surface, session));
        self.time(&surface, &peek);
        let extra: Vec<Rc<Peek>> = surface.peeks.borrow().iter().skip(MOST).cloned().collect();
        for peek in extra {
            self.leave(&peek);
        }
    }

    /// The surface, mapped under the indicator if it is not yet.
    fn surface(self: &Rc<Self>) -> Option<Rc<Surface>> {
        if let Some(surface) = self.surface.borrow().clone() {
            return Some(surface);
        }
        let spot = self.outputs.upgrade()?.claude_indicator()?;
        let (window, corner) = card::under_indicator(&self.app, &spot, "claude-peek");
        let stack = gtk::Box::builder()
            .css_classes(["claude-peeks"])
            .orientation(gtk::Orientation::Vertical)
            .build();
        let clamp = adw::Clamp::builder()
            .maximum_size(MAX_WIDTH)
            .tightening_threshold(MAX_WIDTH)
            .child(&stack)
            .build();
        let area = gtk::Box::builder()
            .css_classes(["claude-card-area"])
            .build();
        area.append(&clamp);
        let layers = gtk::Overlay::builder().child(&area).build();
        layers.add_overlay(&layer::ink());
        window.set_child(Some(&layers));

        let surface = Rc::new(Surface {
            window: window.clone(),
            stack,
            corner,
            indicator: spot.indicator,
            output: spot.output,
            peeks: RefCell::default(),
            hovered: Cell::new(false),
            left: Timer::default(),
            ages: Timer::default(),
        });
        surface.ages.repeat(AGES, {
            let inner = Rc::downgrade(self);
            move || {
                if let Some(inner) = inner.upgrade() {
                    inner.refresh();
                }
                glib::ControlFlow::Continue
            }
        });
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter({
            let surface = Rc::downgrade(&surface);
            move |_, _, _| {
                if let Some(surface) = surface.upgrade() {
                    surface.hovered.set(true);
                    surface.left.cancel();
                }
            }
        });
        motion.connect_leave({
            let (inner, surface) = (Rc::downgrade(self), Rc::downgrade(&surface));
            move |_| {
                let Some(surface) = surface.upgrade() else {
                    return;
                };
                surface.hovered.set(false);
                let inner = inner.clone();
                surface.left.set(HIDE_TIMEOUT, move || {
                    if let Some(inner) = inner.upgrade() {
                        for peek in inner.peeks().iter().filter(|peek| peek.due.get()) {
                            inner.leave(peek);
                        }
                    }
                });
            }
        });
        area.add_controller(motion);
        self.surface.replace(Some(Rc::clone(&surface)));
        window.present();
        Some(surface)
    }

    /// A turn's card, on top of the others.
    fn peek(self: &Rc<Self>, surface: &Rc<Surface>, session: &Session) -> Rc<Peek> {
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
        let button = |icon: &str, tooltip: &str, class: &str| {
            gtk::Button::builder()
                .css_classes(["claude-card-button", class])
                .icon_name(icon)
                .tooltip_text(tooltip)
                .valign(gtk::Align::Center)
                .build()
        };
        let terminal = button(
            "utilities-terminal-symbolic",
            "Open Terminal",
            "claude-card-terminal",
        );
        let close = button("window-close-symbolic", "Close", "claude-card-close");
        let header = gtk::Box::builder()
            .css_classes(["claude-card-header"])
            .build();
        for widget in [
            icon.upcast_ref::<gtk::Widget>(),
            titles.upcast_ref(),
            terminal.upcast_ref(),
            close.upcast_ref(),
        ] {
            header.append(widget);
        }
        let text = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .lines(2)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let answer = gtk::Button::builder()
            .css_classes(["claude-peek-answer"])
            .child(&text)
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        content.append(&header);
        content.append(&answer);
        let frosted = Frosted::new(
            &["popup-menu-content", "claude-card", "claude-peek"],
            pixels("popup-menu-radius"),
        );
        frosted.append(&content);
        let first = surface.peeks.borrow().is_empty();
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ANIMATION_TIME.as_millis() as u32)
            .reveal_child(first)
            .child(&frosted)
            .build();
        surface.stack.prepend(&revealer);

        let peek = Rc::new(Peek {
            session: session.id.clone(),
            revealer: revealer.clone(),
            frosted: frosted.clone(),
            title,
            subtitle,
            answer: answer.clone(),
            text,
            due: Cell::new(false),
            timeout: Timer::default(),
        });
        surface.peeks.borrow_mut().insert(0, Rc::clone(&peek));

        let weak = Rc::downgrade(&peek);
        let inner = Rc::downgrade(self);
        let id = session.id.clone();
        terminal.connect_clicked({
            let (inner, weak, id) = (inner.clone(), weak.clone(), id.clone());
            move |_| {
                if let (Some(inner), Some(peek)) = (inner.upgrade(), weak.upgrade()) {
                    inner.leave(&peek);
                    let session = inner
                        .services
                        .claude
                        .state
                        .with(|state| state.session(&id).cloned());
                    if let Some(session) = session {
                        window::jump(&inner.services, &session);
                    }
                }
            }
        });
        close.connect_clicked({
            let (inner, weak) = (inner.clone(), weak.clone());
            move |_| {
                if let (Some(inner), Some(peek)) = (inner.upgrade(), weak.upgrade()) {
                    inner.leave(&peek);
                }
            }
        });
        answer.connect_clicked(move |_| {
            if let Some(inner) = inner.upgrade() {
                inner.unfold(&id);
            }
        });

        revealer.set_reveal_child(true);
        frosted.present(&surface.window);
        peek
    }

    /// Gives the turn its time on screen again.
    fn time(self: &Rc<Self>, surface: &Rc<Surface>, peek: &Rc<Peek>) {
        peek.due.set(false);
        let (inner, surface, weak) = (
            Rc::downgrade(self),
            Rc::downgrade(surface),
            Rc::downgrade(peek),
        );
        peek.timeout.set(SHOW_TIME, move || {
            let (Some(inner), Some(surface), Some(peek)) =
                (inner.upgrade(), surface.upgrade(), weak.upgrade())
            else {
                return;
            };
            if surface.hovered.get() {
                peek.due.set(true);
            } else {
                inner.leave(&peek);
            }
        });
    }

    /// Fades the turn out and closes the gap it leaves. The last takes the
    /// surface with it.
    fn leave(&self, peek: &Rc<Peek>) {
        let Some(surface) = self.surface.borrow().clone() else {
            return;
        };
        let left = {
            let mut peeks = surface.peeks.borrow_mut();
            let before = peeks.len();
            peeks.retain(|other| !Rc::ptr_eq(other, peek));
            peeks.len() < before
        };
        if !left {
            return;
        }
        peek.timeout.cancel();
        let (x, y) = surface.corner;
        let place = Place::At { x, y };
        if surface.peeks.borrow().is_empty() {
            self.surface.replace(None);
            let window = surface.window.clone();
            peek.frosted
                .fade_out(place, ANIMATION_TIME, move || window.destroy());
            return;
        }
        let (revealer, stack) = (peek.revealer.clone(), surface.stack.clone());
        peek.frosted.fade_out(place, ANIMATION_TIME, move || {
            revealer.set_reveal_child(false);
            glib::timeout_add_local_once(ANIMATION_TIME, move || {
                if revealer.parent().is_some() {
                    stack.remove(&revealer);
                }
            });
        });
    }

    /// Brings each turn's card in line with its session.
    fn refresh(&self) {
        let peeks = self.peeks();
        if peeks.is_empty() {
            return;
        }
        let services = &self.services;
        let shared = services
            .niri
            .with(|niri| !niri.screencast_sessions.is_empty());
        let now = services.unix_now();
        services.claude.state.with(|state| {
            for peek in &peeks {
                let Some(session) = state.session(&peek.session) else {
                    continue;
                };
                peek.title.set_label(&session.name);
                peek.subtitle.set_label(&format!(
                    "{} · {}",
                    session.folder(),
                    super::menu::age(session.since, now)
                ));
                let answer = session
                    .answer
                    .as_deref()
                    .filter(|_| !shared)
                    .map(flattened)
                    .filter(|answer| !answer.is_empty());
                peek.answer.set_visible(answer.is_some());
                peek.text.set_label(answer.as_deref().unwrap_or_default());
            }
        });
    }

    /// Turns on an output that went away go with it.
    fn outputs_changed(&self) {
        let gone = self
            .surface
            .borrow_mut()
            .take_if(|surface| card::is_gone(&self.services, surface.output.as_deref()));
        if let Some(surface) = gone {
            surface.window.destroy();
        }
    }

    /// Opens the Claude menu with the session unfolded, which puts the
    /// turns away.
    fn unfold(&self, session: &str) {
        let Some(surface) = self.surface.borrow().clone() else {
            return;
        };
        let pid = self
            .services
            .claude
            .state
            .with(|state| state.session(session).map(|session| session.pid));
        let menu = ClaudeMenu {
            source: surface.indicator,
            keyboard: false,
            unfold: pid,
        };
        self.services
            .menus
            .update(|menus| menus.toggle_claude(menu, surface.output.as_deref()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str) -> Session {
        Session {
            id: id.to_owned(),
            unread: true,
            ..Session::default()
        }
    }

    #[test]
    fn a_turn_pops_up_once_and_not_while_its_terminal_is_in_front() {
        let finished = [session("a"), session("b"), session("c")];
        let known = HashSet::from(["a".to_owned()]);
        let ids = |found: Vec<&Session>| found.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(fresh(&finished, &known, |s| s.id == "c")), ["b"]);
        assert_eq!(ids(fresh(&finished, &known, |_| false)), ["b", "c"]);
    }
}
