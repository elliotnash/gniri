// SPDX-License-Identifier: GPL-3.0-or-later

//! The Claude indicator, after the workspace dots: shown while Claude Code
//! sessions run. It turns orange with a count while sessions wait for the
//! user, and has a dot while a finished turn is unread. Clicking it opens
//! the Claude menu (`crate::claude::menu`).

use std::rc::Rc;
use std::time::Duration;

use gniri_core::Subscription;
use gniri_services::claude::State;
use gtk::glib;
use gtk::prelude::*;

use super::{button, set_checked, source};
use crate::menus::{ClaudeMenu, Menu};
use crate::services::Services;

/// How long the indicator's bounce lasts (`.claude-indicator.attention`).
const ATTENTION: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Look {
    shown: bool,
    waiting: usize,
    unread: bool,
    working: bool,
}

fn look(state: &State, enabled: bool) -> Look {
    Look {
        shown: enabled && !state.sessions.is_empty(),
        waiting: state.waiting(),
        unread: state.unread() > 0,
        working: state.working(),
    }
}

pub fn build(
    services: &Rc<Services>,
    output: Option<&str>,
    subscriptions: &mut Vec<Subscription>,
) -> gtk::Button {
    let icon = gtk::Image::builder()
        .icon_name("claude-symbolic")
        .css_classes(["system-status-icon"])
        .build();
    let count = gtk::Label::builder().css_classes(["claude-count"]).build();
    let dot = gtk::Box::builder()
        .css_classes(["claude-unread-dot"])
        .valign(gtk::Align::Center)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    content.append(&icon);
    content.append(&count);
    content.append(&dot);

    let button = button(&content);
    button.add_css_class("claude-indicator");
    button.update_property(&[gtk::accessible::Property::Label("Claude Code")]);
    button.connect_clicked({
        let (services, output) = (Rc::clone(services), output.map(str::to_owned));
        move |button| {
            if let Some(source) = source(button) {
                let menu = ClaudeMenu {
                    source,
                    keyboard: false,
                    unfold: None,
                };
                services
                    .menus
                    .update(|menus| menus.toggle_claude(menu, output.as_deref()));
            }
        }
    });

    let shown = Rc::new(std::cell::Cell::new(None::<Look>));
    let show = {
        let (button, services) = (button.clone(), Rc::downgrade(services));
        move || {
            let Some(services) = services.upgrade() else {
                return;
            };
            let enabled = services.config.with(|config| config.claude.enabled);
            let now = services.claude.state.with(|state| look(state, enabled));
            let before = shown.replace(Some(now));
            if before == Some(now) {
                return;
            }
            button.set_visible(now.shown);
            count.set_label(&now.waiting.to_string());
            count.set_visible(now.waiting > 0);
            dot.set_visible(now.unread && now.waiting == 0);
            for (class, on) in [
                ("waiting", now.waiting > 0),
                ("unread", now.unread),
                ("working", now.working),
            ] {
                if on {
                    button.add_css_class(class);
                } else {
                    button.remove_css_class(class);
                }
            }
            let more = before.is_some_and(|before| now.waiting > before.waiting);
            if more && button.is_mapped() {
                button.remove_css_class("attention");
                button.add_css_class("attention");
                let button = button.downgrade();
                glib::timeout_add_local_once(ATTENTION, move || {
                    if let Some(button) = button.upgrade() {
                        button.remove_css_class("attention");
                    }
                });
            }
        }
    };
    show();
    subscriptions.push(services.claude.state.subscribe({
        let show = show.clone();
        move |_| show()
    }));
    subscriptions.push(services.config.subscribe(move |_| show()));

    subscriptions.push(checked_under_menu(services, output, &button));
    button
}

/// Keeps `button` checked while the Claude menu is open under it: it also
/// opens under the computer-use indicator.
pub fn checked_under_menu(
    services: &Services,
    output: Option<&str>,
    button: &gtk::Button,
) -> Subscription {
    let output = output.map(str::to_owned);
    let weak = button.downgrade();
    services.menus.select(
        move |menus| {
            menus.is_open(Menu::Claude, output.as_deref())
                && weak
                    .upgrade()
                    .is_some_and(|button| menus.claude().map(|menu| menu.source) == source(&button))
        },
        {
            let button = button.clone();
            move |open| set_checked(&button, *open)
        },
    )
}
