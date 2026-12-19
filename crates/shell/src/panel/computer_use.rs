// SPDX-License-Identifier: GPL-3.0-or-later

//! The computer-use indicator: an orange pill, shown while Claude Code
//! drives the desktop through niri-computer-use, beside the screen-sharing
//! one. It names what it did last, and opens the Claude menu, which can
//! stop it. Outlined while the lease waits for the user to allow it.

use std::rc::Rc;

use gniri_core::Subscription;
use gniri_services::claude::Lease;
use gtk::prelude::*;

use super::{button, source};
use crate::menus::ClaudeMenu;
use crate::services::Services;
use crate::widgets::sliding;

/// A tool's name as people read it: `type_text` is "type text".
pub fn tool_name(tool: &str) -> String {
    tool.replace('_', " ")
}

pub fn build(
    services: &Rc<Services>,
    output: Option<&str>,
    subscriptions: &mut Vec<Subscription>,
) -> gtk::Button {
    let icon = gtk::Image::from_icon_name("input-mouse-symbolic");
    let tool = gtk::Label::builder()
        .css_classes(["computer-use-tool"])
        .build();
    let content = sliding::row(0);
    content.append(&icon);
    content.append(&tool);

    let button = button(&content);
    button.add_css_class("computer-use-indicator");
    button.update_property(&[gtk::accessible::Property::Label(
        "Claude Is Using the Desktop",
    )]);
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

    let show = {
        let (button, services) = (button.clone(), Rc::downgrade(services));
        move || {
            let Some(services) = services.upgrade() else {
                return;
            };
            let enabled = services.config.with(|config| config.claude.enabled);
            let lease: Option<Lease> = services
                .claude
                .state
                .with(|state| state.computer_use.clone())
                .filter(|_| enabled);
            sliding::show(&button, lease.is_some());
            let Some(lease) = lease else {
                return;
            };
            if lease.pending {
                button.add_css_class("pending");
            } else {
                button.remove_css_class("pending");
            }
            let name = lease.tool.as_deref().map(tool_name);
            sliding::show(&tool, name.is_some());
            if let Some(name) = name {
                tool.set_label(&name);
            }
            button.set_tooltip_text(Some(if lease.pending {
                "Claude Asks to Use the Desktop"
            } else {
                "Claude Is Using the Desktop"
            }));
        }
    };
    show();
    subscriptions.push(
        services
            .claude
            .state
            .select(|state| state.computer_use.clone(), {
                let show = show.clone();
                move |_| show()
            }),
    );
    subscriptions.push(
        services
            .config
            .select(|config| config.claude.enabled, move |_| show()),
    );
    subscriptions.push(super::claude::checked_under_menu(services, output, &button));
    button
}
