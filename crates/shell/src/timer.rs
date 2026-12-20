// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;

/// Runs something later, unless it is set to something else, cancelled or
/// dropped first.
#[derive(Default)]
pub struct Timer(Rc<Cell<Option<glib::SourceId>>>);

impl Timer {
    pub fn set(&self, wait: Duration, then: impl FnOnce() + 'static) {
        self.cancel();
        let running = Rc::clone(&self.0);
        self.0.set(Some(glib::timeout_add_local_once(wait, move || {
            // Over already: GLib aborts if it is removed again.
            running.take();
            then();
        })));
    }

    /// Runs `then` every `period` until it returns `Break`.
    pub fn repeat(&self, period: Duration, mut then: impl FnMut() -> glib::ControlFlow + 'static) {
        self.cancel();
        let running = Rc::clone(&self.0);
        self.0.set(Some(glib::timeout_add_local(period, move || {
            let flow = then();
            if flow.is_break() {
                running.take();
            }
            flow
        })));
    }

    pub fn cancel(&self) {
        if let Some(source) = self.0.take() {
            source.remove();
        }
    }

    pub fn is_set(&self) -> bool {
        let source = self.0.take();
        let set = source.is_some();
        self.0.set(source);
        set
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.cancel();
    }
}
