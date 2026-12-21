// SPDX-License-Identifier: GPL-3.0-or-later

//! The card Claude Code's questions, plans and permission prompts pop up on, one
//! at a time under the Claude indicator. It takes the keyboard only by Super+G or
//! a click on what needs typing, so it never takes keys meant for a window.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::claude::{Ask, Session, State};
use gtk::{gdk, glib};
use gtk4_layer_shell::{KeyboardMode, LayerShell};

use super::ask::{self, View};
use super::popup::{self, ANIMATION_TIME, Header};
use super::{AGES, window};
use crate::dialogs::Modals;
use crate::outputs::Outputs;
use crate::quick_search::QuickSearch;
use crate::services::Services;
use crate::style::pixels;
use crate::timer::Timer;
use crate::widgets::frosted::{self, Frosted, Place};
use crate::widgets::weakly;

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
    let on = services
        .config
        .with(|config| config.claude.enabled && config.claude.cards);
    let showing = on
        && services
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

struct Surface {
    window: gtk::ApplicationWindow,
    frosted: Frosted,
    stack: gtk::Stack,
    header: Header,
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
    outputs: Weak<Outputs>,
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
    let subscriptions = vec![
        services
            .claude
            .state
            .subscribe(weakly(&inner, Inner::settle)),
        services.niri.select(
            |niri| {
                niri.windows
                    .iter()
                    .find(|window| window.focused)
                    .map(|window| (window.id, window::name(window)))
            },
            {
                let inner = Rc::downgrade(&inner);
                move |focused: &Option<(u64, Option<String>)>| {
                    if let Some(inner) = inner.upgrade()
                        && focused.is_some()
                        && inner.focused.replace(focused.clone()) != *focused
                    {
                        inner.leave_for_terminal();
                    }
                }
            },
        ),
        services
            .screens
            .subscribe(weakly(&inner, Inner::outputs_changed)),
        services
            .claude_card
            .subscribe(weakly(&inner, Inner::render)),
        services.config.select(
            |config| config.claude.enabled && config.claude.cards,
            weakly(&inner, Inner::render),
        ),
        services
            .session
            .state
            .select(|session| session.locked, weakly(&inner, Inner::render)),
        services.menus.select(
            |menus| menus.claude().is_some(),
            weakly(&inner, Inner::render),
        ),
        services
            .quick_search
            .select(QuickSearch::is_open, weakly(&inner, Inner::render)),
        services.menus.select(
            |menus| menus.open.is_some(),
            weakly(&inner, |inner| inner.keyboard()),
        ),
        services
            .modals
            .select(Modals::any, weakly(&inner, |inner| inner.keyboard())),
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
            let asks = state.asks().iter().map(|(_, ask)| ask.id).collect();
            let known = self.known.replace(asks);
            settle(&card, state, &known, |session| {
                window::has_focus(services, session)
            })
        });
        if settled != card {
            services.claude_card.update(|card| *card = settled);
        } else {
            self.render();
        }
    }

    fn shown(&self) -> Option<u64> {
        self.services.claude_card.with(|card| card.shown)
    }

    /// The session whose ask shows.
    fn session(&self) -> Option<Session> {
        let shown = self.shown()?;
        self.services.claude.state.with(|state| {
            let asks = state.asks();
            let (session, _) = asks.iter().find(|(_, ask)| ask.id == shown)?;
            Some((*session).clone())
        })
    }

    /// Puts the ask away once its session's terminal has the focus: it is
    /// answered there.
    fn leave_for_terminal(self: &Rc<Self>) {
        if self
            .session()
            .is_some_and(|session| window::has_focus(&self.services, &session))
        {
            self.put_away();
        }
    }

    fn put_away(self: &Rc<Self>) {
        self.services.claude_card.update(|card| {
            card.quiet.extend(card.shown.take());
        });
        self.settle();
    }

    /// The Claude menu and the quick search list the same sessions, and the
    /// menu opens where the card is.
    fn enabled(&self) -> bool {
        let services = &self.services;
        services
            .config
            .with(|config| config.claude.enabled && config.claude.cards)
            && !services.session.state.with(|session| session.locked)
            && services.menus.with(|menus| menus.claude().is_none())
            && !services.quick_search.with(QuickSearch::is_open)
    }

    fn render(self: &Rc<Self>) {
        let shown = self.shown().filter(|_| self.enabled());
        let found = self.services.claude.state.with(|state| {
            let asks = state.asks();
            let index = asks.iter().position(|(_, ask)| Some(ask.id) == shown)?;
            let (session, ask) = asks[index];
            Some((index, asks.len(), session.clone(), ask.clone()))
        });
        let Some((index, count, session, ask)) = found else {
            self.hide();
            return;
        };
        let existing = self.surface.borrow().clone();
        let Some(surface) = existing
            .or_else(|| self.uncover())
            .or_else(|| self.build(&ask))
        else {
            self.wait_for_indicator();
            return;
        };
        surface
            .header
            .show(&session, ask.since, self.services.unix_now());
        surface
            .count
            .set_label(&format!("{} of {count}", index + 1));
        surface.count.set_visible(count > 1);
        surface.next.set_visible(count > 1);
        if surface.view.borrow().ask.id != ask.id {
            surface.turn_to(View::new(&self.services, ask));
        }
        self.keyboard();
    }

    /// Maps a surface under the indicator, with the card for `ask`.
    fn build(self: &Rc<Self>, ask: &Ask) -> Option<Rc<Surface>> {
        let spot = self.outputs.upgrade()?.claude_indicator()?;
        let count = gtk::Label::builder()
            .css_classes(["claude-card-count"])
            .valign(gtk::Align::Center)
            .build();
        let next = popup::button("go-next-symbolic", "Next Question", "claude-card-next");
        next.connect_clicked(weakly(self, |inner| inner.next()));
        let terminal = popup::terminal_button();
        terminal.connect_clicked(weakly(self, Self::open_terminal));
        let close = popup::button("window-close-symbolic", "Put Away", "claude-card-close");
        close.connect_clicked(weakly(self, Self::put_away));
        let header = Header::new(&[
            count.upcast_ref(),
            next.upcast_ref(),
            terminal.upcast_ref(),
            close.upcast_ref(),
        ]);

        let stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .transition_duration(ANIMATION_TIME.as_millis() as u32)
            .interpolate_size(true)
            .vhomogeneous(false)
            .hhomogeneous(false)
            .build();
        let view = View::new(&self.services, ask.clone());
        stack.add_child(&view.root);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .build();
        content.append(&header.widget);
        content.append(&stack);
        let frosted = Frosted::new(
            &["popup-menu-content", "claude-card"],
            pixels("popup-menu-radius"),
        );
        frosted.append(&popup::clamp(&content));
        let (window, corner) = popup::window(&self.app, &spot, "claude-card", &frosted);

        let surface = Rc::new(Surface {
            window,
            frosted,
            stack,
            header,
            count,
            next,
            output: spot.output,
            corner,
            view: RefCell::new(view),
            held: Cell::new(None),
        });
        self.take_keys(&surface);
        self.present(&surface);
        Some(surface)
    }

    fn take_keys(self: &Rc<Self>, surface: &Rc<Surface>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        keys.connect_key_pressed({
            let (inner, surface) = (Rc::downgrade(self), Rc::downgrade(surface));
            move |_, key, _, modifiers| match (inner.upgrade(), surface.upgrade()) {
                (Some(inner), Some(surface)) => inner.key(&surface, key, modifiers),
                _ => glib::Propagation::Proceed,
            }
        });
        keys.connect_key_released({
            let let_go = weakly(surface, |surface| surface.held.set(None));
            move |keys, _, _, _| let_go(keys)
        });
        // The window that has the keyboard next is told of the release.
        surface
            .window
            .connect_is_active_notify(weakly(surface, |surface| surface.held.set(None)));
        surface.window.add_controller(keys);
    }

    fn present(self: &Rc<Self>, surface: &Rc<Surface>) {
        self.surface.replace(Some(Rc::clone(surface)));
        surface.frosted.present(&surface.window);
        let render = weakly(self, Self::render);
        self.ages.repeat(AGES, move || {
            render(&());
            glib::ControlFlow::Continue
        });
    }

    /// Whether `surface` is about the ask that shows.
    fn is_shown(&self, surface: &Surface) -> bool {
        self.shown() == Some(surface.view.borrow().ask.id)
    }

    /// Shows the card that was covered again, if it is still about what is to
    /// show and goes where it was.
    fn uncover(self: &Rc<Self>) -> Option<Rc<Surface>> {
        let surface = self.covered.take()?;
        let spot = self.outputs.upgrade().and_then(|it| it.claude_indicator());
        let in_place = spot.is_some_and(|spot| {
            surface.window.monitor().as_ref() == Some(&spot.monitor)
                && surface.corner == popup::corner(&spot)
        });
        if !in_place || !self.is_shown(&surface) {
            surface.window.destroy();
            return None;
        }
        self.present(&surface);
        Some(surface)
    }

    /// Fades the card out, and lets go of it unless it is only covered.
    fn hide(self: &Rc<Self>) {
        let mut covered = self.covered.borrow_mut();
        if let Some(old) = covered.take_if(|covered| !self.is_shown(covered)) {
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
                .filter(|inner| inner.surface.borrow().is_none() && inner.is_shown(&surface));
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

    /// A card on an output that went away goes, and shows again on one that is
    /// there.
    fn outputs_changed(self: &Rc<Self>) {
        for place in [&self.surface, &self.covered] {
            let gone = place
                .borrow_mut()
                .take_if(|surface| popup::is_gone(&self.services, surface.output.as_deref()));
            if let Some(surface) = gone {
                surface.window.destroy();
            }
        }
        if self.surface.borrow().is_none() {
            self.ages.cancel();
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
            && !services.quick_search.with(QuickSearch::is_open);
        let mode = if engaged {
            KeyboardMode::Exclusive
        } else {
            KeyboardMode::None
        };
        if surface.window.keyboard_mode() != mode {
            surface.window.set_keyboard_mode(mode);
            surface.view.borrow().focus();
        }
    }

    fn disengage(&self) {
        self.services
            .claude_card
            .update(|card| card.engaged = false);
    }

    fn key(
        &self,
        surface: &Surface,
        key: gdk::Key,
        modifiers: gdk::ModifierType,
    ) -> glib::Propagation {
        let view = surface.view.borrow().clone();
        // A key held down after an answer must not answer what comes next.
        let repeated = surface.held.replace(Some(key)) == Some(key);
        if key == gdk::Key::Escape {
            if !view.close_words() {
                self.disengage();
            }
            return glib::Propagation::Stop;
        }
        if view.typing() {
            return glib::Propagation::Proceed;
        }
        if repeated && ask::answers(key) {
            return glib::Propagation::Stop;
        }
        if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter) && view.send_marked() {
            return glib::Propagation::Stop;
        }
        let plain = !modifiers.intersects(
            gdk::ModifierType::CONTROL_MASK
                | gdk::ModifierType::ALT_MASK
                | gdk::ModifierType::SUPER_MASK,
        );
        match key.to_unicode().and_then(|c| c.to_digit(10)) {
            Some(digit @ 1..) if plain => {
                view.pick(digit as usize - 1);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    /// Shows the next ask, round to the first.
    fn next(&self) {
        let shown = self.shown();
        let next = self.services.claude.state.with(|state| {
            let asks = state.asks();
            let at = asks.iter().position(|(_, ask)| Some(ask.id) == shown)?;
            Some(asks[(at + 1) % asks.len()].1.id)
        });
        if let Some(next) = next {
            show(&self.services, next);
        }
    }

    /// Goes to the terminal of the ask's session, and leaves the ask to it.
    fn open_terminal(self: &Rc<Self>) {
        let session = self.session();
        self.put_away();
        self.disengage();
        if let Some(session) = session {
            window::jump(&self.services, &session);
        }
    }
}

impl Surface {
    /// Fades over to another ask's body.
    fn turn_to(&self, view: Rc<View>) {
        self.stack.add_child(&view.root);
        self.stack.set_visible_child(&view.root);
        view.focus();
        let old = self.view.replace(view);
        let stack = self.stack.clone();
        glib::timeout_add_local_once(ANIMATION_TIME, move || {
            if old.root.parent().is_some() {
                stack.remove(&old.root);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use gniri_services::claude::{AskKind, Choice, Question, Status};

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
}
