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
            // `then` may have set this timer to something else, or cancelled it.
            let is_over = glib::main_current_source().is_none_or(|own| own.is_destroyed());
            if flow.is_break() && !is_over {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeat_that_sets_its_timer_anew_leaves_one_that_can_be_cancelled() {
        let context = glib::MainContext::default();
        let _own = context.acquire().unwrap();
        let timer = Rc::new(Timer::default());
        let (again, rang) = (Rc::downgrade(&timer), Rc::new(Cell::new(0)));
        let rings = Rc::clone(&rang);
        timer.repeat(Duration::ZERO, move || {
            rings.set(rings.get() + 1);
            let rings = Rc::clone(&rings);
            if let Some(timer) = again.upgrade() {
                timer.set(Duration::ZERO, move || rings.set(rings.get() + 100));
            }
            glib::ControlFlow::Break
        });
        while rang.get() == 0 {
            context.iteration(true);
        }
        assert!(timer.is_set());
        timer.cancel();
        while context.iteration(false) {}
        assert_eq!(rang.get(), 1);
    }
}
