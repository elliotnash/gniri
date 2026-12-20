// SPDX-License-Identifier: GPL-3.0-or-later

//! Notification banners: a small overlay surface under the panel of each
//! output, mapped only while it shows a notification, and the tray that
//! decides which notification that is and for how long. Port of
//! `MessageTray` in `js/ui/messageTray.js`.
//!
//! A banner fades out as a picture of itself, which takes the blur behind
//! it along ([`Frosted`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gniri_core::Subscription;
use gniri_services::notifications::{self, Command, Urgency};
use gtk::{cairo, gdk};
use gtk4_layer_shell::Layer;

use super::layer::{self, Anchor, Zone};
use crate::menus::Menu;
use crate::messages::{self, Message};
use crate::services::Services;
use crate::style::pixels;
use crate::timer::Timer;
use crate::widgets::frosted::{self, Frosted, Place};
use crate::widgets::motion::animated;

/// messageTray.js `ANIMATION_TIME`. The theme's transition on
/// `.notification-banner` lasts as long.
const ANIMATION_TIME: Duration = Duration::from_millis(200);
/// messageTray.js `NOTIFICATION_TIMEOUT`.
const NOTIFICATION_TIMEOUT: Duration = Duration::from_millis(4000);
/// messageTray.js `HIDE_TIMEOUT`: how long after the pointer left a banner
/// it goes away.
const HIDE_TIMEOUT: Duration = Duration::from_millis(200);

struct Surface {
    window: gtk::ApplicationWindow,
    /// `.gniri-banner-area`: the banner with room around it for its shadow.
    area: gtk::Box,
    /// Height of this output's panel right now, 0 without one: how far
    /// down the compositor has put the surface.
    panel_height: Box<dyn Fn() -> i32>,
    /// The banner that shows or fades out.
    banner: RefCell<Option<Frosted>>,
}

/// One output's banner surface.
#[derive(Clone)]
pub struct Banner {
    pub window: gtk::ApplicationWindow,
    surface: Rc<Surface>,
}

/// Builds the banner surface for `monitor`, unmapped. `panel_height` is
/// asked for the height of the output's panel whenever a banner goes.
pub fn build(
    app: &adw::Application,
    monitor: &gdk::Monitor,
    panel_height: impl Fn() -> i32 + 'static,
) -> Banner {
    // Top centre, below the panel.
    let window = layer::window(
        app,
        monitor,
        "banner",
        Layer::Overlay,
        Anchor::Top,
        Zone::Respect,
    );

    let area = gtk::Box::builder()
        .css_classes(["gniri-banner-area"])
        .build();
    window.set_child(Some(&area));
    frosted::prepare();

    let surface = Rc::new(Surface {
        window: window.clone(),
        area,
        panel_height: Box::new(panel_height),
        banner: RefCell::default(),
    });
    // Only the banner itself takes input, not the room for its shadow.
    // Worked out from the surface's size, which is known the moment the
    // compositor has placed it; the banner's own box is not until GTK has
    // laid the new content out, which is later.
    let margin = pixels("notification-banner-margin");
    let room = pixels("notification-banner-shadow-room");
    layer::take_input_in(&window, move |width, height| {
        cairo::RectangleInt::new(
            room + margin,
            margin,
            width - 2 * (room + margin),
            height - room - 2 * margin,
        )
    });
    Banner { window, surface }
}

impl Surface {
    /// Unmaps the surface with its banner: one with nothing to draw is never
    /// repainted (docs/DECISIONS.md, S3).
    fn clear(&self) {
        self.window.set_visible(false);
        if let Some(banner) = self.banner.take() {
            self.area.remove(&banner);
        }
    }
}

impl Banner {
    /// Maps the surface with `banner` on it.
    fn show(&self, banner: &Frosted) {
        let surface = &self.surface;
        surface.clear();
        surface.area.append(banner);
        surface.banner.replace(Some(banner.clone()));
        banner.present(&surface.window);
    }

