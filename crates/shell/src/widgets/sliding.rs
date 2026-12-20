// SPDX-License-Identifier: GPL-3.0-or-later

//! The layout of a row whose children slide over to make room for one that
//! comes and to close up after one that goes. The one that comes or goes
//! grows or shrinks meanwhile, as GNOME's workspace dots do, and a label
//! whose text changes takes its new width the same way.
//!
//! A row in a row needs no more: the outer one follows the inner one's
//! width as it changes.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene};

/// As GNOME's workspace switch, which the workspace dots move with.
const DURATION: Duration = Duration::from_millis(250);
/// What a bar is given this soon after it shows was there before it.
const QUIET: Duration = Duration::from_secs(1);

/// A number on its way to another.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Moving {
    from: f64,
    to: f64,
    now: f64,
    /// The frame it set off at, in microseconds, once there was one.
    start: Option<i64>,
}

impl Moving {
    fn at(value: f64) -> Self {
        Self {
            from: value,
            to: value,
            now: value,
            start: None,
        }
    }

    fn go(&mut self, to: f64, animate: bool) {
        if !animate {
            *self = Self::at(to);
        } else if self.to != to {
            *self = Self {
                from: self.now,
                to,
                now: self.now,
                start: None,
            };
        }
    }

    fn moves(&self) -> bool {
        self.from != self.to
    }

    fn advance(&mut self, time: i64, duration: f64) {
        if !self.moves() {
            return;
        }
        let start = *self.start.get_or_insert(time);
        let left = 1.0 - ((time - start) as f64 / duration).clamp(0.0, 1.0);
        if left == 0.0 {
            *self = Self::at(self.to);
        } else {
            // Ease out, cubic.
            self.now = self.to - (self.to - self.from) * left.powi(3);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leaving {
    /// To be hidden once it has shrunk away.
    Hide,
    /// To be taken out of the row.
    Remove,
}

struct Slot<K> {
    /// Unset once the child is gone from the row and only its room is
    /// left.
    key: Option<K>,
    width: Moving,
    /// 0 for a child that is not there, 1 for one that is.
    presence: Moving,
    /// How far the child still is from where a change of order put it.
    offset: Moving,
    leaving: Option<Leaving>,
    /// How much larger the child is drawn than its room.
    zoom: f64,
    placed: Placed,
}

/// Where a child was last put, from the row's start.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placed {
    start: f64,
    scale: f64,
}

impl<K> Slot<K> {
    /// In whole pixels, so that what moves the same on both sides of a
    /// child leaves it where it is.
    fn room(&self, spacing: f64) -> f64 {
        ((self.width.now + spacing) * self.presence.now).round()
    }

    fn room_at_rest(&self, spacing: f64) -> f64 {
        (self.width.to + spacing) * self.presence.to
    }

    fn moves(&self) -> bool {
        self.width.moves() || self.presence.moves() || self.offset.moves() || self.leaving.is_some()
    }
}

/// What a child is as the row is laid out.
struct Child<K> {
    key: K,
    visible: bool,
    width: f64,
    /// Nothing else eases its width.
    text: bool,
}

struct Row<K> {
    spacing: f64,
    slots: Vec<Slot<K>>,
}

impl<K: Clone + PartialEq> Row<K> {
    fn slot(&self, key: &K) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.key.as_ref() == Some(key))
    }

    fn start(&self, index: usize) -> f64 {
        self.slots[..index]
            .iter()
            .map(|slot| slot.room(self.spacing))
            .sum()
    }

    fn start_at_rest(&self, index: usize) -> f64 {
        self.slots[..index]
            .iter()
            .map(|slot| slot.room_at_rest(self.spacing))
            .sum()
    }

    fn width(&self) -> f64 {
        (self.start(self.slots.len()) - self.spacing).max(0.0)
    }

    fn width_at_rest(&self) -> f64 {
        (self.start_at_rest(self.slots.len()) - self.spacing).max(0.0)
    }

    fn moves(&self) -> bool {
        self.slots.iter().any(Slot::moves)
    }

