// SPDX-License-Identifier: GPL-3.0-or-later

//! The top bar's contents. Port of `js/ui/panel.js`.
//!
//! Layout as in GNOME's user session: activities on the left, the clock in
//! the centre, and on the right the screen-sharing indicator, the keyboard
//! layout and the system status button. Before those, the applications'
//! indicators, which GNOME shows only with its AppIndicator extension, and
//! before the clock what is playing, which GNOME does not show.

mod activities;
mod arrow;
mod claude;
mod clock;
mod computer_use;
mod keyboard;
mod marker;
mod media;
mod screencast;
mod status;
pub mod tray;

use std::rc::Rc;

use gniri_core::Subscription;
use gniri_services::claude::Attention;
use gtk::prelude::*;

use crate::menus::PanelMenu;
use crate::services::Services;
use crate::widgets::boxpointer::Rect;
use crate::widgets::set_class;
use crate::widgets::sliding;

pub use computer_use::tool_name as computer_use_tool;
pub use tray::open_menu as open_tray_menu;

/// The bar and what keeps it up to date. Dropping it stops the updates.
pub struct Bar {
    pub widget: gtk::CenterBox,
    /// What Claude Code's menu and cards open under.
    pub claude: gtk::Button,
    _subscriptions: Vec<Subscription>,
}

/// Builds the bar for the output called `output` (its connector name).
pub fn build(services: &Rc<Services>, output: Option<&str>) -> Bar {
    let mut subscriptions = Vec::new();

    let side = |name: &str| {
        let side = sliding::row(0);
        side.set_widget_name(name);
        side
    };
    let (left, centre, right) = (side("panelLeft"), side("panelCenter"), side("panelRight"));

    left.append(&activities::build(services, output, &mut subscriptions));
    let claude = claude::build(services, output, &mut subscriptions);
    left.append(&claude);
    // What is playing goes before the clock and over the padding there, where
    // it has to come after it as a child to get the pointer.
    centre.set_direction(match gtk::Widget::default_direction() {
        gtk::TextDirection::Rtl => gtk::TextDirection::Ltr,
        _ => gtk::TextDirection::Rtl,
    });
    centre.append(&clock::build(services, output, &mut subscriptions));
    centre.append(&media::build(services, &centre, &mut subscriptions));
    right.append(&tray::build(services, output, &mut subscriptions));
    right.append(&screencast::build(services, &mut subscriptions));
    right.append(&computer_use::build(services, output, &mut subscriptions));
    right.append(&keyboard::build(services, &mut subscriptions));
    right.append(&status::build(services, output, &mut subscriptions));

    let bar = gtk::CenterBox::builder()
        .name("panel")
        .css_classes(["gniri-panel"])
        .start_widget(&left)
        .center_widget(&centre)
        .end_widget(&right)
        .build();

    // Transparent while the overview is open, like `#panel:overview`.
    subscriptions.push(services.niri.select(|niri| niri.overview_open, {
        let bar = bar.clone();
        move |open| {
            set_class(&bar, "overview", *open);
        }
    }));

    Bar {
        widget: bar,
        claude,
        _subscriptions: subscriptions,
    }
}

/// A `.panel-button`: the pill-shaped button every panel item is.
fn button(child: &impl IsA<gtk::Widget>) -> gtk::Button {
    gtk::Button::builder()
        .css_classes(["panel-button"])
        .child(child)
        // The panel takes no keyboard focus yet.
        .focusable(false)
        .build()
}

/// Where `widget` is on the panel's surface, which starts at the output's
/// corner, as the stage takes it. Where it will be, while the bar moves.
pub fn source(widget: &impl IsA<gtk::Widget>) -> Option<Rect> {
    let bounds = sliding::at_rest(widget)?;
    let (x, y) = (bounds.x().floor(), bounds.y().floor());
    Some(Rect {
        x: x as i32,
        y: y as i32,
        width: (bounds.x() + bounds.width() - x).ceil() as i32,
        height: (bounds.y() + bounds.height() - y).ceil() as i32,
    })
}

/// Gives what stands for a Claude Code session the look of what the session
/// wants: `.claude-waiting` or `.claude-finished`.
fn mark(widget: &impl IsA<gtk::Widget>, attention: Attention) {
    for (class, wanted) in [
        ("claude-waiting", Attention::Waiting),
        ("claude-finished", Attention::Finished),
    ] {
        set_class(widget, class, attention == wanted);
    }
}

/// Has a click on `button` open `menu`, or close it, and the button look
/// pressed while it is open.
fn open_on_click(
    button: &gtk::Button,
    menu: PanelMenu,
    services: &Rc<Services>,
    output: Option<&str>,
    subscriptions: &mut Vec<Subscription>,
) {
    let output: Option<String> = output.map(str::to_owned);
    button.connect_clicked({
        let (services, output) = (Rc::clone(services), output.clone());
        move |_| {
            services
                .menus
                .update(|menus| menus.toggle(menu, output.as_deref()));
        }
    });
    subscriptions.push(services.menus.select(
        move |menus| menus.is_open(menu, output.as_deref()),
        {
            let button = button.clone();
            move |open| set_checked(&button, *open)
        },
    ));
}

/// Sets or clears the `:checked` look GNOME gives a panel button whose menu
/// (or the overview) is open.
fn set_checked(button: &gtk::Button, checked: bool) {
    if checked {
        button.set_state_flags(gtk::StateFlags::CHECKED, false);
    } else {
        button.unset_state_flags(gtk::StateFlags::CHECKED);
    }
}
