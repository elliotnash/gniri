// SPDX-License-Identifier: GPL-3.0-or-later

//! What is playing, beside the clock: the cover with a ring around it that
//! closes as the song goes on, the line that is sung or the song's title,
//! and over its end, under the pointer, the player's buttons.
//!
//! ```text
//! box.panel-button.media-button
//!   overlay
//!     box
//!       button.media-cover
//!       .media-words
//!     box.media-controls
//!       button            previous, play or pause, next
//! ```
//!
//! A click on the cover plays or pauses, and one anywhere else brings the
//! player up, as on its card in the date menu.

mod accent;
mod cover;
mod words;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gniri_core::Subscription;
use gniri_services::lyrics::{Lyrics, Song};
use gniri_services::mpris::{Command, Player, Status};
use gtk::glib;
use gtk::prelude::*;

use crate::services::Services;
use crate::widgets::sliding;
use cover::{Cover, RING_STEPS};
use words::{Motion, Pace, Words};

/// How often words that light up are drawn. The light's edge is soft: it
/// needs half the frames that scrolling does.
const FRAME: Duration = Duration::from_micros(1_000_000 / 30);

/// About how long a frame of a line that scrolls shows, in microseconds. It is
/// always a whole number of the screen's, as uneven ones would stutter.
const SCROLL_FRAME: f64 = 1_000_000.0 / 60.0;

struct Inner {
    services: Rc<Services>,
    pill: gtk::Box,
    cover: Cover,
    words: Words,
    previous: gtk::Button,
    play_pause: gtk::Button,
    next: gtk::Button,
    player: RefCell<Option<Player>>,
    lyrics: RefCell<Arc<Lyrics>>,
    /// Better ones, for when the line that came at this time is over.
    better: RefCell<Option<(Duration, Arc<Lyrics>)>>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
    wake: RefCell<Option<glib::SourceId>>,
}

/// Whether a line that scrolls is drawn in the frame at `now` when it last was
/// in the one at `drawn`, on a screen with one every `refresh` microseconds.
fn is_due(drawn: Option<i64>, now: i64, refresh: i64) -> bool {
    let refresh = refresh.max(1) as f64;
    let frames = (SCROLL_FRAME / refresh).round().max(1.0);
    drawn.is_none_or(|drawn| (now - drawn) as f64 > (frames - 0.5) * refresh)
}

/// A song, for telling one from the next.
fn song(player: &Player) -> (&str, &[String], Option<Duration>) {
    (&player.title, &player.artists, player.length)
}

impl Inner {
    fn send(&self, command: fn(String) -> Command) {
        let bus_name = self
            .player
            .borrow()
            .as_ref()
            .map(|player| player.bus_name.clone());
        if let Some(bus_name) = bus_name {
            self.services.mpris.send(command(bus_name));
        }
    }

    /// Shows `player`, or slides away without one, as it last was.
    fn show(self: &Rc<Self>, player: Option<Player>) {
        sliding::show(&self.pill, player.is_some());
        let Some(player) = player else {
            self.player.take();
            self.leave_frames();
            self.wake_after(None);
            return;
        };
        let before = self.player.replace(Some(player.clone()));
        let enters = before.is_none();
        if enters {
            self.cover.clear();
        }
        let new_song = before.as_ref().map(song) != Some(song(&player));
        if new_song {
            self.lyrics.take();
            self.better.take();
        }
        self.take_lyrics(&player);
        let other_cover = before.is_some_and(|before| before.cover != player.cover);
        if new_song || other_cover || self.cover.is_bare() {
            self.cover.set_cover(player.cover.as_ref());
        }
        if player.status == Status::Playing {
            self.pill.remove_css_class("paused");
        } else {
            self.pill.add_css_class("paused");
        }
        self.play_pause.set_icon_name(player.play_pause_icon());
        self.previous.set_sensitive(player.can_go_previous);
        self.next.set_sensitive(player.can_go_next);
        self.follow();
        if enters {
            self.words.settle();
        }
    }

    /// Takes the lyrics there are for what `player` plays. The line that
    /// shows stays to its end.
    fn take_lyrics(&self, player: &Player) {
        let found = Song::of(player).and_then(|song| {
            let state = &self.services.lyrics.state;
            state.with(|state| state.of(&song).cloned())
        });
        let found = found.unwrap_or_default();
        let waits = self
            .better
            .borrow()
            .as_ref()
            .map(|(_, better)| better == &found);
        if *self.lyrics.borrow() == found || waits == Some(true) {
            return;
        }
        let at = player.position.at(Instant::now());
        let shows = self.lyrics.borrow().at(at).is_some();
        if shows && found.next_change(Duration::ZERO).is_some() {
            let came = self.lyrics.borrow().last_change(at);
            self.better.replace(Some((came, found)));
        } else {
            self.better.take();
            self.lyrics.replace(found);
        }
    }