    /// Takes the row's children as they are now, in order.
    fn sync(&mut self, children: Vec<Child<K>>, animate: bool) {
        let before: Vec<(K, f64)> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| {
                Some((slot.key.clone()?, self.start(index) + slot.offset.now))
            })
            .collect();
        let mut old: Vec<Option<Slot<K>>> = self.slots.drain(..).map(Some).collect();
        for slot in old.iter_mut().flatten() {
            if !children
                .iter()
                .any(|child| Some(&child.key) == slot.key.as_ref())
            {
                slot.key = None;
            }
        }

        // Where in `old` the next child is, if nothing changed.
        let mut next = 0;
        for child in children {
            let known = old.iter().position(|slot| {
                slot.as_ref()
                    .is_some_and(|slot| slot.key.as_ref() == Some(&child.key))
            });
            // A child put where one was just taken out has its room.
            let index = known.or_else(|| {
                old.get(next)?
                    .as_ref()
                    .is_some_and(|slot| slot.key.is_none() && child.visible)
                    .then_some(next)
            });
            let mut slot = match index.and_then(|index| old[index].take()) {
                Some(slot) => slot,
                None => Slot {
                    key: None,
                    width: Moving::at(child.width),
                    presence: Moving::at(0.0),
                    offset: Moving::at(0.0),
                    leaving: None,
                    zoom: 1.0,
                    placed: Placed {
                        start: 0.0,
                        scale: 1.0,
                    },
                },
            };
            if let Some(index) = index {
                next = index + 1;
            }
            if known.is_none() {
                slot.zoom = 1.0;
            }
            slot.key = Some(child.key);
            if child.visible {
                let eases = animate && child.text && slot.presence.now > 0.0;
                slot.width.go(child.width, eases);
            } else {
                slot.leaving = None;
            }
            let there = child.visible && slot.leaving.is_none();
            slot.presence.go(if there { 1.0 } else { 0.0 }, animate);
            self.slots.push(slot);
        }
        for (index, slot) in old.into_iter().enumerate() {
            if let Some(mut slot) = slot
                && animate
                && slot.presence.now > 0.0
            {
                slot.presence.go(0.0, true);
                self.slots.insert(index.min(self.slots.len()), slot);
            }
        }

        let order: Vec<&K> = self
            .slots
            .iter()
            .filter_map(|slot| slot.key.as_ref())
            .filter(|key| before.iter().any(|(other, _)| other == *key))
            .collect();
        let reordered = !before
            .iter()
            .filter(|(key, _)| order.contains(&key))
            .map(|(key, _)| key)
            .eq(order.iter().copied());
        if reordered {
            for index in 0..self.slots.len() {
                let start = self.start(index);
                let slot = &mut self.slots[index];
                if let Some((_, was)) = before
                    .iter()
                    .find(|(key, _)| Some(key) == slot.key.as_ref())
                {
                    slot.offset = Moving::at(if animate { was - start } else { 0.0 });
                    slot.offset.go(0.0, animate);
                }
            }
        }
    }

    /// Moves everything to where it is at `time`. Gives the children that
    /// have shrunk away.
    fn advance(&mut self, time: i64, duration: f64) -> Vec<(K, Leaving)> {
        let mut gone = Vec::new();
        for slot in &mut self.slots {
            slot.width.advance(time, duration);
            slot.presence.advance(time, duration);
            slot.offset.advance(time, duration);
            if slot.presence == Moving::at(0.0)
                && let (Some(key), Some(leaving)) = (slot.key.clone(), slot.leaving.take())
            {
                gone.push((key, leaving));
            }
        }
        self.slots
            .retain(|slot| slot.key.is_some() || slot.presence.moves());
        gone
    }
}

mod imp {
    use super::*;

    pub struct Sliding {
        pub(super) row: RefCell<Row<gtk::Widget>>,
        pub(super) duration: Cell<Duration>,
        /// Since when the row has been on the screen.
        pub(super) since: Cell<Option<Instant>>,
        /// The width it was last laid out in.
        pub(super) width: Cell<f64>,
        tick: RefCell<Option<gtk::TickCallbackId>>,
    }

