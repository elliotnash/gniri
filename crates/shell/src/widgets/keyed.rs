// SPDX-License-Identifier: GPL-3.0-or-later

use std::cell::RefCell;

use gtk::prelude::*;

/// The children of a box, each known by a key. A child that stays as the others
/// change is kept, and with it the focus and a press that is not let go yet.
/// Nothing else goes in the box: it would be moved after them.
pub struct Keyed<K, W> {
    parent: gtk::Box,
    children: RefCell<Vec<(K, W)>>,
}

impl<K: PartialEq, W: AsRef<gtk::Widget> + Clone> Keyed<K, W> {
    pub fn new(parent: &gtk::Box) -> Self {
        Self {
            parent: parent.clone(),
            children: RefCell::default(),
        }
    }

    /// Shows a child for each of `items`, in their order: the one that has the
    /// item's key already, or what `build` makes. `update` then brings it in
    /// line with the item. Of two items with one key the first counts.
    pub fn show<T>(
        &self,
        items: &[T],
        key: impl Fn(&T) -> K,
        build: impl Fn(&T) -> W,
        update: impl Fn(&W, &T),
    ) {
        let mut old = self.children.take();
        let mut children: Vec<(K, W)> = Vec::with_capacity(items.len());
        for item in items {
            let key = key(item);
            if children.iter().any(|(other, _)| *other == key) {
                continue;
            }
            let child = match old.iter().position(|(other, _)| *other == key) {
                Some(index) => old.swap_remove(index).1,
                None => build(item),
            };
            update(&child, item);
            children.push((key, child));
        }
        for (_, gone) in old {
            self.parent.remove(gone.as_ref());
        }
        let mut last: Option<gtk::Widget> = None;
        for (_, child) in &children {
            let child: &gtk::Widget = child.as_ref();
            if child.parent().is_none() {
                self.parent.insert_child_after(child, last.as_ref());
            } else if child.prev_sibling() != last {
                self.parent.reorder_child_after(child, last.as_ref());
            }
            last = Some(child.clone());
        }
        self.children.replace(children);
    }

    pub fn get(&self, key: &K) -> Option<W> {
        let children = self.children.borrow();
        let found = children.iter().find(|(other, _)| other == key);
        found.map(|(_, child)| child.clone())
    }
}