    /// Shows where the player is now, and again whenever that looks
    /// different.
    fn follow(self: &Rc<Self>) {
        let now = Instant::now();
        let (motion, next) = {
            let player = self.player.borrow();
            let Some(player) = &*player else {
                return;
            };
            let at = player.position.at(now);
            let at = player.length.map_or(at, |length| at.min(length));
            let steps = player
                .length
                .map(|length| (at.as_secs_f64() / length.as_secs_f64() * RING_STEPS as f64) as u32);
            self.cover.set_steps(steps.unwrap_or(0));

            let over = self
                .better
                .borrow()
                .as_ref()
                .is_some_and(|(came, _)| self.lyrics.borrow().last_change(at) != *came);
            if over && let Some((_, better)) = self.better.take() {
                self.lyrics.replace(better);
            }
            let lyrics = self.lyrics.borrow();
            let calm = !self.pill.settings().is_gtk_enable_animations();
            let motion = match lyrics.at(at) {
                Some(line) if calm => self.words.show(&line.text, Pace::Still),
                Some(line) => self.words.sing(line, at),
                None if calm => self.words.show(&player.title, Pace::Still),
                None => {
                    let shown = at.saturating_sub(lyrics.last_change(at));
                    self.words.show(&player.title, Pace::Round(shown))
                }
            };
            let ring = player
                .length
                .zip(steps)
                .map(|(length, steps)| length * (steps + 1) / RING_STEPS);
            let next = [ring, lyrics.next_change(at)].into_iter().flatten().min();
            let next = next.and_then(|next| player.position.until(next, now));
            if player.position.runs() {
                (motion, next)
            } else {
                (Motion::Rests, None)
            }
        };
        match motion {
            Motion::Scrolls => {
                self.wake_after(None);
                self.follow_frames();
            }
            Motion::Changes => {
                self.leave_frames();
                self.wake_after(Some(next.map_or(FRAME, |next| next.min(FRAME))));
            }
            Motion::Rests => {
                self.leave_frames();
                self.wake_after(next);
            }
        }
    }

    fn wake_after(self: &Rc<Self>, wait: Option<Duration>) {
        if let Some(wake) = self.wake.take() {
            wake.remove();
        }
        let Some(wait) = wait else {
            return;
        };
        let inner = Rc::downgrade(self);
        let wake = glib::timeout_add_local_once(wait.max(Duration::from_millis(1)), move || {
            if let Some(inner) = inner.upgrade() {
                inner.wake.take();
                inner.follow();
            }
        });
        self.wake.replace(Some(wake));
    }

    fn follow_frames(self: &Rc<Self>) {
        if self.tick.borrow().is_some() {
            return;
        }
        let inner = Rc::downgrade(self);
        let drawn = Cell::new(None);
        let tick = self.pill.add_tick_callback(move |_, clock| {
            let now = clock.frame_time();
            let (refresh, _) = clock.refresh_info(now);
            if is_due(drawn.get(), now, refresh)
                && let Some(inner) = inner.upgrade()
            {
                drawn.set(Some(now));
                inner.follow();
            }
            glib::ControlFlow::Continue
        });
        self.tick.replace(Some(tick));
    }

    fn leave_frames(&self) {
        if let Some(tick) = self.tick.take() {
            tick.remove();
        }
    }
}

fn control(controls: &gtk::Box, icon: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .focusable(false)
        .valign(gtk::Align::Center)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(label)]);
    controls.append(&button);
    button
}