    impl Default for Sliding {
        fn default() -> Self {
            Self {
                row: RefCell::new(Row {
                    spacing: 0.0,
                    slots: Vec::new(),
                }),
                duration: Cell::new(DURATION),
                since: Cell::default(),
                width: Cell::default(),
                tick: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Sliding {
        const NAME: &'static str = "GniriSliding";
        type Type = super::Sliding;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for Sliding {}

    impl LayoutManagerImpl for Sliding {
        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            _for_size: i32,
        ) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                self.sync(widget);
                let width = self.row.borrow().width() as i32;
                return (width, width, -1, -1);
            }
            let (minimum, natural) = children(widget)
                .filter(|child| child.should_layout())
                .map(|child| child.measure(orientation, -1))
                .fold((0, 0), |most, (minimum, natural, _, _)| {
                    (most.0.max(minimum), most.1.max(natural))
                });
            (minimum, natural, -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, _baseline: i32) {
            let rtl = widget.direction() == gtk::TextDirection::Rtl;
            self.width.set(f64::from(width));
            let mut places = Vec::new();
            {
                let mut row = self.row.borrow_mut();
                for index in 0..row.slots.len() {
                    let start = (row.start(index) + row.slots[index].offset.now).round();
                    let slot = &mut row.slots[index];
                    slot.placed = Placed {
                        start,
                        // GTK cannot turn a scale of nothing around.
                        scale: slot.presence.now.max(0.01),
                    };
                    if let Some(child) = slot.key.clone().filter(|child| child.should_layout()) {
                        places.push((child, slot.width.to, slot.placed, slot.zoom));
                    }
                }
            }
            for (child, natural, placed, zoom) in places {
                let scale = placed.scale * zoom;
                // It grows around its middle.
                let start = placed.start + natural * (placed.scale - scale) / 2.0;
                let (start, scale, natural) = (start as f32, scale as f32, natural as f32);
                let left = if rtl {
                    width as f32 - start - natural * scale
                } else {
                    start
                };
                let top = height as f32 * (1.0 - scale) / 2.0;
                let mut place =
                    gtk::gsk::Transform::new().translate(&graphene::Point::new(left, top));
                if scale != 1.0 {
                    place = place.scale(scale, scale);
                }
                child.allocate(natural as i32, height, -1, Some(place));
            }
        }
    }

    impl Sliding {
        pub(super) fn animates(&self, widget: &gtk::Widget) -> bool {
            // A row that only now shows, in a bar that was there, has had
            // no time of its own.
            let bar = std::iter::successors(Some(widget.clone()), |widget| widget.parent())
                .filter_map(|widget| layout(&widget))
                .last();
            widget.is_mapped()
                && widget.settings().is_gtk_enable_animations()
                && bar
                    .and_then(|bar| bar.imp().since.get())
                    .is_some_and(|since| since.elapsed() >= QUIET)
        }

        pub(super) fn sync(&self, widget: &gtk::Widget) {
            let now = children(widget)
                .map(|child| {
                    let visible = child.should_layout();
                    let width = if visible {
                        child.measure(gtk::Orientation::Horizontal, -1).1
                    } else {
                        0
                    };
                    Child {
                        visible,
                        width: f64::from(width),
                        text: child.is::<gtk::Label>(),
                        key: child,
                    }
                })
                .collect();
            let animate = self.animates(widget);
            let mut row = self.row.borrow_mut();
            row.sync(now, animate);
            if row.moves() && self.tick.borrow().is_none() {
                let tick = widget.add_tick_callback(|widget, clock| {
                    let Some(layout) = layout(widget) else {
                        return glib::ControlFlow::Break;
                    };
                    layout.imp().step(widget, clock.frame_time())
                });
                self.tick.replace(Some(tick));
            }
        }

        fn step(&self, widget: &gtk::Widget, time: i64) -> glib::ControlFlow {
            let duration = self.duration.get().as_micros() as f64;
            let (gone, moves) = {
                let mut row = self.row.borrow_mut();
                (row.advance(time, duration), row.moves())
            };
            if !moves {
                self.tick.take();
            }
            for (child, leaving) in gone {
                match (leaving, widget.downcast_ref::<gtk::Box>()) {
                    (Leaving::Remove, Some(row)) => row.remove(&child),
                    _ => child.set_visible(false),
                }
            }
            widget.queue_resize();
            if moves {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        }
    }
}

glib::wrapper! {
    pub struct Sliding(ObjectSubclass<imp::Sliding>)
        @extends gtk::LayoutManager;
}

fn children(widget: &gtk::Widget) -> impl Iterator<Item = gtk::Widget> + use<> {
    std::iter::successors(widget.first_child(), |child| child.next_sibling())
}

fn layout(widget: &gtk::Widget) -> Option<Sliding> {
    widget.layout_manager().and_downcast()
}

/// An empty row with `spacing` pixels between its children. The style
/// sheet's `border-spacing` does nothing in one.
pub fn row(spacing: i32) -> gtk::Box {
    let row = gtk::Box::default();
    arrange(&row, spacing);
    row
}

/// Makes `row` one like [`row`]'s.
pub fn arrange(row: &impl IsA<gtk::Widget>, spacing: i32) {
    let layout: Sliding = glib::Object::new();
    layout.imp().row.borrow_mut().spacing = f64::from(spacing);
    row.set_layout_manager(Some(layout.clone()));
    row.connect_map(move |_| layout.imp().since.set(Some(Instant::now())));
}

/// A row that takes its time over each change.
pub fn slow_row(spacing: i32, duration: Duration) -> gtk::Box {
    let row = row(spacing);
    if let Some(layout) = layout(row.upcast_ref()) {
        layout.imp().duration.set(duration);
    }
    row
}

/// Has `widget` leave its row if it is in one that moves, and says whether
/// it does.
fn leave(widget: &gtk::Widget, leaving: Leaving) -> bool {
    let Some(parent) = widget.parent() else {
        return false;
    };
    let Some(layout) = layout(&parent) else {
        return false;
    };
    let imp = layout.imp();
    if !widget.is_visible() || !imp.animates(&parent) {
        return false;
    }
    let mut row = imp.row.borrow_mut();
    let Some(index) = row.slot(widget) else {
        return false;
    };
    row.slots[index].leaving = Some(leaving);
    drop(row);
    parent.queue_resize();
    true
}

/// Shows `widget`, or hides it once it has shrunk away.
pub fn show(widget: &impl IsA<gtk::Widget>, shown: bool) {
    let widget = widget.upcast_ref();
    if !shown {
        if !leave(widget, Leaving::Hide) {
            widget.set_visible(false);
        }
        return;
    }
    if let Some(parent) = widget.parent()
        && let Some(layout) = layout(&parent)
    {
        let mut row = layout.imp().row.borrow_mut();
        if let Some(index) = row.slot(widget)
            && row.slots[index].leaving.take().is_some()
        {
            parent.queue_resize();
        }
    }
    widget.set_visible(true);
}

/// Takes `widget` out of `row` once it has shrunk away.
pub fn remove(row: &gtk::Box, widget: &impl IsA<gtk::Widget>) {
    if !leave(widget.upcast_ref(), Leaving::Remove) {
        row.remove(widget);
    }
}

fn leaves(widget: &gtk::Widget) -> bool {
    widget
        .parent()
        .and_then(|parent| layout(&parent))
        .is_some_and(|layout| {
            let row = layout.imp().row.borrow();
            row.slot(widget)
                .is_some_and(|index| row.slots[index].leaving.is_some())
        })
}

/// Draws `widget` `zoom` times as large in its row, where nothing moves
/// over for it.
pub fn set_zoom(widget: &impl IsA<gtk::Widget>, zoom: f64) {
    let widget = widget.upcast_ref();
    let Some(parent) = widget.parent() else {
        return;
    };
    let Some(layout) = layout(&parent) else {
        return;
    };
    let mut row = layout.imp().row.borrow_mut();
    if let Some(index) = row.slot(widget)
        && row.slots[index].zoom != zoom
    {
        row.slots[index].zoom = zoom;
        parent.queue_allocate();
    }
}

/// Whether `widget` shows and is not on its way out.
pub fn shown(widget: &impl IsA<gtk::Widget>) -> bool {
    let widget = widget.upcast_ref();
    widget.is_visible() && !leaves(widget)
}

/// Puts `widget` after `previous` in `row`, or first. Those on their way
/// out stay where they are.
pub fn put_after(row: &gtk::Box, widget: &impl IsA<gtk::Widget>, previous: Option<&gtk::Widget>) {
    let widget = widget.upcast_ref();
    if widget.parent().is_none() {
        row.insert_child_after(widget, previous);
        return;
    }
    let before = std::iter::successors(widget.prev_sibling(), |before| before.prev_sibling())
        .find(|before| !leaves(before));
    if before.as_ref() != previous {
        row.reorder_child_after(widget, previous);
    }
}

/// How much wider `widget` gets until nothing in it moves.
fn pending(widget: &gtk::Widget) -> f64 {
    match layout(widget) {
        Some(layout) => {
            layout.imp().sync(widget);
            let (now, then) = {
                let row = layout.imp().row.borrow();
                (row.width(), row.width_at_rest())
            };
            then - now + pending_before(&layout, None)
        }
        None => children(widget)
            .filter(|child| child.should_layout())
            .map(|child| pending(&child))
            .sum(),
    }
}

/// The same for what is in a row before `end`.
fn pending_before(layout: &Sliding, end: Option<&gtk::Widget>) -> f64 {
    let staying: Vec<gtk::Widget> = layout
        .imp()
        .row
        .borrow()
        .slots
        .iter()
        .take_while(|slot| end.is_none() || slot.key.as_ref() != end)
        .filter(|slot| slot.presence.to > 0.0)
        .filter_map(|slot| slot.key.clone())
        .collect();
    staying.iter().map(pending).sum()
}

/// Where `widget` is on its surface once everything around it has moved to
/// its place.
pub fn at_rest(widget: &impl IsA<gtk::Widget>) -> Option<graphene::Rect> {
    let widget = widget.upcast_ref();
    let bounds = widget.compute_bounds(&widget.native()?)?;
    let mut ahead = 0.0;
    let mut scale = 1.0;
    let mut child = widget.clone();
    while let Some(parent) = child.parent() {
        if let Some(layout) = layout(&parent) {
            layout.imp().sync(&parent);
            let place = {
                let row = layout.imp().row.borrow();
                row.slot(&child)
                    .map(|index| (row.start_at_rest(index), row.slots[index].placed))
            };
            if let Some((start, placed)) = place {
                ahead += start - placed.start + pending_before(&layout, Some(&child));
                scale *= placed.scale;
            }
        }
        // The end of a bar stays where it is, and its middle in the middle.
        if let Some(bar) = parent.downcast_ref::<gtk::CenterBox>()
            && let Some(layout) = layout(&child)
        {
            layout.imp().sync(&child);
            let width = layout.imp().row.borrow().width_at_rest();
            let wider = width + pending_before(&layout, None) - layout.imp().width.get();
            if bar.end_widget().as_ref() == Some(&child) {
                ahead -= wider;
            } else if bar.center_widget().as_ref() == Some(&child) {
                ahead -= wider / 2.0;
            }
        }
        child = parent;
    }
    let (ahead, scale) = (ahead as f32, scale as f32);
    let width = bounds.width() / scale + pending(widget) as f32;
    let height = bounds.height() / scale;
    let x = if widget.direction() == gtk::TextDirection::Rtl {
        bounds.x() + bounds.width() - ahead - width
    } else {
        bounds.x() + ahead
    };
    let y = bounds.y() + (bounds.height() - height) / 2.0;
    Some(graphene::Rect::new(x, y, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: i64 = 10_000;

    fn child(key: &'static str) -> Child<&'static str> {
        Child {
            key,
            visible: true,
            width: 20.0,
            text: false,
        }
    }

    fn row(keys: &[&'static str]) -> Row<&'static str> {
        let mut row = Row {
            spacing: 4.0,
            slots: Vec::new(),
        };
        row.sync(keys.iter().copied().map(child).collect(), false);
        row
    }

    fn starts(row: &Row<&'static str>) -> Vec<(&'static str, f64)> {
        row.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| Some((slot.key?, row.start(index) + slot.offset.now)))
            .collect()
    }

    /// Runs ten frames, over which things get to their places.
    fn finish(row: &mut Row<&'static str>) -> Vec<(&'static str, Leaving)> {
        let mut gone = Vec::new();
        for frame in 0..=10 {
            gone.extend(row.advance(frame * FRAME, 10.0 * FRAME as f64));
        }
        assert!(!row.moves());
        gone
    }

    #[test]
    fn a_row_is_laid_out_at_once_where_nothing_moves() {
        let row = row(&["a", "b", "c"]);
        assert_eq!(starts(&row), [("a", 0.0), ("b", 24.0), ("c", 48.0)]);
        assert_eq!(row.width(), 68.0);
        assert!(!row.moves());
        assert_eq!(super::tests::row(&[]).width(), 0.0);
    }

    #[test]
    fn the_rest_slides_over_for_a_child_that_comes() {
        let mut row = row(&["a", "c"]);
        row.sync(["a", "b", "c"].map(child).into(), true);
        assert_eq!(starts(&row), [("a", 0.0), ("b", 24.0), ("c", 24.0)]);
        assert_eq!((row.width(), row.width_at_rest()), (44.0, 68.0));
        row.advance(0, 10.0 * FRAME as f64);
        row.advance(5 * FRAME, 10.0 * FRAME as f64);
        // Half the time is seven eighths of the way.
        assert_eq!(starts(&row)[2], ("c", 45.0));
        assert_eq!(row.start_at_rest(2), 48.0);
        finish(&mut row);
        assert_eq!(starts(&row), [("a", 0.0), ("b", 24.0), ("c", 48.0)]);
    }

    #[test]
    fn it_closes_up_after_one_that_is_taken_out_or_hidden() {
        let mut taken = row(&["a", "b", "c"]);
        taken.sync(["a", "c"].map(child).into(), true);
        assert_eq!(starts(&taken), [("a", 0.0), ("c", 48.0)]);
        finish(&mut taken);
        assert_eq!(starts(&taken), [("a", 0.0), ("c", 24.0)]);
        assert_eq!(taken.slots.len(), 2);

        let mut hidden = row(&["a", "b", "c"]);
        let mut children: Vec<_> = ["a", "b", "c"].map(child).into();
        children[1].visible = false;
        children[1].width = 0.0;
        hidden.sync(children, true);
        assert_eq!(starts(&hidden)[2], ("c", 48.0));
        finish(&mut hidden);
        assert_eq!(starts(&hidden)[2], ("c", 24.0));
        assert_eq!(hidden.width(), 44.0);
    }

    #[test]
    fn one_that_leaves_is_given_up_once_it_has_shrunk_away() {
        let mut row = row(&["a", "b"]);
        row.slots[0].leaving = Some(Leaving::Remove);
        row.sync(["a", "b"].map(child).into(), true);
        assert!(row.advance(0, 10.0 * FRAME as f64).is_empty());
        assert_eq!(finish(&mut row), [("a", Leaving::Remove)]);
        assert_eq!(row.width(), 20.0);

        // Shown again on its way out, it comes back.
        let mut row = super::tests::row(&["a", "b"]);
        row.slots[0].leaving = Some(Leaving::Hide);
        row.sync(["a", "b"].map(child).into(), true);
        row.advance(0, 10.0 * FRAME as f64);
        row.advance(FRAME, 10.0 * FRAME as f64);
        row.slots[0].leaving = None;
        row.sync(["a", "b"].map(child).into(), true);
        assert!(finish(&mut row).is_empty());
        assert_eq!(row.width(), 44.0);
    }

    #[test]
    fn one_that_takes_anothers_place_takes_its_room() {
        let mut row = row(&["a", "b", "c"]);
        row.sync(["a", "other", "c"].map(child).into(), true);
        assert!(!row.moves());
        assert_eq!(starts(&row), [("a", 0.0), ("other", 24.0), ("c", 48.0)]);
    }

    #[test]
    fn children_slide_to_where_a_new_order_puts_them() {
        let mut row = row(&["a", "b", "c"]);
        row.sync(["b", "a", "c"].map(child).into(), true);
        assert_eq!(starts(&row), [("b", 24.0), ("a", 0.0), ("c", 48.0)]);
        assert_eq!(row.start_at_rest(1), 24.0);
        finish(&mut row);
        assert_eq!(starts(&row), [("b", 0.0), ("a", 24.0), ("c", 48.0)]);
    }

    #[test]
    fn only_text_eases_into_another_width() {
        let wider = |text| {
            let mut wider: Vec<_> = ["a", "b"].map(child).into();
            (wider[0].width, wider[0].text) = (30.0, text);
            wider
        };
        let mut text = row(&["a", "b"]);
        text.sync(wider(true), true);
        assert_eq!(starts(&text)[1], ("b", 24.0));
        finish(&mut text);
        assert_eq!(starts(&text)[1], ("b", 34.0));

        let mut other = row(&["a", "b"]);
        other.sync(wider(false), true);
        assert!(!other.moves());
        assert_eq!(starts(&other)[1], ("b", 34.0));
    }
}
