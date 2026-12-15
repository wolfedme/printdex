//! List-mode geometry: fixed-height rows below a fixed header, virtualized
//! like the grid (see [`crate::sections::Layout`]).

/// One row, including its 1px divider.
pub const ROW_HEIGHT: f32 = 44.0;
/// The column header above the rows (outside the scrolled area).
pub const HEADER_HEIGHT: f32 = 36.0;
