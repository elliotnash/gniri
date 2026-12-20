// SPDX-License-Identifier: GPL-3.0-or-later

//! The system status button, which opens the quick settings.

use std::rc::Rc;

use gniri_core::{Store, Subscription};
use gniri_services::caffeine;
use gtk::prelude::*;

use super::{button, open_on_click};
use crate::menus::PanelMenu;
use crate::services::Services;
use crate::style::pixels;
use crate::widgets::sliding;

fn with_icon() -> (gtk::Box, gtk::Image) {
    let icon = gtk::Image::builder()
        .css_classes(["system-status-icon"])
        .build();
    let indicator = sliding::row(0);
    indicator.add_css_class("panel-status-indicators-box");
    indicator.append(&icon);
    (indicator, icon)
}

/// An indicator with the icon `icon_name` says, hidden while there is none.
fn indicator<S: Clone + PartialEq + 'static>(
    state: &Store<S>,
    subscriptions: &mut Vec<Subscription>,
    icon_name: impl Fn(&S) -> Option<&'static str> + 'static,
) -> gtk::Box {
    let (indicator, icon) = with_icon();
    subscriptions.push(state.select(icon_name, {
        let indicator = indicator.clone();
        move |name| {
            sliding::show(&indicator, name.is_some());
            if let Some(name) = name {
                icon.set_icon_name(Some(name));
            }
        }
    }));
    indicator
}

/// The battery, or a power icon on a machine without one.
fn power(services: &Rc<Services>, subscriptions: &mut Vec<Subscription>) -> gtk::Box {
    let (indicator, icon) = with_icon();
    indicator.add_css_class("power-status");
    let percentage = gtk::Label::new(None);
    indicator.append(&percentage);
    let show = {
        let services = Rc::downgrade(services);
        move || {
            let Some(services) = services.upgrade() else {
                return;
            };
            let wanted = services
                .config
                .with(|config| config.panel.show_battery_percentage);
            services.power.state.with(|state| {
                let battery = state.battery.as_ref();
                sliding::show(&percentage, wanted && battery.is_some());
                match battery {
                    Some(battery) => {
                        icon.set_icon_name(Some(&battery.icon_name()));
                        percentage.set_label(&battery.label());
                    }
                    None => icon.set_icon_name(Some("system-shutdown-symbolic")),
                }
            });
        }
    };
    subscriptions.push(services.power.state.select(|state| state.battery.clone(), {
        let show = show.clone();
        move |_| show()
    }));
    subscriptions.push(services.config.select(
        |config| config.panel.show_battery_percentage,
        move |_| show(),
    ));
    indicator
}

/// A cup, and what is left of the timer.
fn awake(services: &Services, subscriptions: &mut Vec<Subscription>) -> gtk::Box {
    let indicator = indicator(&services.caffeine.state, subscriptions, |state| {
        (state.available && state.active()).then(|| caffeine::icon_name(true))
    });
    indicator.add_css_class("caffeine-status");
    let left = gtk::Label::new(None);
    indicator.append(&left);
    subscriptions.push(services.caffeine_left.observe(move |seconds| {
        sliding::show(&left, seconds.is_some());
        if let Some(seconds) = seconds {
            left.set_label(&caffeine::left_label(*seconds));
        }
    }));
    indicator
}

pub fn build(
    services: &Rc<Services>,
    output: Option<&str>,
    subscriptions: &mut Vec<Subscription>,
) -> gtk::Button {
    let indicators = sliding::row(pixels("panel-status-spacing"));
    indicators.add_css_class("panel-status-indicators-box");

    indicators.append(&awake(services, subscriptions));
    let microphone = indicator(&services.audio.state, subscriptions, |state| {
        let input = state.input.as_ref().filter(|_| state.shows_input())?;
        Some(input.icon_name())
    });
    microphone.add_css_class("privacy-indicator");
    indicators.append(&microphone);
    indicators.append(&indicator(
        &services.night_light.state,
        subscriptions,
        |state| state.on.then_some("night-light-symbolic"),
    ));
    indicators.append(&indicator(
        &services.network.state,
        subscriptions,
        |state| state.panel_icon_name(),
    ));
    indicators.append(&indicator(
        &services.network.state,
        subscriptions,
        |state| state.vpn_panel_icon_name(),
    ));
    indicators.append(&indicator(
        &services.do_not_disturb.state,
        subscriptions,
        |state| state.on.then_some("notifications-disabled-symbolic"),
    ));
    indicators.append(&indicator(
        &services.bluetooth.state,
        subscriptions,
        |state| {
            state
                .shows_indicator()
                .then_some("bluetooth-active-symbolic")
        },
    ));
    indicators.append(&indicator(&services.rfkill.state, subscriptions, |state| {
        state.shows_indicator().then_some("airplane-mode-symbolic")
    }));
    indicators.append(&indicator(&services.audio.state, subscriptions, |state| {
        Some(state.output.as_ref()?.icon_name())
    }));
    indicators.append(&indicator(&services.power.state, subscriptions, |state| {
        let profile = state.profile.filter(|profile| profile.shows_indicator())?;
        Some(profile.icon_name())
    }));
    indicators.append(&power(services, subscriptions));

    let button = button(&indicators);
    open_on_click(
        &button,
        PanelMenu::QuickSettings,
        services,
        output,
        subscriptions,
    );
    button
}
