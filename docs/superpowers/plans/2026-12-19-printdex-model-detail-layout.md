# Model detail split-stage layout Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Rebuild the model detail page as the "split stage" layout Max picked (issue #297).

**Architecture:** All changes are in the iced app crate's view layer (`crates/printdex-app/src/view/`). Sizes are
computed from `app.window` by one pure helper so they can be unit-tested; no engine or message changes except
reusing existing `Org`/`Queue` messages.

**Tech Stack:** Rust, iced 0.14.

**Spec:** `docs/superpowers/specs/2026-12-19-printdex-model-detail-layout-design.md`

## Global Constraints

- No `unsafe` code. No new dependencies.
- Never `Length::Fill` height inside a scrollable column (blank-form regression, polish-2026-12-10).
- Side column 440 px; preview never below 340 px; stack when the main column would be under 480 px.
- DESIGN.md › Layout: 20 px gutter (`GUTTER`), 24 px between groups (`GROUP_GAP`).
- New user-visible strings go in `crates/printdex-app/locales/en/main.ftl`.

## Review Focus

- Model with 30+ parts: thumbnail strip inside the well must wrap or scroll, never overflow the well. Test: `strip_fits_many_parts`.
- Multi-format part (same name .3mf + .stl): the format pills must still be reachable (now beside the caption).
- Missing model (banner in header): header is taller; preview height must still not push the side column off. Covered by `layout_*` taking header height as input.
- Log a print open: form still replaces the side column at 440 px, Save row pinned at the same width.
- Tag input / collection menu / source edit open in the header chip row: header grows, page still usable.

---

### Task 1: Layout helper

**Files:** Modify `crates/printdex-app/src/view/model.rs` (tests in its `mod tests`).

**Interfaces:** Produces `struct Layout { stacked: bool, main_width: f32, side_width: f32, preview_height: f32 }`
and `fn layout(window: iced::Size, header_height: f32) -> Layout`.

- [ ] Tests: `layout_wide_fills_height` (2556×1345, header 120 → not stacked, side 440, preview = 1345 − 120 − status − hairlines − 2·GROUP_GAP − caption row, > 900);
  `layout_small_window_keeps_min_preview` (1280×720 → preview 340); `layout_narrow_stacks` (main would be < 480 → stacked, side = main width);
  `strip_fits_many_parts` (`strip_columns(well_width)` ≥ 1 and thumbnails × columns ≤ well width).
- [ ] Implement; `SIDE_WIDTH` = 440, `STACK_BELOW` = 480, `PREVIEW_MIN` = 340. Header height is a constant estimate per state (base, + chip row, + missing banner).
- [ ] Commit.

### Task 2: Header chip row

**Files:** Modify `view/organize.rs`, `view/model.rs`.

**Interfaces:** Produces `organize::header_row(o: &OrgState, motion: &Motion, p: Palette, id: ModelId) -> Element<Message>`; removes `organize::side`.

- [ ] One wrapping row: tag chips (popping), collection chips, source link (accent, opens, pencil edits), then add buttons (+ Tag, + Collection, + Source link when none). Tag input, suggestions, collection menu and source field render under the row, max 360 px wide, with today's messages.
- [ ] Put it under the title row in the header; drop the organize card from the side column.
- [ ] Build, run existing organize tests, commit.

### Task 3: Preview stage

**Files:** Modify `view/model.rs`.

- [ ] Well height = `layout.preview_height`; still picture size follows it.
- [ ] More than one part group: a strip of 64×52 thumbnail buttons (`Message::SelectPart`) overlaid bottom-left in the well with "N parts", accent ring on the selected one. One group: no strip. Remove the Parts section and `tile`/`tile_width`.
- [ ] Multi-format group: format pills (`p.segment`) at the end of the caption line.
- [ ] Commit.

### Task 4: Side column

**Files:** Modify `view/model.rs`, `view/queue_popover.rs`.

**Interfaces:** Produces `queue_popover::side_strip(p, item) -> Element<Message>` (one row: icon, "In the queue", "#1 · 1 of 1 left · Whole model", pencil edit); replaces `side_pane`.

- [ ] Order: queue strip, recipe card, print log, details caption (`library · /folder · kind · Added <date>`, mono, ink_3). Remove the Details card.
- [ ] Width from `layout.side_width` everywhere `SIDE_WIDTH` was used (form foot, toast).
- [ ] Commit.

### Task 5: Below the preview + stacking

**Files:** Modify `view/model.rs`; `locales/en/main.ftl` (`model-files = Files`).

- [ ] Notes and one "Files" pane (sliced rows first, hairline, then other files) side by side, equal width; a missing pane lets the other take the full width; "Edited elsewhere" below.
- [ ] `layout.stacked`: one column: preview, side content, notes, files.
- [ ] `cargo fmt`, `cargo clippy -p printdex-app -- -D warnings`, `cargo test -p printdex-app`; commit.

### Task 6: Screenshots and PR

- [ ] Before/after shots (dark, wide window; light, 1280 wide; multi-part model; Log a print open) into `docs/screenshots/model-layout/`.
- [ ] PR into `dev` referencing #297, screenshots embedded.
