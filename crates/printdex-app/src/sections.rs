//! Folder sections of the overview: splitting ordered hits into sections
//! and laying out heading rows and model rows for the virtualized grid and
//! list. Pure functions, no widgets.

use std::collections::HashSet;
use std::ops::Range;

use printdex_core::{ModelHit, Scope, SectionKey, section_key};

/// Height of a section heading row, including the 8px above its content.
pub const SECTION_HEADING: f32 = 32.0;
/// Space above every heading but the first.
pub const SECTION_GAP: f32 = 24.0;

/// A run of hits in one section: `hits[start..start + len]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub key: SectionKey,
    pub start: usize,
    pub len: usize,
}

/// Splits `hits`, ordered by section (see `Grouping::Folder`), into runs.
pub fn split(hits: &[ModelHit], scope: &Scope) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for (i, hit) in hits.iter().enumerate() {
        let key = section_key(scope, hit.library_id, &hit.rel_path);
        match out.last_mut() {
            Some(last) if last.key == key => last.len += 1,
            _ => out.push(Section {
                key,
                start: i,
                len: 1,
            }),
        }
    }
    out
}

/// One row of the layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutRow {
    /// The heading of section `.0`.
    Heading(usize),
    /// Models `items` (hit indexes) of section `section`.
    Items { section: usize, items: Range<usize> },
}

/// Rows with their top offsets, for virtualization and keyboard movement.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    rows: Vec<LayoutRow>,
    tops: Vec<f32>,
    /// Empty space above each row (the gap before a later section).
    gaps: Vec<f32>,
    height: f32,
}

impl Layout {
    /// Headings and model rows of `sections`, `columns` models per row.
    /// Folded sections keep only their heading.
    pub fn build(
        sections: &[Section],
        folded: &HashSet<SectionKey>,
        columns: usize,
        heading_h: f32,
        row_stride: f32,
        group_gap: f32,
    ) -> Layout {
        let mut l = Layout::default();
        let columns = columns.max(1);
        for (i, section) in sections.iter().enumerate() {
            let gap = if i > 0 { group_gap } else { 0.0 };
            l.push_after(gap, LayoutRow::Heading(i), heading_h);
            if folded.contains(&section.key) {
                continue;
            }
            let end = section.start + section.len;
            for start in (section.start..end).step_by(columns) {
                l.push(
                    LayoutRow::Items {
                        section: i,
                        items: start..(start + columns).min(end),
                    },
                    row_stride,
                );
            }
        }
        l
    }

    fn push(&mut self, row: LayoutRow, height: f32) {
        self.push_after(0.0, row, height);
    }

    fn push_after(&mut self, gap: f32, row: LayoutRow, height: f32) {
        self.height += gap;
        self.rows.push(row);
        self.tops.push(self.height);
        self.gaps.push(gap);
        self.height += height;
    }

    /// `len` models in rows of `columns`, no headings.
    pub fn flat(len: usize, columns: usize, row_stride: f32) -> Layout {
        let mut l = Layout::default();
        for start in (0..len).step_by(columns.max(1)) {
            l.push(
                LayoutRow::Items {
                    section: 0,
                    items: start..(start + columns.max(1)).min(len),
                },
                row_stride,
            );
        }
        l
    }

    /// Rows to build for a viewport at `offset` that is `height` tall, plus
    /// [`crate::grid::OVERSCAN`] rows each side; always a valid range.
    pub fn visible(&self, offset: f32, height: f32) -> Range<usize> {
        let finite = |v: f32| if v.is_nan() { 0.0 } else { v.max(0.0) };
        let top = finite(offset);
        let bottom = top + finite(height);
        let rows = self.rows.len();
        // The row holding `top`, and every row that starts above `bottom`.
        let first = self.tops.partition_point(|&t| t <= top).saturating_sub(1);
        let last = self.tops.partition_point(|&t| t < bottom);
        let first = first.saturating_sub(crate::grid::OVERSCAN).min(rows);
        let last = last.saturating_add(crate::grid::OVERSCAN).min(rows);
        first..last.max(first)
    }

    pub fn rows(&self) -> &[LayoutRow] {
        &self.rows
    }

    /// Top of row `row` (the layout's height past the end).
    pub fn top(&self, row: usize) -> f32 {
        self.tops.get(row).copied().unwrap_or(self.height)
    }

    pub fn height(&self) -> f32 {
        self.height
    }

    /// Empty space between row `row` and the one before it (0 past the end).
    pub fn gap_before(&self, row: usize) -> f32 {
        self.gaps.get(row).copied().unwrap_or(0.0)
    }

    /// Height of row `row` itself, without the gap above it.
    #[cfg(test)]
    pub fn row_height(&self, row: usize) -> f32 {
        let next = self.top(row + 1) - self.gap_before(row + 1);
        (next - self.top(row)).max(0.0)
    }

