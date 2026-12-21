// SPDX-License-Identifier: GPL-3.0-or-later

//! Keeps up with the applications that are installed, and those that run.

use std::rc::Rc;
use std::time::Duration;

use gniri_core::Subscription;
use gniri_services::{app_actions, apps};
use gtk::{gio, glib};

use crate::overview::icon;
use crate::services::Services;
use crate::timer::Timer;

/// How long an installation gets to write its other files, such as icons.
const SETTLE: Duration = Duration::from_secs(1);

/// Has the installed applications read again whenever they change.
pub fn watch_installed(services: &Rc<Services>) -> gio::AppInfoMonitor {
    let monitor = gio::AppInfoMonitor::get();
    let settle = Timer::default();
    monitor.connect_changed({
        let services = Rc::clone(services);
        move |_| {
            if settle.is_set() {
                return;
            }
            let services = Rc::clone(&services);
            settle.set(SETTLE, move || {
                icon::reload_theme();
                glib::spawn_future_local(async move {
                    refresh(Rc::clone(&services)).await;
                    services.find_search_providers();
                });
            });
        }
    });
    glib::spawn_future_local(refresh(Rc::clone(services)));
    monitor
}

async fn refresh(services: Rc<Services>) {
    // After one change GIO reports no other until its own list has been read.
    // Ours comes second, so that nothing is missed in between.
    let _ = gio::spawn_blocking(|| drop(gio::AppInfo::all())).await;
    services.apps.send(apps::Command::Refresh);
}

/// Has the applications that have windows asked what they export on the bus,
/// for their menus.
pub fn track_running(services: &Rc<Services>) -> Subscription {
    let running = |niri: &gniri_services::niri::State| {
        let windows = niri.windows.iter();
        let mut apps: Vec<String> = windows.filter_map(|window| window.app_id.clone()).collect();
        apps.sort_unstable();
        apps.dedup();
        apps
    };
    let services = Rc::clone(services);
    services.niri.clone().select(running, move |apps| {
        services
            .app_actions
            .send(app_actions::Command::Track(apps.clone()));
    })
}
