// SPDX-License-Identifier: GPL-3.0-or-later

//! Where a menu goes that opens from something on screen. Port of the
//! arithmetic of `BoxPointer` in `js/ui/boxpointer.js`: `_reposition` and
//! `_calculateArrowSide`.
//!
//! GNOME's theme has had no arrow for years: its length (`-arrow-base`),
//! border and corner radius are not set and count as nothing. What is left
//! of the pointer is its rise, the gap between a menu and what it opened
//! from, and between a menu and the edge of the screen.

use serde::{Deserialize, Serialize};

/// A rectangle on an output, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    fn right(self) -> i32 {
        self.x + self.width
    }

    fn bottom(self) -> i32 {
        self.y + self.height
    }
}

/// The side of a menu that what it opened from is on: `St.Side`, as
/// `BoxPointer` is given it. A menu with its source at its bottom is above
/// the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

impl Side {
    /// Whether the source is above or below the menu, not beside it.
    pub fn vertical(self) -> bool {
        matches!(self, Self::Top | Self::Bottom)
    }

    /// The side as a menu takes it in a text direction: one that opens
    /// beside its source opens on the other side of it where text runs
    /// right to left (`AppMenu`'s constructor).
    pub fn in_direction(self, rtl: bool) -> Self {
        match self {
            Self::Left if rtl => Self::Right,
            Self::Right if rtl => Self::Left,
            side => side,
        }
    }

    /// The style class of a menu with its source on this side, by which
    /// the theme knows where the menu slides in from.
    pub fn class(self) -> &'static str {
        match self {
            Self::Top => "source-top",
            Self::Bottom => "source-bottom",
            Self::Left => "source-left",
            Self::Right => "source-right",
        }
    }
}

/// Where a menu's box goes, and the side its source ended up on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub side: Side,
    pub x: i32,
    pub y: i32,
}

/// Places a menu whose box is `size` wide and high with `source` on its
/// `side`, `rise` away from it, in the middle of the source along the
/// other axis and kept `rise` inside `work_area`.
///
/// The menu goes to the other side of its source if it does not fit on
/// the one asked for and does on the other.
pub fn place(
    side: Side,
    source: Rect,
    (width, height): (i32, i32),
    work_area: Rect,
    rise: i32,
) -> Placement {
    // `BoxPointer`'s own size: the box, and the rise on the source's side.
    let (box_width, box_height) = if side.vertical() {
        (width, height + rise)
    } else {
        (width + rise, height)
    };

    // `_calculateArrowSide`
    let side = match side {
        Side::Top
            if source.bottom() + box_height > work_area.bottom()
                && box_height < source.y - work_area.y =>
        {
            Side::Bottom
        }
        Side::Bottom
            if source.y - box_height < work_area.y
                && box_height < work_area.bottom() - source.bottom() =>
        {
            Side::Top
        }
        Side::Left
            if source.right() + box_width > work_area.right()
                && box_width < source.x - work_area.x =>
        {
            Side::Right
        }
        Side::Right
            if source.x - box_width < work_area.x
                && box_width < work_area.right() - source.right() =>
        {
            Side::Left
        }
        side => side,
    };

    // `_reposition`: the pointer's place, then the box's in it.
    let centre_x = f64::from(source.x) + f64::from(source.width) / 2.0;
    let centre_y = f64::from(source.y) + f64::from(source.height) / 2.0;
    let along = |centre: f64, length: i32, start: i32, end: i32| {
        let wanted = centre - f64::from(length) / 2.0;
        // The far edge wins over the near one, as in the two lines of the
        // JavaScript.
        wanted
            .max(f64::from(start + rise))
            .min(f64::from(end - rise - length))
            .floor() as i32
    };
    let (x, y) = match side {
        Side::Top => (
            along(centre_x, box_width, work_area.x, work_area.right()),
            source.bottom() + rise,
        ),
        Side::Bottom => (
            along(centre_x, box_width, work_area.x, work_area.right()),
            source.y - box_height,
        ),
        Side::Left => (
            source.right() + rise,
            along(centre_y, box_height, work_area.y, work_area.bottom()),
        ),
        Side::Right => (
            source.x - box_width,
            along(centre_y, box_height, work_area.y, work_area.bottom()),
        ),
    };
    Placement { side, x, y }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen of 1280 by 800 under a panel 32 high.
    const WORK_AREA: Rect = Rect {
        x: 0,
        y: 32,
        width: 1280,
        height: 768,
    };
    const RISE: i32 = 6;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_dash_items_menu_is_above_it_and_centred() {
        // An item that reaches from the top of the dash to the screen's
        // bottom edge.
        let item = rect(600, 700, 76, 100);
        let placed = place(Side::Bottom, item, (220, 150), WORK_AREA, RISE);
        assert_eq!(
            placed,
            Placement {
                side: Side::Bottom,
                // Centred on 638: 528 to 748.
                x: 528,
                // Its bottom edge the rise above the item.
                y: 700 - RISE - 150,
            }
        );
    }

    #[test]
    fn a_grid_icons_menu_is_beside_it() {
        let icon = rect(300, 300, 120, 120);
        let placed = place(Side::Left, icon, (220, 151), WORK_AREA, RISE);
        assert_eq!(
            placed,
            Placement {
                side: Side::Left,
                x: 420 + RISE,
                // Centred on 360, rounded down: 284.5.
                y: 284,
            }
        );
    }

    #[test]
    fn a_menu_goes_to_the_other_side_where_it_does_not_fit() {
        // An icon in the grid's last column.
        let icon = rect(1100, 300, 120, 120);
        let placed = place(Side::Left, icon, (220, 150), WORK_AREA, RISE);
        assert_eq!(placed.side, Side::Right);
        assert_eq!(placed.x, 1100 - RISE - 220);
        // Where it fits on neither side it stays where it was asked for.
        let wide = rect(100, 300, 1100, 120);
        assert_eq!(
            place(Side::Left, wide, (220, 150), WORK_AREA, RISE).side,
            Side::Left
        );
        // Above something at the top of the screen there is no room.
        let top = rect(600, 40, 76, 76);
        let placed = place(Side::Bottom, top, (220, 150), WORK_AREA, RISE);
        assert_eq!((placed.side, placed.y), (Side::Top, 116 + RISE));
    }

    #[test]
    fn a_menu_is_kept_on_the_screen() {
        // The first item of a dash that reaches the screen's left edge.
        let first = rect(10, 700, 76, 100);
        let placed = place(Side::Bottom, first, (220, 150), WORK_AREA, RISE);
        assert_eq!(placed.x, RISE);
        let last = rect(1190, 700, 76, 100);
        let placed = place(Side::Bottom, last, (220, 150), WORK_AREA, RISE);
        assert_eq!(placed.x, 1280 - RISE - 220);
        // An icon in the grid's first row, and a tall menu.
        let high = rect(300, 60, 120, 120);
        let placed = place(Side::Left, high, (220, 400), WORK_AREA, RISE);
        assert_eq!(placed.y, 32 + RISE);
        let low = rect(300, 640, 120, 120);
        let placed = place(Side::Left, low, (220, 400), WORK_AREA, RISE);
        assert_eq!(placed.y, 800 - RISE - 400);
    }

    #[test]
    fn a_menu_beside_its_source_changes_sides_with_the_text() {
        assert_eq!(Side::Left.in_direction(true), Side::Right);
        assert_eq!(Side::Right.in_direction(true), Side::Left);
        assert_eq!(Side::Left.in_direction(false), Side::Left);
        assert_eq!(Side::Bottom.in_direction(true), Side::Bottom);
    }
}