    /// Fades the banner out (or drops it at once) and unmaps the surface,
    /// then calls `done`.
    fn hide(&self, animate: bool, done: impl FnOnce() + 'static) {
        let surface = Rc::clone(&self.surface);
        let banner = surface.banner.borrow().clone();
        match banner {
            Some(banner) if animate => {
                // The panel keeps its height to itself.
                let below = (surface.panel_height)();
                banner.fade_out(Place::Top { below }, ANIMATION_TIME, move || {
                    surface.clear();
                    done();
                });
            }
            _ => {
                surface.clear();
                done();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Hidden,
    Shown,
    Hiding,
}

/// The banner that is up.
struct Showing {
    banner: Banner,
    message: Message,
    shown: notifications::Banner,
    critical: bool,
}

struct Inner {
    services: Rc<Services>,
    /// The surface of the output a new banner goes to.
    surface: Box<dyn Fn() -> Option<Banner>>,
    phase: Cell<Phase>,
    showing: RefCell<Option<Showing>>,
    /// Runs while the banner has time left on screen.
    timeout: Timer,
    /// Runs after the pointer left the banner.
    left_timeout: Timer,
    /// The banner's time is up.
    timed_out: Cell<bool>,
    pointer_in: Cell<bool>,
}

/// Shows the notifications that ask for a banner, one at a time. Dropping
/// it stops that.
pub struct Tray {
    _inner: Rc<Inner>,
    _subscriptions: Vec<Subscription>,
}

impl Inner {
    /// `MessageTray._showNotificationCompleted`: a banner stays four
    /// seconds after it has slid in; a critical one until it is dealt with.
    fn start_timeout(self: &Rc<Self>, critical: bool) {
        self.timeout.cancel();
        self.timed_out.set(false);
        if critical {
            return;
        }
        let slide = if animated() {
            ANIMATION_TIME
        } else {
            Duration::ZERO
        };
        self.timeout.set(slide + NOTIFICATION_TIMEOUT, {
            let inner = Rc::downgrade(self);
            move || {
                if let Some(inner) = inner.upgrade() {
                    inner.timed_out.set(true);
                    inner.update();
                }
            }
        });
    }

    /// `MessageTray._onNotificationHoverChanged`
    fn hover_changed(self: &Rc<Self>, hovered: bool) {
        // A banner that is on its way out is left by the pointer as its
        // surface goes; that must not count against the next one.
        if self.phase.get() != Phase::Shown {
            return;
        }
        self.left_timeout.cancel();
        if hovered {
            self.pointer_in.set(true);
            self.update();
            return;
        }
        // Wait a little before hiding, in case the pointer comes back.
        self.left_timeout.set(HIDE_TIMEOUT, {
            let inner = Rc::downgrade(self);
            move || {
                if let Some(inner) = inner.upgrade() {
                    // `_onNotificationLeftTimeout`: having been looked at,
                    // the banner has no more time to wait out.
                    inner.pointer_in.set(false);
                    inner.timeout.cancel();
                    inner.timed_out.set(true);
                    inner.update();
                }
            }
        });
    }

    fn show(self: &Rc<Self>, shown: notifications::Banner) {
        let Some(banner) = (self.surface)() else {
            // No output to show it on. Its turn is over all the same, or
            // nothing after it would ever get one; it stays in the list.
            self.services.notifications.send(Command::BannerHidden);
            return;
        };
        let found = self
            .services
            .notifications
            .state
            .with(|state| messages::find(state, shown.id));
        let Some((source, notification)) = found else {
            return;
        };

        let message = messages::notification_message(&self.services, shown.id, || false, || {});
        message.root().add_css_class("notification-banner");
        message.root().frost(pixels("bms-banner-radius"));
        message.set_expand_button_visible(false);
        let now = self.services.time.get();
        messages::show_notification(&message, &source, &notification, &now);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter({
            let inner = Rc::downgrade(self);
            move |_, _, _| {
                if let Some(inner) = inner.upgrade() {
                    inner.hover_changed(true);
                }
            }
        });
        motion.connect_leave({
            let inner = Rc::downgrade(self);
            move |_| {
                if let Some(inner) = inner.upgrade() {
                    inner.hover_changed(false);
                }
            }
        });
        message.root().add_controller(motion);

        let critical = notification.urgency == Urgency::Critical;
        // `_updateShowingNotification`: critical notifications show in
        // full from the start.
        if critical {
            message.expand();
        }
        banner.show(message.root());
        // `_updateShowingNotification`: its sound plays as it shows.
        if let Some(sound) = &notification.sound {
            crate::sound::play(&self.services, sound);
        }
        self.pointer_in.set(false);
        self.left_timeout.cancel();
        self.start_timeout(critical);
        self.showing.replace(Some(Showing {
            banner,
            message,
            shown,
            critical,
        }));
        self.phase.set(Phase::Shown);
    }

    /// Takes the banner down. `tell` says whether the notification is still
    /// there to be told its banner is over.
    fn hide(self: &Rc<Self>, animate: bool, tell: bool) {
        let Some(showing) = self.showing.take() else {
            return;
        };
        self.timeout.cancel();
        self.left_timeout.cancel();
        self.phase.set(Phase::Hiding);
        showing.banner.hide(animate, {
            let inner = Rc::clone(self);
            // Kept until the banner is gone: its widgets are fading.
            let message = showing.message;
            move || {
                drop(message);
                inner.phase.set(Phase::Hidden);
                inner.pointer_in.set(false);
                if tell {
                    inner.services.notifications.send(Command::BannerHidden);
                }
                inner.update();
            }
        });
    }

    /// `MessageTray._updateState`: all of what happens when is decided
    /// here; everything else only records what changed and calls this.
    fn update(self: &Rc<Self>) {
        let (wanted, waiting) = self
            .services
            .notifications
            .state
            .with(|state| (state.banner, !state.queue.is_empty()));
        // `Main.messageTray.bannerBlocked`: no banners over the list they
        // would end up in, nor under the lock screen, which lists what
        // was not seen.
        let blocked = self.services.menus.with(|menus| {
            menus
                .open
                .as_ref()
                .is_some_and(|open| open.menu == Menu::DateMenu)
        }) || self.services.session.state.with(|session| session.locked);

        match self.phase.get() {
            Phase::Hidden => match wanted {
                Some(shown) if blocked => {
                    // Its turn came just as the list opened over it.
                    let _ = shown;
                    self.services.notifications.send(Command::BannerHidden);
                }
                Some(shown) => self.show(shown),
                None if waiting && !blocked => {
                    self.services.notifications.send(Command::ShowNextBanner);
                }
                None => {}
            },
            Phase::Shown => {
                let (shown, critical, expanded) = match &*self.showing.borrow() {
                    Some(showing) => (
                        showing.shown,
                        showing.critical,
                        showing.message.is_expanded(),
                    ),
                    None => return,
                };
                match wanted {
                    // The notification is gone: so is its banner, at once.
                    None => self.hide(false, false),
                    Some(now) if now.id != shown.id => self.hide(false, false),
                    Some(_) if blocked => self.hide(false, true),
                    Some(now) if now.updates != shown.updates => {
                        // It changed: show the new text and start its time
                        // over.
                        let found = self
                            .services
                            .notifications
                            .state
                            .with(|state| messages::find(state, now.id));
                        if let (Some((source, notification)), Some(showing)) =
                            (found, &mut *self.showing.borrow_mut())
                        {
                            let time = self.services.time.get();
                            messages::show_notification(
                                &showing.message,
                                &source,
                                &notification,
                                &time,
                            );
                            showing.shown = now;
                            showing.critical = notification.urgency == Urgency::Critical;
                            let critical = showing.critical;
                            self.start_timeout(critical);
                        }
                    }
                    Some(_) => {
                        let expired = self.timed_out.get() && !critical && !self.pointer_in.get();
                        if expired {
                            self.hide(true, true);
                        } else if self.pointer_in.get() && !expanded {
                            // `_expandBanner`
                            if let Some(showing) = &*self.showing.borrow() {
                                showing.message.expand();
                            }
                        }
                    }
                }
            }
            // `hide` calls back when it is done.
            Phase::Hiding => {}
        }
    }
}

impl Tray {
    /// To be called when outputs went away: a banner that was up on one of
    /// them is over, and the next gets its turn elsewhere.
    pub fn outputs_changed(&self) {
        let orphaned = self
            ._inner
            .showing
            .borrow()
            .as_ref()
            .is_some_and(|showing| !showing.banner.window.is_realized());
        if orphaned {
            self._inner.hide(false, true);
        }
    }

    /// Starts showing banners. `surface` is asked for the output's surface
    /// each time a banner is about to appear.
    pub fn start(services: &Rc<Services>, surface: impl Fn() -> Option<Banner> + 'static) -> Self {
        let inner = Rc::new(Inner {
            services: Rc::clone(services),
            surface: Box::new(surface),
            phase: Cell::new(Phase::Hidden),
            showing: RefCell::new(None),
            timeout: Timer::default(),
            left_timeout: Timer::default(),
            timed_out: Cell::new(false),
            pointer_in: Cell::new(false),
        });
        let update = |inner: &Rc<Inner>| {
            let inner = Rc::downgrade(inner);
            move || {
                if let Some(inner) = inner.upgrade() {
                    inner.update();
                }
            }
        };
        let subscriptions = vec![
            services
                .notifications
                .state
                .select(|state| (state.banner, !state.queue.is_empty()), {
                    let update = update(&inner);
                    move |_| update()
                }),
            services
                .menus
                .select(|menus| menus.open.as_ref().map(|open| open.menu), {
                    let update = update(&inner);
                    move |_| update()
                }),
            services.session.state.select(|session| session.locked, {
                let update = update(&inner);
                move |_| update()
            }),
        ];
        Self {
            _inner: inner,
            _subscriptions: subscriptions,
        }
    }
}