    /// The hit indexes shown in rows `rows`, in order.
    pub fn items(&self, rows: Range<usize>) -> impl Iterator<Item = usize> + '_ {
        self.rows
            .get(rows)
            .unwrap_or_default()
            .iter()
            .flat_map(|r| match r {
                LayoutRow::Items { items, .. } => items.clone(),
                LayoutRow::Heading(_) => 0..0,
            })
    }

    /// The row showing hit `item`; `None` when it is folded away or out
    /// of range.
    pub fn row_of_item(&self, item: usize) -> Option<usize> {
        self.rows
            .iter()
            .position(|r| matches!(r, LayoutRow::Items { items, .. } if items.contains(&item)))
    }
}

/// Scroll offset that brings row `row` of `layout` fully into view (with
/// its heading, when it is a section's first row), if it is not. Rows
/// start `pad` below the top of the scrolled content and are `row_height`
/// tall; the viewport is at `offset`, `height` tall.
pub fn scroll_target(
    layout: &Layout,
    row: usize,
    pad: f32,
    row_height: f32,
    offset: f32,
    height: f32,
) -> Option<f32> {
    let shown_from = match row.checked_sub(1).and_then(|r| layout.rows().get(r)) {
        Some(LayoutRow::Heading(_)) => row - 1,
        _ => row,
    };
    let top = layout.top(shown_from) + pad;
    let bottom = layout.top(row) + pad + row_height;
    if top < offset {
        // The first row scrolls all the way up, padding included.
        Some(if shown_from == 0 { 0.0 } else { top })
    } else if bottom > offset + height {
        Some((bottom - height).max(0.0))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::hit;
    use printdex_core::LibraryId;

    fn at(lib: LibraryId, path: &str) -> ModelHit {
        let mut h = hit(path);
        h.library_id = lib;
        h
    }

    fn sections(sizes: &[usize]) -> Vec<Section> {
        let lib = LibraryId::new();
        let mut start = 0;
        sizes
            .iter()
            .enumerate()
            .map(|(i, &len)| {
                let s = Section {
                    key: SectionKey {
                        library_id: lib,
                        path: format!("f{i}"),
                        loose: false,
                    },
                    start,
                    len,
                };
                start += len;
                s
            })
            .collect()
    }

    #[test]
    fn split_runs_by_folder() {
        let lib = LibraryId::new();
        let hits = [
            at(lib, "Vase"),
            at(lib, "Minis/Knight"),
            at(lib, "Minis/Dragons/Red"),
            at(lib, "Part 2/Blue"),
        ];
        let s = split(&hits, &Scope::All);
        assert_eq!(s.len(), 3);
        assert!(s[0].key.loose);
        assert_eq!((s[0].start, s[0].len), (0, 1));
        assert_eq!(s[1].key.path, "Minis");
        assert_eq!((s[1].start, s[1].len), (1, 2));
        assert_eq!((s[2].start, s[2].len), (3, 1));
        assert!(split(&[], &Scope::All).is_empty());
    }

    #[test]
    fn layout_has_headings_and_rows() {
        let s = 100.0;
        let l = Layout::build(&sections(&[7, 3]), &HashSet::new(), 5, 32.0, s, 24.0);
        assert_eq!(
            l.rows(),
            [
                LayoutRow::Heading(0),
                LayoutRow::Items {
                    section: 0,
                    items: 0..5
                },
                LayoutRow::Items {
                    section: 0,
                    items: 5..7
                },
                LayoutRow::Heading(1),
                LayoutRow::Items {
                    section: 1,
                    items: 7..10
                },
            ]
        );
        let tops: Vec<f32> = (0..5).map(|r| l.top(r)).collect();
        assert_eq!(
            tops,
            [
                0.0,
                32.0,
                32.0 + s,
                32.0 + 2.0 * s + 24.0,
                64.0 + 2.0 * s + 24.0
            ]
        );
        assert_eq!(l.height(), 64.0 + 3.0 * s + 24.0);
        assert_eq!(l.row_of_item(6), Some(2));
        assert_eq!(l.row_of_item(7), Some(4));
        assert_eq!(l.row_of_item(10), None);
    }

    #[test]
    fn gaps_sit_above_later_headings_only() {
        let l = Layout::build(&sections(&[7, 3]), &HashSet::new(), 5, 32.0, 100.0, 24.0);
        let gaps: Vec<f32> = (0..5).map(|r| l.gap_before(r)).collect();
        assert_eq!(gaps, [0.0, 0.0, 0.0, 24.0, 0.0]);
        // Rows plus gaps fill the layout exactly.
        for r in 1..5 {
            assert_eq!(
                l.top(r),
                l.top(r - 1) + l.row_height(r - 1) + l.gap_before(r)
            );
        }
        assert_eq!(l.gap_before(99), 0.0);
    }

    #[test]
    fn folded_sections_keep_their_heading() {
        let secs = sections(&[7, 3]);
        let folded = HashSet::from([secs[0].key.clone()]);
        let l = Layout::build(&secs, &folded, 5, 32.0, 100.0, 24.0);
        assert_eq!(
            l.rows(),
            [
                LayoutRow::Heading(0),
                LayoutRow::Heading(1),
                LayoutRow::Items {
                    section: 1,
                    items: 7..10
                },
            ]
        );
        assert_eq!(l.row_of_item(3), None);
        assert_eq!(l.row_of_item(8), Some(2));
    }

    #[test]
    fn scroll_target_for_list_rows() {
        let l = Layout::flat(100, 1, 44.0);
        assert_eq!(scroll_target(&l, 0, 0.0, 44.0, 0.0, 440.0), None);
        // Row 10 starts at 440 and ends at 484: scroll so its bottom shows.
        assert_eq!(scroll_target(&l, 10, 0.0, 44.0, 0.0, 440.0), Some(44.0));
        // Row 2 above an offset of 200: scroll to its top.
        assert_eq!(scroll_target(&l, 2, 0.0, 44.0, 200.0, 440.0), Some(88.0));
        assert_eq!(scroll_target(&l, 0, 0.0, 44.0, 200.0, 440.0), Some(0.0));
    }

    #[test]
    fn scroll_target_brings_the_heading_along() {
        let l = Layout::build(&sections(&[7, 3]), &HashSet::new(), 5, 32.0, 100.0, 24.0);
        // Row 4 (section 1's first row) is under heading row 3 at 256.
        assert_eq!(
            scroll_target(&l, 4, 16.0, 84.0, 1000.0, 400.0),
            Some(256.0 + 16.0)
        );
        // Scrolling up to the very first row goes to the top, padding too.
        assert_eq!(scroll_target(&l, 1, 16.0, 84.0, 300.0, 400.0), Some(0.0));
        assert_eq!(
            scroll_target(&l, 4, 16.0, 84.0, 0.0, 300.0),
            Some(288.0 + 16.0 + 84.0 - 300.0)
        );
    }

    #[test]
    fn flat_rows_follow_the_stride() {
        let l = Layout::flat(12, 5, 100.0);
        assert_eq!(l.rows().len(), 3);
        assert_eq!(l.top(2), 200.0);
        assert_eq!(l.height(), 300.0);
        assert_eq!(l.row_of_item(11), Some(2));
        assert!(Layout::flat(0, 5, 100.0).rows().is_empty());
    }

    #[test]
    fn visible_builds_few_rows_for_huge_lists() {
        let l = Layout::flat(100_000, 5, 300.0);
        let r = l.visible(3_000_000.0, 900.0);
        assert!(r.len() <= 10, "{r:?}");
        assert!(l.top(r.start) <= 3_000_000.0 && l.top(r.end) >= 3_000_900.0);
    }

    /// A viewport scrolled far down a long list, then reused for a much
    /// shorter one (a new search), never indexes past the end (#165).
    #[test]
    fn stale_viewport_stays_inside_a_shorter_list() {
        let far = 10_000.0 * 44.0;
        for items in [0, 1, 3, 50] {
            let l = Layout::flat(items, 1, 44.0);
            let r = l.visible(far, 600.0);
            assert!(
                r.start <= r.end && r.end <= l.rows().len(),
                "{items}: {r:?}"
            );
            let shown: Vec<usize> = l.items(r).collect();
            assert!(shown.iter().all(|&i| i < items));
        }
    }

    #[test]
    fn visible_rows_for_a_list() {
        let l = Layout::flat(1000, 1, 44.0);
        // 440px shows rows 0..10; one overscan row below, none above row 0.
        assert_eq!(l.visible(0.0, 440.0), 0..11);
        // Scrolled by 10 rows: overscan of one above.
        assert_eq!(l.visible(440.0, 440.0), 9..21);
    }

    #[test]
    fn visible_survives_odd_viewports() {
        let l = Layout::build(&sections(&[7, 3]), &HashSet::new(), 5, 32.0, 100.0, 24.0);
        for (offset, height) in [
            (-50.0, 600.0),
            (f32::NAN, 600.0),
            (0.0, f32::INFINITY),
            (1e9, 600.0),
            (0.0, f32::NAN),
        ] {
            let r = l.visible(offset, height);
            assert!(
                r.start <= r.end && r.end <= l.rows().len(),
                "{offset} {height}: {r:?}"
            );
        }
        assert_eq!(l.visible(0.0, 1000.0), 0..5);
        assert!(Layout::default().visible(0.0, 100.0).is_empty());
    }
}
