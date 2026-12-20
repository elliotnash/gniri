// SPDX-License-Identifier: GPL-3.0-or-later

//! How many frames each surface has drawn and what they took on the main
//! thread, for `cargo xtask bench`. Nothing is counted until first asked.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use gtk::prelude::*;
use gtk4_layer_shell::LayerShell;
use serde::Serialize;

use super::dump::SESSION_LOCK_CLASS;

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Cost {
    pub frames: u32,
    /// Style, size and place of the widgets, in microseconds.
    pub layout: u64,
    /// Snapshots and handing them to the renderer.
    pub paint: u64,
    /// The longest single frame.
    pub longest: u64,
}

type Costs = Rc<RefCell<BTreeMap<String, Cost>>>;

thread_local! {
    static COSTS: RefCell<Option<Costs>> = const { RefCell::new(None) };
}

/// What was drawn since this was last asked.
pub fn take(app: &impl IsA<gtk::Application>) -> BTreeMap<String, Cost> {
    let costs = COSTS.with_borrow_mut(|costs| {
        Rc::clone(costs.get_or_insert_with(|| {
            let costs = Costs::default();
            for window in app.windows() {
                follow(&window, &costs);
            }
            let added = Rc::clone(&costs);
            app.connect_window_added(move |_, window| follow(window, &added));
            costs
        }))
    });
    costs.take()
}

fn follow(window: &gtk::Window, costs: &Costs) {
    if window.is_realized() {
        count(window, costs);
    }
    let costs = Rc::clone(costs);
    window.connect_realize(move |window| count(window, &costs));
}

fn name(window: &gtk::Window) -> String {
    let layer = !window.has_css_class(SESSION_LOCK_CLASS) && window.is_layer_window();
    layer
        .then(|| window.namespace())
        .flatten()
        .map_or_else(|| window.widget_name().into(), Into::into)
}

fn count(window: &gtk::Window, costs: &Costs) {
    let Some(clock) = window.frame_clock() else {
        return;
    };
    let name = name(window);
    let began = Rc::new(Cell::new(Instant::now()));
    let laid_out = Rc::new(Cell::new(None));
    clock.connect_before_paint({
        let (began, laid_out) = (Rc::clone(&began), Rc::clone(&laid_out));
        move |_| {
            began.set(Instant::now());
            laid_out.set(None);
        }
    });
    // Connected after GTK's own handler of the phase, so it runs once the
    // layout is done.
    clock.connect_layout({
        let laid_out = Rc::clone(&laid_out);
        move |_| laid_out.set(Some(Instant::now()))
    });
    let costs = Rc::clone(costs);
    clock.connect_paint(move |_| {
        let (began, now) = (began.get(), Instant::now());
        let laid_out = laid_out.get().unwrap_or(began);
        let micros = |from: Instant, to: Instant| (to - from).as_micros() as u64;
        let mut costs = costs.borrow_mut();
        let cost = costs.entry(name.clone()).or_default();
        cost.frames += 1;
        cost.layout += micros(began, laid_out);
        cost.paint += micros(laid_out, now);
        cost.longest = cost.longest.max(micros(began, now));
    });
}
