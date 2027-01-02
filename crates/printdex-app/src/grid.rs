//! Grid geometry and virtualization: pure functions, no widgets.
//!
//! Pane sizes follow DESIGN.md: five columns at the 1280px mock width,
//! 14px column gap, 16px row gap. Panes have fixed heights so the grid can
//! build widgets for visible rows only.

use std::ops::Range;

use crate::theme;

pub const COLUMN_GAP: f32 = 14.0;
pub const ROW_GAP: f32 = 16.0;
pub const MIN_PANE_WIDTH: f32 = 188.0;
/// Pane padding on each side.
pub const PANE_PADDING: f32 = theme::S4;
/// Preview well aspect ratio (height / width).
pub const WELL_RATIO: f32 = 0.75;
/// One line of a card's name.
pub const NAME_LINE: f32 = 17.0;
/// Height of the last-print line on a card.
pub const STATUS_LINE: f32 = 16.0;
/// What a card's name and last print share: a one-line name over the last
/// print, or a name of up to two lines.
pub const NAME_BLOCK: f32 = NAME_LINE + theme::S2 + STATUS_LINE;
/// Height of a card's bottom line: chips or folder, and the number.
pub const CHIP_LINE: f32 = 18.0;
/// Text block under the well: gap, name block, gap, bottom line.
pub const TEXT_BLOCK: f32 = theme::S4 + NAME_BLOCK + theme::S2 + CHIP_LINE;
/// Rows built above and below the viewport.
pub const OVERSCAN: usize = 1;

/// Layout of the grid for one content width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridMetrics {
    pub columns: usize,
    pub pane_width: f32,
    pub well_height: f32,
    pub row_height: f32,
}

impl GridMetrics {
    /// Metrics for a content area `width` pixels wide.
    pub fn for_width(width: f32) -> GridMetrics {
        let columns = columns_for_width(width);
        let gaps = COLUMN_GAP * (columns as f32 - 1.0);
        let pane_width = ((width - gaps) / columns as f32).max(1.0);
        let well_height = ((pane_width - 2.0 * PANE_PADDING) * WELL_RATIO).round();
        let row_height = 2.0 * PANE_PADDING + well_height + TEXT_BLOCK;
        GridMetrics {
            columns,
            pane_width,
            well_height,
            row_height,
        }
    }

    /// Distance from one row's top to the next row's top.
    pub fn stride(&self) -> f32 {
        self.row_height + ROW_GAP
    }
}

/// How many panes fit side by side; at least one.
pub fn columns_for_width(width: f32) -> usize {
    let n = ((width + COLUMN_GAP) / (MIN_PANE_WIDTH + COLUMN_GAP)).floor();
    if n.is_finite() && n >= 1.0 {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "n is a small positive whole number"
        )]
        let n = n as usize;
        n
    } else {
        1
    }
}

/// Row range covering `[offset, offset + height)` plus [`OVERSCAN`] rows on
/// each side, clamped to `0..rows`.
pub fn visible_range(offset: f32, height: f32, stride: f32, rows: usize) -> Range<usize> {
    if rows == 0 || stride <= 0.0 {
        return 0..0;
    }
    let offset = offset.max(0.0);
    let to_row = |y: f32| -> usize {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "y and stride are positive; float-to-int `as` saturates"
        )]
        let r = (y / stride) as usize;
        r
    };
    let first = to_row(offset).saturating_sub(OVERSCAN).min(rows);
    let last = to_row((offset + height.max(0.0)).ceil())
        .saturating_add(1 + OVERSCAN)
        .min(rows);
    first..last.max(first)
}

/// Offset that makes `row` fully visible: its top edge when it is above the
/// viewport, its bottom edge when below; `None` when already visible.
pub fn scroll_target(
    row: usize,
    offset: f32,
    height: f32,
    stride: f32,
    row_height: f32,
) -> Option<f32> {
    let top = row as f32 * stride;
    let bottom = top + row_height;
    if top < offset {
        Some(top)
    } else if bottom > offset + height {
        Some((bottom - height).max(0.0))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_for_width_matches_mock() {
        // 1280px window − 232px sidebar − 2 × 20px content padding.
        assert_eq!(columns_for_width(1008.0), 5);
        assert_eq!(columns_for_width(400.0), 2);
        assert_eq!(columns_for_width(100.0), 1);
        assert_eq!(columns_for_width(0.0), 1);
        assert_eq!(columns_for_width(f32::NAN), 1);
    }

    #[test]
    fn panes_fill_the_row() {
        let m = GridMetrics::for_width(1008.0);
        let used = m.pane_width * 5.0 + COLUMN_GAP * 4.0;
        assert!((used - 1008.0).abs() < 0.01);
        assert!(m.pane_width >= MIN_PANE_WIDTH);
    }

    #[test]
    fn visible_range_at_top() {
        // stride 100, viewport 250 → rows 0,1,2 visible, +1 overscan below.
        assert_eq!(visible_range(0.0, 250.0, 100.0, 50), 0..4);
    }

    #[test]
    fn visible_range_scrolled() {
        // offset 1050 → first visible row 10, last 13; overscan 9..15.
        assert_eq!(visible_range(1050.0, 250.0, 100.0, 50), 9..15);
    }

    #[test]
    fn visible_range_survives_huge_offsets() {
        assert_eq!(visible_range(f32::INFINITY, 250.0, 100.0, 50), 50..50);
        assert_eq!(visible_range(f32::MAX, f32::MAX, 1.0, 50), 50..50);
        assert_eq!(visible_range(0.0, f32::INFINITY, 100.0, 50), 0..50);
    }

    #[test]
    fn visible_range_clamps_at_end() {
        assert_eq!(visible_range(4900.0, 250.0, 100.0, 50), 48..50);
        assert_eq!(visible_range(99_999.0, 250.0, 100.0, 50), 50..50);
        assert_eq!(visible_range(0.0, 250.0, 100.0, 0), 0..0);
    }

    #[test]
    fn scroll_target_keeps_row_visible() {
        // stride 100, row height 84, viewport 250 at offset 200.
        assert_eq!(scroll_target(3, 200.0, 250.0, 100.0, 84.0), None);
        assert_eq!(scroll_target(1, 200.0, 250.0, 100.0, 84.0), Some(100.0));
        assert_eq!(scroll_target(5, 200.0, 250.0, 100.0, 84.0), Some(334.0));
    }
}