/// Builds it for `row`, which it shares with the clock. While the pointer is
/// on either, neither moves for a line of another width.
pub fn build(
    services: &Rc<Services>,
    row: &gtk::Box,
    subscriptions: &mut Vec<Subscription>,
) -> gtk::Box {
    let (cover, words) = (Cover::new(), Words::new());
    let cover_button = gtk::Button::builder()
        .css_classes(["media-cover"])
        .child(&cover.widget)
        .focusable(false)
        .build();
    cover_button.update_property(&[gtk::accessible::Property::Label("Play or Pause")]);
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    content.set_margin_start(1);
    content.set_margin_end(12);
    content.append(&cover_button);
    content.append(&words.widget);

    let controls = gtk::Box::builder()
        .css_classes(["media-controls"])
        .spacing(1)
        .halign(gtk::Align::End)
        .margin_end(12)
        .build();
    let previous = control(&controls, "media-skip-backward-symbolic", "Previous");
    let play_pause = control(&controls, "media-playback-start-symbolic", "Play or Pause");
    let next = control(&controls, "media-skip-forward-symbolic", "Next");

    let overlay = gtk::Overlay::builder().child(&content).build();
    overlay.add_overlay(&controls);
    // Not a button, which could not have buttons inside.
    let pill = gtk::Box::builder()
        .css_classes(["panel-button", "media-button"])
        .visible(false)
        .build();
    pill.append(&overlay);

    let inner = Rc::new(Inner {
        services: Rc::clone(services),
        pill: pill.clone(),
        cover,
        words,
        previous,
        play_pause,
        next,
        player: RefCell::default(),
        lyrics: RefCell::default(),
        better: RefCell::default(),
        tick: RefCell::default(),
        wake: RefCell::default(),
    });
    connect_input(&inner, &cover_button);
    let pointer = gtk::EventControllerMotion::new();
    pointer.connect_contains_pointer_notify({
        let inner = Rc::downgrade(&inner);
        move |pointer| {
            if let Some(inner) = inner.upgrade() {
                inner.words.hold(pointer.contains_pointer());
                inner.follow();
            }
        }
    });
    row.add_controller(pointer);

    let show = {
        let inner = Rc::clone(&inner);
        move || {
            let services = &inner.services;
            let enabled = services.config.with(|config| config.panel.media);
            let player = services
                .mpris
                .state
                .with(|state| state.current().filter(|_| enabled).cloned());
            inner.show(player);
        }
    };
    show();
    subscriptions.push(
        services
            .mpris
            .state
            .select(|state| state.current().cloned(), {
                let show = show.clone();
                move |_| show()
            }),
    );
    subscriptions.push(services.lyrics.state.select(Clone::clone, {
        let show = show.clone();
        move |_| show()
    }));
    subscriptions.push(
        services
            .config
            .select(|config| config.panel.media, move |_| show()),
    );
    pill
}

fn connect_input(inner: &Rc<Inner>, cover: &gtk::Button) {
    let weak: Weak<Inner> = Rc::downgrade(inner);
    let sends = |button: &gtk::Button, command: fn(String) -> Command| {
        let inner = weak.clone();
        button.connect_clicked(move |_| {
            if let Some(inner) = inner.upgrade() {
                inner.send(command);
            }
        });
    };
    sends(cover, Command::PlayPause);
    sends(&inner.previous, Command::Previous);
    sends(&inner.play_pause, Command::PlayPause);
    sends(&inner.next, Command::Next);

    let pointer = gtk::EventControllerMotion::new();
    pointer.connect_contains_pointer_notify({
        let inner = weak.clone();
        move |pointer| {
            if let Some(inner) = inner.upgrade() {
                inner.words.make_way(pointer.contains_pointer());
            }
        }
    });
    inner.pill.add_controller(pointer);

    let click = gtk::GestureClick::builder().button(1).build();
    click.connect_pressed(|click, _, _, _| {
        if let Some(pill) = click.widget() {
            pill.set_state_flags(gtk::StateFlags::ACTIVE, false);
        }
    });
    click.connect_released(move |click, _, x, y| {
        let Some(pill) = click.widget() else {
            return;
        };
        pill.unset_state_flags(gtk::StateFlags::ACTIVE);
        let Some(inner) = weak.upgrade().filter(|_| pill.contains(x, y)) else {
            return;
        };
        let player = inner.player.borrow().clone();
        if let Some(player) = player {
            inner.services.menus.update(|menus| menus.close());
            inner.services.raise_player(&player);
        }
    });
    click.connect_cancel(|click, _| {
        if let Some(pill) = click.widget() {
            pill.unset_state_flags(gtk::StateFlags::ACTIVE);
        }
    });
    inner.pill.add_controller(click);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_leaves_out_whole_frames_of_fast_screens() {
        let drawn_in_a_second = |rate: i64| {
            let mut drawn = None;
            (0..rate)
                .map(|frame| frame * 1_000_000 / rate)
                .filter(|&now| {
                    let due = is_due(drawn, now, 1_000_000 / rate);
                    if due {
                        drawn = Some(now);
                    }
                    due
                })
                .count()
        };
        for (rate, drawn) in [
            (60, 60),
            (75, 75),
            (100, 50),
            (120, 60),
            (144, 72),
            (240, 60),
        ] {
            assert_eq!(drawn_in_a_second(rate), drawn, "at {rate} Hz");
        }
    }
}
