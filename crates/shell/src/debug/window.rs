// SPDX-License-Identifier: GPL-3.0-or-later

//! `gniri debug-window`: a plain flat-coloured window.
//!
//! Tests need an ordinary application window to give a workspace something
//! on it, to go fullscreen, or to sit under a blurred surface.

use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

/// What the windows of a debug window call themselves when nothing else
/// is asked for.
const APP_ID: &str = "dev.gniri.DebugWindow";

/// `app_id` is the application the window says it belongs to: a test's
/// stand-in for a running application. With `busy` a sign before the title
/// changes that often.
pub fn run(
    colour: &str,
    app_id: Option<&str>,
    title: &str,
    busy: Option<Duration>,
    inhibit_idle: bool,
) -> glib::ExitCode {
    let Ok(colour) = gdk::RGBA::parse(colour) else {
        eprintln!("gniri: {colour:?} is not a colour");
        return glib::ExitCode::FAILURE;
    };
    let app = adw::Application::builder()
        .application_id(app_id.unwrap_or(APP_ID))
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let title = title.to_owned();
    app.connect_activate(move |app| {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&format!(
            "window.gniri-debug-window {{ background-color: {colour}; }}"
        ));
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().expect("GTK is initialised, so there is a display"),
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title(&title)
            .css_classes(["gniri-debug-window"])
            .decorated(false)
            .build();
        window.present();
        if inhibit_idle {
            hold_idleness_off();
        }
        if let Some(busy) = busy {
            let (window, title) = (window.downgrade(), title.clone());
            let mut signs = ["⠂", "⠐"].into_iter().cycle();
            glib::timeout_add_local(busy, move || match (window.upgrade(), signs.next()) {
                (Some(window), Some(sign)) => {
                    window.set_title(Some(&format!("{sign} {title}")));
                    glib::ControlFlow::Continue
                }
                _ => glib::ControlFlow::Break,
            });
        }
    });
    app.run_with_args::<&str>(&[])
}

/// The compositor gives it back when the process leaves the bus, and the
/// connection is shared, so it lasts as long as the window.
fn hold_idleness_off() {
    let held = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).and_then(|bus| {
        bus.call_sync(
            Some("org.freedesktop.ScreenSaver"),
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
            "Inhibit",
            Some(&("gniri debug window", "a test").to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
    });
    if let Err(error) = held {
        eprintln!("gniri: debug-window: cannot hold idleness off: {error}");
    }
}
