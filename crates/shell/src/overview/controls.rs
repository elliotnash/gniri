// SPDX-License-Identifier: GPL-3.0-or-later

//! Lays the overview's parts out on its surface. Port of
//! `ControlsManagerLayout` in `js/ui/overviewControls.js`.
//!
//! ```text
//! GniriControls.controls-manager        ControlsManager
//!   picture | box .overview-cover       (no actor: see below)
//!   box.search-entry                    SearchEntry
//!   box.app-display                     AppDisplay
//!   box#searchResults                   SearchResultsView
//!   box#dash                            Dash
//!   label.dash-label                    the name of a dash item
//!   box.app-folder-dialog-container     AppFolderDialog (overview/folder.rs)
//!   fixed.drag-layer                    what a drag's icon moves on
//! ```
//!
//! The cover is gniri's own. GNOME shrinks the workspaces to a strip when
//! the app grid or a search shows; niri's stay where they are. So the
//! blurred wallpaper that is behind niri's workspaces is drawn once more
//! in front of them, in exactly the same place, and the grid goes on
//! that.
//!
//! What is behind the entry and the dash is blurred: by the compositor, or
//! by GTK while the cover is there. GTK would blur the same part of the same
//! cover again for every frame, so once nothing moves there a picture of it
//! is drawn instead.

use std::cell::{Cell, RefCell};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene, gsk};

use super::layout;
use crate::style::pixels;
use crate::widgets::backdrop;
use crate::widgets::snap;
use crate::widgets::still::{Picture, Still};

/// The parts, in the order they are drawn.
pub struct Parts {
    pub cover: gtk::Widget,
    pub entry: gtk::Widget,
    pub app_display: gtk::Widget,
    pub search_results: gtk::Widget,
    pub dash: gtk::Widget,
    /// The part of the dash that is blurred behind.
    pub dash_plate: gtk::Widget,
    pub dash_label: gtk::Widget,
    pub folder: gtk::Widget,
    pub drag_layer: gtk::Widget,
}

impl Parts {
    fn all(&self) -> [&gtk::Widget; 8] {
        [
            &self.cover,
            &self.entry,
            &self.app_display,
            &self.search_results,
            &self.dash,
            &self.dash_label,
            &self.folder,
            &self.drag_layer,
        ]
    }
}

/// `.dash-label { -y-offset }`: how far above its item the label floats.
const DASH_LABEL_OFFSET: i32 = 8;

/// How far the entry is above its place, and the dash below its own, while the
/// overview is closed.
const ENTRY_AWAY: f64 = 64.0;
const DASH_AWAY: f64 = 126.0;

/// Told the width and height the dash may take.
type DashRoom = Box<dyn Fn(i32, i32)>;
/// Says where the dash item is that the label names: its left edge, its
/// width and its top.
type LabelAnchor = Box<dyn Fn() -> Option<(i32, i32, i32)>>;

/// A part that is blurred behind.
struct Glass {
    over: gtk::Widget,
    /// Has GTK blur what is behind it. Laid out at the corner, a little
    /// larger than `over`, and drawn where that is.
    blur: gtk::Widget,
    corner: i32,
}

impl Glass {
    fn new(over: &gtk::Widget, class: &str, corner: i32) -> Self {
        Self {
            over: over.clone(),
            blur: gtk::Box::builder()
                .css_classes([class])
                .can_target(false)
                .build()
                .upcast(),
            corner,
        }
    }

    fn place(&self, controls: &Controls) -> Option<graphene::Rect> {
        self.over.compute_bounds(controls)
    }

    /// Where the blur is drawn, which is cut off at `place`.
    fn blurred(controls: &Controls, place: &graphene::Rect) -> graphene::Rect {
        snap::grown(place, snap::scale(controls).unwrap_or(1.0))
    }

    fn allocate(&self, controls: &Controls) {
        if let Some(place) = self.place(controls) {
            let blurred = Self::blurred(controls, &place);
            let (width, height) = (blurred.width() as i32, blurred.height() as i32);
            self.blur
                .size_allocate(&gtk::Allocation::new(0, 0, width, height), -1);
        }
    }

    fn snapshot(&self, controls: &Controls, snapshot: &gtk::Snapshot) {
        let Some(place) = self.place(controls) else {
            return;
        };
        let corner = (self.corner as f32)
            .min(place.width() / 2.0)
            .min(place.height() / 2.0);
        let blurred = Self::blurred(controls, &place);
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(place, corner));
        snapshot.save();
        snapshot.translate(&graphene::Point::new(blurred.x(), blurred.y()));
        controls.snapshot_child(&self.blur, snapshot);
        snapshot.restore();
        snapshot.pop();
    }
}

