// SPDX-License-Identifier: GPL-3.0-or-later

//! The Claude indicator, after the workspace dots: shown while Claude Code
//! sessions run. Clicking it opens the Claude menu (`crate::claude::menu`).
//! The dots and the arrows beside them say where a session wants the user;
//! this says it only for one whose terminal gniri cannot find. A ring round
//! its icon shows how much of the plan's limits is used, and a percentage
//! beside it may too.

use std::rc::Rc;

use gniri_core::Subscription;
use gniri_services::claude::Attention;
use gtk::prelude::*;

use super::marker::{ICON, Marker};
use super::ring::UsageRing;
use super::{button, mark, set_checked, source};
use crate::claude::place::{self, Place};
use crate::claude::usage::{self, Ring};
use crate::menus::{ClaudeMenu, Menu};
use crate::services::Services;
use crate::widgets::set_class;
use crate::widgets::sliding;

pub fn build(
    services: &Rc<Services>,
    output: Option<&str>,
    subscriptions: &mut Vec<Subscription>,
) -> gtk::Button {
    let icon = gtk::Image::builder()
        .icon_name("claude-symbolic")
        .css_classes(["system-status-icon"])
        .build();
    let ring = UsageRing::new(&icon);
    let marker = Marker::icon(&ring, &[], ICON);
    let percent = gtk::Label::builder()
        .css_classes(["claude-usage-percent"])
        .build();
    let row = sliding::row(0);
    row.append(&marker);
    row.append(&percent);
    let button = button(&row);
    button.add_css_class("claude-indicator");
    button.update_property(&[gtk::accessible::Property::Label("Claude Code")]);
    subscriptions.push(open_menu_on_click(&button, services, output));

    let show = {
        let (button, services) = (button.clone(), Rc::downgrade(services));
        move || {
            let Some(services) = services.upgrade() else {
                return;
            };
            let config = services.config.with(|config| config.claude.clone());
            let now = services.unix_now();
            services.claude.state.with(|state| {
                sliding::show(&button, config.enabled && !state.sessions.is_empty());
                set_class(&button, "working", state.working());
                ring.set_ring(match config.usage_ring {
                    true => Ring::of(&state.usage, now, &config),
                    false => Ring::default(),
                });
                let shown = usage::percent(&state.usage, now, config.usage_percent);
                sliding::show(&percent, shown.is_some());
                if let Some(shown) = shown {
                    percent.set_label(&format!("{shown:.0}%"));
                }
            });
        }
    };
    subscriptions.push(services.claude.state.subscribe({
        let show = show.clone();
        move |_| show()
    }));
    subscriptions.push(services.config.select(|config| config.claude.clone(), {
        let show = show.clone();
        move |_| show()
    }));
    // A limit that resets is empty until a session says otherwise.
    subscriptions.push(
        services
            .time
            .select(|time| (time.hour, time.minute), move |_| show()),
    );
    subscriptions.extend(place::follow(services, output, {
        let button = button.clone();
        move |wants| {
            let attention = wants
                .get(&Place::Unknown)
                .map_or(Attention::None, |want| want.attention);
            mark(&button, attention);
            marker.set_attention(attention);
        }
    }));
    button
}

/// Has a click on `button` open the Claude menu under it, or close it, and the
/// button look pressed while the menu is open under it and not another.
pub fn open_menu_on_click(
    button: &gtk::Button,
    services: &Rc<Services>,
    output: Option<&str>,
) -> Subscription {
    let output = output.map(str::to_owned);
    button.connect_clicked({
        let (services, output) = (Rc::clone(services), output.clone());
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
    let weak = button.downgrade();
    services.menus.select(
        move |menus| {
            let Some(Menu::Claude(menu)) = menus.on(output.as_deref()) else {
                return false;
            };
            weak.upgrade()
                .is_some_and(|button| source(&button) == Some(menu.source))
        },
        {
            let button = button.clone();
            move |open| set_checked(&button, *open)
        },
    )
}
