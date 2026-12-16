// SPDX-License-Identifier: GPL-3.0-or-later

//! Keeps the user's GTK styling out of gniri.
//!
//! GTK loads `~/.config/gtk-4.0/gtk.css` into every process, above
//! whatever the application installs. Desktops and theme scripts write
//! whole themes there, made for application windows: on gniri's widgets
//! they change shapes, sizes and colours. GTK has no setting against it and
//! does not hand out the provider it loads the file into, so this listens
//! for the stylesheets that come in while GTK starts and takes them out
//! again.

use std::cell::RefCell;

use glib::translate::IntoGlib;
use glib::{ffi, gobject_ffi};
use gtk::glib::subclass::SignalId;
use gtk::prelude::*;
use gtk::{gdk, glib};

/// What a `GtkStyleProvider` emits when its styles have changed, such as
/// after loading a file. Private to GTK: if it goes, the user's styles are
/// back, and nothing else is lost.
const CHANGED: &str = "gtk-private-changed";

thread_local! {
    /// The stylesheets loaded while GTK started.
    static LOADED: RefCell<Vec<gtk::CssProvider>> = const { RefCell::new(Vec::new()) };
}

/// Starts GTK without the stylesheets it takes from outside. To be called
/// before anything else starts GTK, and before libadwaita starts.
///
/// GTK loads two: the user's, and the GTK theme's. The theme can go as
/// well, since libadwaita puts an empty one in its place and then adds its
/// own styles, which this does not see.
pub fn init_gtk_without() {
    let listener = Listener::new();
    // Without a display there is nothing to style. The application says so
    // when it starts, so this need not.
    if gtk::init().is_err() {
        return;
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    // Creating the settings is what loads the stylesheets.
    let _ = gtk::Settings::for_display(&display);
    drop(listener);

    for provider in LOADED.take() {
        gtk::style_context_remove_provider_for_display(&display, &provider);
    }
}

/// Puts every stylesheet that is loaded into [`LOADED`], while it lives.
///
/// An emission hook hears a signal of every object, which is the one way
/// to an object nobody hands out. glib-rs does not wrap them, hence the
/// `unsafe`.
struct Listener {
    hook: Option<(SignalId, std::ffi::c_ulong)>,
}

#[expect(unsafe_code)]
impl Listener {
    fn new() -> Self {
        let interface = gtk::StyleProvider::static_type();
        // The interface has its signals once it is initialised, which
        // holding a reference does. It is never given back: GTK needs the
        // interface for as long as it runs.
        //
        // SAFETY: `interface` is a registered interface type.
        unsafe { gobject_ffi::g_type_default_interface_ref(interface.into_glib()) };
        let hook = SignalId::lookup(CHANGED, interface).map(|signal| {
            // SAFETY: the signal exists, takes hooks (it is not
            // G_SIGNAL_NO_HOOKS) and has no detail. `loaded` has the
            // signature of a hook and takes no data that would have to
            // outlive it.
            let hook = unsafe {
                gobject_ffi::g_signal_add_emission_hook(
                    signal.into_glib(),
                    0,
                    Some(loaded),
                    std::ptr::null_mut(),
                    None,
                )
            };
            (signal, hook)
        });
        if hook.is_none() {
            eprintln!("gniri: this GTK does not tell of its stylesheets; the user's stays");
        }
        Self { hook }
    }
}

#[expect(unsafe_code)]
impl Drop for Listener {
    fn drop(&mut self) {
        if let Some((signal, hook)) = self.hook.take() {
            // SAFETY: `hook` was added to this signal and is removed once.
            unsafe { gobject_ffi::g_signal_remove_emission_hook(signal.into_glib(), hook) };
        }
    }
}

/// The emission hook. Returns whether it is to stay.
#[expect(unsafe_code)]
unsafe extern "C" fn loaded(
    _hint: *mut gobject_ffi::GSignalInvocationHint,
    _n_values: std::ffi::c_uint,
    values: *const gobject_ffi::GValue,
    _data: ffi::gpointer,
) -> ffi::gboolean {
    // SAFETY: GLib calls this with the emission's values, of which the
    // first is always the object that emits. `glib::Value` is a transparent
    // wrapper of `GValue`, and is only borrowed.
    let emitter = unsafe { &*values.cast::<glib::Value>() };
    if let Ok(provider) = emitter.get::<gtk::CssProvider>() {
        LOADED.with_borrow_mut(|loaded| {
            if !loaded.contains(&provider) {
                loaded.push(provider);
            }
        });
    }
    true.into_glib()
}