/// All that says what is behind the parts once the cover is in place and
/// nothing moves over it.
#[derive(Clone, Copy, PartialEq)]
struct Behind {
    places: [graphene::Rect; 2],
    scale: f64,
    /// How many times the cover has changed.
    cover: u64,
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Controls {
        /// Behind the entry and behind the dash.
        pub(super) glass: RefCell<Option<[Glass; 2]>>,
        pub(super) behind: Still<Behind, [Picture; 2]>,
        /// Says when the cover has changed.
        pub(super) cover: RefCell<Option<gtk::WidgetPaintable>>,
        pub(super) cover_changes: Cell<u64>,
        pub(super) parts: RefCell<Option<Parts>>,
        /// How far above the surface the output starts: the panel's
        /// height. The cover is the output's size, not the surface's.
        pub(super) above: Cell<i32>,
        /// Told how much room the dash may take, before it is measured.
        pub(super) on_dash_room: RefCell<Option<DashRoom>>,
        /// Told how much room the folder dialog has, before it is laid
        /// out.
        pub(super) on_folder_room: RefCell<Option<DashRoom>>,
        pub(super) label_anchor: RefCell<Option<LabelAnchor>>,
        /// 0 with the windows, 1 with the app grid, between while it
        /// comes or goes: the grid rises from below the screen
        /// (`_getAppDisplayBoxForState`, interpolated).
        pub(super) grid: Cell<f64>,
        /// 1 with the entry and the dash in place, 0 with them away.
        pub(super) shown: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Controls {
        const NAME: &'static str = "GniriControls";
        type Type = super::Controls;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Controls {
        fn dispose(&self) {
            if let Some(parts) = self.parts.take() {
                for part in parts.all() {
                    part.unparent();
                }
            }
            for glass in self.glass.take().into_iter().flatten() {
                glass.blur.unparent();
            }
        }
    }

    impl WidgetImpl for Controls {
        fn measure(&self, _orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            // The compositor gives the surface the output's size.
            (0, 0, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let parts = self.parts.borrow();
            let Some(parts) = parts.as_ref() else {
                return;
            };
            let place = |widget: &gtk::Widget, y: i32, height: i32| {
                if widget.should_layout() {
                    widget.size_allocate(&gtk::Allocation::new(0, y, width, height), -1);
                }
            };
            let scale = snap::scale(&*self.obj()).unwrap_or(1.0);
            let place_away = |widget: &gtk::Widget, y: i32, height: i32, away: f64| {
                if widget.should_layout() {
                    let y = f64::from(y) + snap::whole(away, scale);
                    widget.allocate(width, height, -1, Some(snap::shift(0.0, y)));
                }
            };
            let hidden = 1.0 - self.shown.get();

            let (_, search_height, _, _) = parts.entry.measure(gtk::Orientation::Vertical, width);
            place_away(&parts.entry, 0, search_height, -hidden * ENTRY_AWAY);

            if let Some(dash_room) = self.on_dash_room.borrow().as_ref() {
                dash_room(width, layout::max_dash_height(height));
            }
            let (_, dash_height, _, _) = parts.dash.measure(gtk::Orientation::Vertical, width);
            let boxes = layout::controls(height, search_height, dash_height);
            let dash = boxes.dash;
            place_away(&parts.dash, dash.y, dash.height, hidden * DASH_AWAY);
            // `ControlsState.WINDOW_PICKER` has the grid's top at the
            // bottom of the box.
            let grid = boxes.app_display;
            let below = (1.0 - self.grid.get()) * f64::from(height - grid.y);
            place_away(&parts.app_display, grid.y, grid.height, below);
            place(
                &parts.search_results,
                boxes.search_results.y,
                boxes.search_results.height,
            );

            let above = self.above.get();
            place(&parts.cover, -above, height + above);
            // Over everything of the overview, as GNOME's covers the
            // monitor under the panel.
            if let Some(folder_room) = self.on_folder_room.borrow().as_ref() {
                folder_room(width, height);
            }
            place(&parts.folder, 0, height);
            place(&parts.drag_layer, 0, height);

            // `DashItemContainer.showLabel`: centred over its item, kept
            // on the screen.
            let label = &parts.dash_label;
            let anchor = self.label_anchor.borrow();
            if label.should_layout()
                && let Some((x, item_width, top)) = anchor.as_ref().and_then(|anchor| anchor())
            {
                let (_, label_width, _, _) = label.measure(gtk::Orientation::Horizontal, -1);
                let (_, label_height, _, _) =
                    label.measure(gtk::Orientation::Vertical, label_width);
                let x = (x + (item_width - label_width).div_euclid(2))
                    .clamp(0, (width - label_width).max(0));
                let y = top - label_height - DASH_LABEL_OFFSET;
                label.size_allocate(&gtk::Allocation::new(x, y, label_width, label_height), -1);
            }

            for glass in self.glass.borrow().iter().flatten() {
                glass.allocate(&self.obj());
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            obj.snapshot_behind_folder(snapshot);
            if let Some(parts) = self.parts.borrow().as_ref() {
                obj.snapshot_child(&parts.folder, snapshot);
                obj.snapshot_child(&parts.drag_layer, snapshot);
            }
        }
    }

    impl Controls {
        /// Nothing while the cover fades or the grid passes over it.
        pub(super) fn look(&self, parts: &Parts, glass: &[Glass; 2]) -> Option<Behind> {
            let obj = self.obj();
            let moves = parts.cover.opacity() < 1.0
                || (self.grid.get() < 1.0 && parts.app_display.is_visible());
            if moves {
                return None;
            }
            Some(Behind {
                places: [glass[0].place(&obj)?, glass[1].place(&obj)?],
                scale: snap::scale(&*obj)?,
                cover: self.cover_changes.get(),
            })
        }

        /// The cover where each glass is, blurred.
        pub(super) fn pictures(
            &self,
            parts: &Parts,
            glass: &[Glass; 2],
            look: &Behind,
        ) -> Option<[Picture; 2]> {
            let obj = self.obj();
            let take = |index: usize| {
                let place = &look.places[index];
                Picture::take(&*obj, place, look.scale, |picture| {
                    obj.snapshot_child(&parts.cover, picture);
                    glass[index].snapshot(&obj, picture);
                })
            };
            Some([take(0)?, take(1)?])
        }
    }
}

glib::wrapper! {
    pub struct Controls(ObjectSubclass<imp::Controls>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Controls {
    /// `dash_room` is told the width and height the dash may take whenever
    /// the surface is laid out. `label_anchor` says where the dash item is
    /// that the label names, in this widget's coordinates.
    pub fn new(
        parts: Parts,
        dash_room: impl Fn(i32, i32) + 'static,
        folder_room: impl Fn(i32, i32) + 'static,
        label_anchor: impl Fn() -> Option<(i32, i32, i32)> + 'static,
    ) -> Self {
        let controls: Self = glib::Object::new();
        controls.imp().grid.set(1.0);
        controls.add_css_class("controls-manager");
        for part in parts.all() {
            part.set_parent(&controls);
        }
        let glass = [
            Glass::new(&parts.entry, "search-entry-glass", backdrop::PILL),
            Glass::new(
                &parts.dash_plate,
                "dash-glass",
                pixels("dash-background-radius"),
            ),
        ];
        for glass in &glass {
            glass.blur.set_parent(&controls);
        }
        controls.imp().glass.replace(Some(glass));
        let cover = gtk::WidgetPaintable::new(Some(&parts.cover));
        cover.connect_invalidate_contents({
            let controls = controls.downgrade();
            move |_| {
                if let Some(controls) = controls.upgrade() {
                    let changes = &controls.imp().cover_changes;
                    changes.set(changes.get() + 1);
                }
            }
        });
        controls.imp().cover.replace(Some(cover));
        controls
            .imp()
            .label_anchor
            .replace(Some(Box::new(label_anchor)));
        controls.imp().parts.replace(Some(parts));
        controls
            .imp()
            .on_dash_room
            .replace(Some(Box::new(dash_room)));
        controls
            .imp()
            .on_folder_room
            .replace(Some(Box::new(folder_room)));
        controls
    }

    /// Draws all that is under a folder's dialog.
    pub fn snapshot_behind_folder(&self, snapshot: &gtk::Snapshot) {
        let imp = self.imp();
        let (parts, glass) = (imp.parts.borrow(), imp.glass.borrow());
        let (Some(parts), Some(glass)) = (parts.as_ref(), glass.as_ref()) else {
            return;
        };
        self.snapshot_child(&parts.cover, snapshot);
        let covered = parts.cover.is_drawable();
        let look = covered.then(|| imp.look(parts, glass)).flatten();
        let pictures = imp
            .behind
            .pictures(look, || imp.pictures(parts, glass, &look?));
        let blur = |index: usize| match &pictures {
            Some(pictures) => pictures[index].draw(snapshot),
            None if covered => glass[index].snapshot(self, snapshot),
            None => {
                if let Some(place) = glass[index].place(self) {
                    backdrop::blur(snapshot, &place, glass[index].corner);
                }
            }
        };
        blur(0);
        self.snapshot_child(&parts.entry, snapshot);
        self.snapshot_child(&parts.app_display, snapshot);
        self.snapshot_child(&parts.search_results, snapshot);
        blur(1);
        self.snapshot_child(&parts.dash, snapshot);
        self.snapshot_child(&parts.dash_label, snapshot);
    }

    /// How far the app grid has come up: 0 below the screen, 1 in place.
    pub fn set_grid(&self, grid: f64) {
        if self.imp().grid.replace(grid) != grid {
            self.queue_allocate();
        }
    }

    /// How much of the way the entry and the dash have slid in
    /// (`ControlsManager.animateToOverview`). GNOME fades the entry in; a
    /// blurred widget is blurred at full strength however faint it is drawn
    /// (docs/DECISIONS.md, S3), so here it comes out from under the panel.
    pub fn set_shown(&self, shown: f64) {
        if self.imp().shown.replace(shown) != shown {
            self.queue_allocate();
        }
    }

    /// Says how much of the output is above the surface.
    pub fn set_above(&self, above: i32) {
        if self.imp().above.replace(above) != above {
            self.queue_allocate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The label's distance from the dash is a style property in St; the
    /// theme lists it and the code uses it.
    #[test]
    fn the_label_floats_as_far_above_the_dash_as_the_theme_says() {
        assert_eq!(
            gniri_theme::token("dash-label-offset"),
            Some(format!("{DASH_LABEL_OFFSET}px").as_str())
        );
    }
}
