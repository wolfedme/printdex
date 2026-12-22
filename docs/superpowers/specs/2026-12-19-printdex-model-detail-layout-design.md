# Model detail page layout: split stage

Date: 2026-12-19 · Thread "Redesign the model detail page layout" · Mockups: https://claude.ai/artifact/SN3EPaQmddnjaNK7Y3nxvA (option A)

## Why

Max: the detail page "is inefficiently using space and looks VERY awkward". On a large window the preview is
a 340 px strip, the lower half of the page is empty, the right column is five narrow stacked cards, and the
same facts (folder, size) appear two or three times. Max uses the page about equally to look at the model and
to print it (recipe + print log), so both share the top of the screen.

## Goals

- The page fills the window: the preview grows with the window height.
- Preview and recipe/print log both sit above the fold.
- Each fact shows once.

Non-goals: new features, changes to the recipe card's content (another thread, issue #295, is changing how
recipes get filled), the Log a print form itself. Anti-goal: anything that hides the recipe or log behind a click.

## Approaches considered

- **A: Split stage (picked by Max).** Tall preview left, 440 px column right with queue strip, recipe, print log,
  one-line details. Notes and files below, two columns, just below the fold.
- B: Halves. Preview left half, right half split into two narrow columns. Everything on one screen, but recipe
  and log get cramped (log entries wrap to 4+ lines).
- C: Tabbed side panel. Like A, but notes/files/details in tabs. No page scroll, but notes/files one click away.

## Design (A)

**Header.** Breadcrumb + title row unchanged. A new chip row under the title holds tags, collections and the
source link, plus dashed "+ Tag", "+ Collection", "+ Source link" add chips. Tag input, collection menu and
source edit open inline in that row (same behaviour as today's side section). The organize card leaves the side
column.

**Main column (left).** The preview well's height follows the window: window height minus header, status bar,
gutters and caption, never below today's 340 px. The well keeps its material tray colour and the caption line
(file · size · dimensions · triangles · simplified). When the model has more than one part, the part tiles sit as
a row of small thumbnails (about 64×52) inside the well's bottom-left corner, with "N parts"; the selected part
has the accent ring; ←→ still switches. One part: no tiles, and the separate "Parts" section is gone.
Below the preview: Notes and Files (sliced + other files merged into one "Files" pane) side by side in two equal
columns; a pane that has nothing (no files) is left out and the other takes the full width. "Edited elsewhere"
stays under them.

**Side column (right), 440 px (was 384).** In order: queue as one compact strip ("In the queue · #1 · 1 of 1 left ·
Whole model", Edit) when the model is queued; Recipe card; Print log; then Details as one mono caption line
(library · folder · kind · added). The Details card and its Parts/Total size rows go (size is in the caption).
Log a print still replaces the side column, as today.

**Narrow windows.** When the main column would drop below about 480 px, the side column goes under the preview
(single column) so the preview never shrinks to a sliver.

**Unchanged.** Header actions, status bar hints, missing-model banner, motion cues, empty states of recipe/log.

## Left to the builder

Exact spacing tokens (follow DESIGN.md › Layout: 20 px gutter, 8 px heading gap, 24 px between groups),
the narrow breakpoint, and the thumbnail size inside the well.
