// SPDX-License-Identifier: GPL-3.0-or-later

//! Contents of a blurred box that GTK need not look through.
//!
//! A widget with a `backdrop-filter` has GTK work out, for every frame it
//! draws, where the compositor is to blur. It follows all that is drawn in
//! the widget, in case some of it copies the background too, and traces each
//! icon and each round corner on the CPU. It skips an isolation node for
//! copies (docs/DECISIONS.md, "Drawing").

use gtk::gsk;
use gtk::prelude::*;

/// Draws what `contents` does, none of which shows a copy of what is behind
/// it.
pub fn isolated(snapshot: &gtk::Snapshot, contents: impl FnOnce(&gtk::Snapshot)) {
    let inside = gtk::Snapshot::new();
    contents(&inside);
    if let Some(inside) = inside.to_node() {
        // Not `gtk_snapshot_push_isolation`, which leaves the node out where
        // nothing is copied.
        snapshot.append_node(gsk::IsolationNode::new(inside, gsk::Isolation::COPY_PASTE));
    }
}
