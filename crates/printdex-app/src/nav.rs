//! Keyboard movement of the grid selection.

use std::ops::Range;

use crate::sections::{Layout, LayoutRow};

/// A movement key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

/// The new selected hit index after `mv` in a sectioned `layout`: arrows
/// cross section headings as if they weren't there and skip folded
/// sections. With nothing selected, or the selection folded away, any key
/// selects the first visible item; `None` when nothing is visible.
pub fn step_in(layout: &Layout, selected: Option<usize>, mv: Move) -> Option<usize> {
    let rows: Vec<&Range<usize>> = layout
        .rows()
        .iter()
        .filter_map(|r| match r {
            LayoutRow::Items { items, .. } if !items.is_empty() => Some(items),
            _ => None,
        })
        .collect();
    let (first, last) = (rows.first()?.start, rows.last()?.end - 1);
    let Some((r, row, i)) = selected.and_then(|i| {
        let r = rows.iter().position(|items| items.contains(&i))?;
        Some((r, *rows.get(r)?, i))
    }) else {
        return Some(first);
    };
    let col = i - row.start;
    let in_row = |items: &&Range<usize>| (items.start + col).min(items.end - 1);
    let prev = r.checked_sub(1).and_then(|p| rows.get(p));
    let next = rows.get(r + 1);
    Some(match mv {
        Move::Left if i == row.start => prev.map_or(i, |p| p.end - 1),
        Move::Left => i - 1,
        Move::Right if i + 1 == row.end => next.map_or(i, |n| n.start),
        Move::Right => i + 1,
        Move::Up => prev.map_or(i, in_row),
        Move::Down => next.map_or(i, in_row),
        Move::Home => first,
        Move::End => last,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // The plain grid movement `step_in` must keep on flat layouts.
    /// The new selected index after `mv`, in a grid of `len` items laid out in
    /// `columns` columns. With nothing selected, any key selects the first item.
    pub fn step(selected: Option<usize>, mv: Move, columns: usize, len: usize) -> Option<usize> {
        if len == 0 {
            return None;
        }
        let last = len - 1;
        let cols = columns.max(1);
        let Some(i) = selected.map(|i| i.min(last)) else {
            return Some(0);
        };
        Some(match mv {
            Move::Left => i.saturating_sub(1),
            Move::Right => (i + 1).min(last),
            Move::Up => i.checked_sub(cols).unwrap_or(i),
            Move::Down => {
                if i + cols <= last {
                    i + cols
                } else if i / cols < last / cols {
                    // The row below is shorter: land on its last item.
                    last
                } else {
                    i
                }
            }
            Move::Home => 0,
            Move::End => last,
        })
    }
    use crate::sections::{SECTION_GAP, SECTION_HEADING, Section};
    use printdex_core::{LibraryId, SectionKey};
    use std::collections::HashSet;

    /// Sections of 7 and 3 models, 5 per row; section 0 folded if asked.
    fn layout(fold_first: bool) -> Layout {
        let lib = LibraryId::new();
        let key = |p: &str| SectionKey {
            library_id: lib,
            path: p.into(),
            loose: false,
        };
        let secs = [
            Section {
                key: key("a"),
                start: 0,
                len: 7,
            },
            Section {
                key: key("b"),
                start: 7,
                len: 3,
            },
        ];
        let folded = if fold_first {
            HashSet::from([key("a")])
        } else {
            HashSet::new()
        };
        Layout::build(&secs, &folded, 5, SECTION_HEADING, 100.0, SECTION_GAP)
    }

    #[test]
    fn down_crosses_into_next_section_same_column() {
        assert_eq!(step_in(&layout(false), Some(6), Move::Down), Some(8));
    }

    #[test]
    fn down_into_shorter_row_clamps() {
        assert_eq!(step_in(&layout(false), Some(3), Move::Down), Some(6));
        assert_eq!(step_in(&layout(false), Some(9), Move::Down), Some(9));
    }

    #[test]
    fn up_crosses_back() {
        assert_eq!(step_in(&layout(false), Some(7), Move::Up), Some(5));
        assert_eq!(step_in(&layout(false), Some(2), Move::Up), Some(2));
    }

    #[test]
    fn left_right_run_through_sections() {
        let l = layout(false);
        assert_eq!(step_in(&l, Some(6), Move::Right), Some(7));
        assert_eq!(step_in(&l, Some(7), Move::Left), Some(6));
        assert_eq!(step_in(&l, Some(9), Move::Right), Some(9));
        assert_eq!(step_in(&l, Some(0), Move::Left), Some(0));
    }

    #[test]
    fn folded_sections_are_skipped() {
        let l = layout(true);
        assert_eq!(step_in(&l, Some(8), Move::Home), Some(7));
        assert_eq!(step_in(&l, Some(7), Move::End), Some(9));
        assert_eq!(step_in(&l, Some(7), Move::Up), Some(7));
        // The selection sits in the folded section: start from the top.
        assert_eq!(step_in(&l, Some(2), Move::Down), Some(7));
        assert_eq!(step_in(&l, None, Move::Down), Some(7));
    }

    #[test]
    fn nothing_visible() {
        assert_eq!(step_in(&Layout::default(), None, Move::Down), None);
        assert_eq!(
            step_in(&Layout::flat(0, 5, 100.0), Some(3), Move::End),
            None
        );
    }

    #[test]
    fn flat_layout_matches_step() {
        let l = Layout::flat(12, 5, 100.0);
        for i in 0..12 {
            for mv in [
                Move::Left,
                Move::Right,
                Move::Up,
                Move::Down,
                Move::Home,
                Move::End,
            ] {
                assert_eq!(
                    step_in(&l, Some(i), mv),
                    step(Some(i), mv, 5, 12),
                    "{i} {mv:?}"
                );
            }
        }
    }

    #[test]
    fn first_key_selects_first_item() {
        assert_eq!(step(None, Move::Down, 5, 12), Some(0));
        assert_eq!(step(None, Move::End, 5, 0), None);
    }

    #[test]
    fn right_moves_one_and_wraps_to_next_row() {
        assert_eq!(step(Some(0), Move::Right, 5, 12), Some(1));
        assert_eq!(step(Some(4), Move::Right, 5, 12), Some(5));
        assert_eq!(step(Some(11), Move::Right, 5, 12), Some(11));
    }

    #[test]
    fn left_at_start_stays() {
        assert_eq!(step(Some(0), Move::Left, 5, 12), Some(0));
        assert_eq!(step(Some(5), Move::Left, 5, 12), Some(4));
    }

    #[test]
    fn down_moves_one_row() {
        assert_eq!(step(Some(2), Move::Down, 5, 12), Some(7));
    }

    #[test]
    fn down_into_short_last_row_lands_on_last_item() {
        assert_eq!(step(Some(8), Move::Down, 5, 12), Some(11));
    }

    #[test]
    fn down_on_last_row_clamps() {
        assert_eq!(step(Some(11), Move::Down, 5, 12), Some(11));
        assert_eq!(step(Some(10), Move::Down, 5, 12), Some(10));
    }

    #[test]
    fn up_on_first_row_stays() {
        assert_eq!(step(Some(3), Move::Up, 5, 12), Some(3));
        assert_eq!(step(Some(8), Move::Up, 5, 12), Some(3));
    }

    #[test]
    fn home_end() {
        assert_eq!(step(Some(6), Move::Home, 5, 12), Some(0));
        assert_eq!(step(Some(6), Move::End, 5, 12), Some(11));
    }

    #[test]
    fn stale_selection_is_clamped() {
        assert_eq!(step(Some(40), Move::Left, 5, 12), Some(10));
    }
}
