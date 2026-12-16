# Folder sections in the library overview — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Group the library grid and list into collapsible folder sections, one level below the current scope, with every matching model still shown.

**Architecture:** The engine orders search results by section (library, then the first folder below the scope root, natural order) when asked to group; a pure `section_key` function in core defines the same key so the app can split the ordered hits into sections without a second query. The app turns hits + fold state into a section layout (heading rows and model rows with y offsets) that the virtualized grid, the list and keyboard navigation all read.

**Tech Stack:** Rust, sqlx 0.9 (SQLite, runtime `QueryBuilder`; no `.sqlx` regeneration needed), iced 0.14, Fluent strings in `crates/printdex-app/locales/en/main.ftl`.

**Spec:** `docs/superpowers/specs/2026-12-12-printdex-folder-sections-design.md` (approved by Max 2026-12-15). Issue #269.

## Global Constraints

- No `unsafe` code. No new dependencies.
- Grid and list stay virtualized: only visible rows build widgets. Must stay smooth at 100k models.
- Ordering happens in SQL so the existing 5,000-result cap (`SEARCH_LIMIT`) cuts at the end of the result, never inside earlier sections.
- Section order: loose models first, then folder names case-insensitive in natural order (`Part 2` before `Part 10`). Within a section the current sort applies (name, recently added, or relevance for a text search).
- Layout per DESIGN.md › Layout: 20px side gutter, headings 8px above their content, 24px after the previous group. All user-facing text through i18n.
- "Group by folder" is on by default and saved in settings.toml (key `group-by-folder`). Fold state is session-only.
- Feature PRs target `dev`; attach dark + light screenshots (grid, list, multi-library) to the PR.

## Review Focus

1. **Deep scope with models directly in it and in sub-folders** (sidebar on `Minis`, models `Minis/Knight.stl` and `Minis/Dragons/Red.stl`): expect a loose section "In Minis" first, then "Dragons". Test in Task 1 and Task 2.
2. **Folder models** (rel_path is the folder itself, e.g. `Dragon` at the root): a folder model sitting directly in the scope root is loose, not its own section. Test in Task 1.
3. **Keyboard across sections and folds**: Down from the last row of a section lands in the next section's first row (same column, clamped); folded sections are skipped; a selected model inside a just-folded section loses selection rather than leaving the cursor invisible. Tests in Task 4.
4. **Capped results** (> 5,000 hits): sections arrive whole and in order; only trailing sections are missing. Test in Task 2 with a small limit.
5. **Text search with relevance ranking**: sections still in folder order, relevance order inside each section, empty sections not shown. Test in Task 2.

---

### Task 1: Section key and natural order (core)

**Files:**
- Create: `crates/printdex-core/src/sections.rs`
- Modify: `crates/printdex-core/src/lib.rs` (module + re-exports)

**Interfaces:**
- Produces:
  - `pub struct SectionKey { pub library_id: LibraryId, pub path: String, pub loose: bool }` (`Clone, Debug, PartialEq, Eq, Hash`). `path` is the section's folder relative to the library root (for a loose section: the scope root, `""` at All/Library/Tag/Smart).
  - `pub fn scope_root(scope: &Scope) -> &str` — `""` except `Scope::Folder(_, p)` → `p`.
  - `pub fn section_key(scope: &Scope, library_id: LibraryId, rel_path: &str) -> SectionKey` — strip `scope_root + "/"` (when root non-empty); if the rest contains `/`, the section is root-joined first segment, else loose.
  - `pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering` — case-insensitive, runs of ASCII digits compared by numeric value (leading zeros ignored, then by run length), ties broken by plain byte order so it's a total order; `""` sorts first.

- [ ] **Step 1: Write the failing tests** in `sections.rs`:
  - `natural_cmp("Part 2", "Part 10") == Less`, `natural_cmp("minis", "Minis-old") == Less`, `natural_cmp("", "a") == Less`, `natural_cmp("a", "A") != Equal` (total order) but `natural_cmp("a","B") == Less`, `natural_cmp("x007", "x7")` not `Equal`.
  - `section_key(&Scope::All, lib, "Minis/Dragons/Red.stl") == SectionKey { library_id: lib, path: "Minis".into(), loose: false }`.
  - `section_key(&Scope::All, lib, "Vase.stl")` and `section_key(&Scope::All, lib, "Dragon")` (folder model) are loose with `path: ""`.
  - `section_key(&Scope::Folder(lib, "Minis".into()), lib, "Minis/Dragons/Red.stl")` → path `"Minis/Dragons"`, not loose; `"Minis/Knight.stl"` → loose, path `"Minis"`.
- [ ] **Step 2:** `cargo test -p printdex-core sections::` — FAIL (module missing).
- [ ] **Step 3:** Implement the three functions and `SectionKey`; re-export from `lib.rs` next to `Scope`.
- [ ] **Step 4:** `cargo test -p printdex-core sections::` — PASS.
- [ ] **Step 5:** Commit `core: section key and natural folder order (#269)`.

### Task 2: Grouped search in the engine

**Files:**
- Modify: `crates/printdex-core/src/db/mod.rs` (register collation on `base` options in `open_pools`)
- Modify: `crates/printdex-core/src/db/search.rs` (`Grouping`, `push_search`, `search_models_with`)
- Modify: `crates/printdex-core/src/engine.rs` (`search_grouped`)
- Modify: `crates/printdex-cli/src/bench/run.rs`, `bench/baseline.json` (grouped timing + budget)

**Interfaces:**
- Consumes: `natural_cmp`, `section_key`, `scope_root` (Task 1).
- Produces:
  - `pub enum Grouping { #[default] Flat, Folder }` (`Clone, Copy, Debug, Default, PartialEq, Eq, Hash`), re-exported from core.
  - `Db::search_models_grouped(&self, scope, input, filter, sort, grouping: Grouping, limit) -> Result<Vec<ModelHit>>`; `search_models_in` keeps its signature and passes `Grouping::Flat`.
  - `Engine::search_grouped(&self, scope: &Scope, query: &str, filter: &SearchFilter, sort: SortOrder, grouping: Grouping, limit: u32) -> Result<Vec<ModelHit>>`.
  - SQLite collation named `NATURAL` on every pool connection: `base.collation("NATURAL", natural_cmp)`.

- [ ] **Step 1: Write the failing tests** in `search.rs` tests (use the existing `fx()` fixture and `f.model(name, rel_path, …)` helpers):
  - `grouped_all_orders_loose_then_folders`: models `Vase` (root), `Red` (`Part 10/Red.stl`), `Blue` (`Part 2/Blue.stl`), `Knight` (`Minis/Knight.stl`) → names in order `["Vase", "Knight", "Blue", "Red"]` (root, `Minis`, `Part 2`, `Part 10`).
  - `grouped_folder_scope_sections_below_it`: scope `Folder(lib, "Minis")` with `Minis/Knight.stl`, `Minis/Dragons/Red.stl`, `Minis/Dragons/Green.stl`, `Minis/Bases/Round.stl` → `["Knight", "Round", "Green", "Red"]`.
  - `grouped_order_matches_section_key`: for any grouped result, mapping hits through `section_key` gives a sequence where each key appears in one contiguous run (no key reappears after another started).
  - `grouped_text_search_keeps_relevance_inside_sections`: two sections each with a name match and a notes-only match; within each section the name match comes first.
  - `grouped_cap_drops_trailing_sections_only`: limit 3 over sections of sizes 2, 2 → results are both of section 1 and the first of section 2.
  - `grouped_several_libraries_by_library_name`: libraries "b-lib" and "A-lib" at `Scope::All` → all of A-lib's hits before b-lib's.
  - `flat_unchanged`: `Grouping::Flat` returns the same order as `search_models_in` for the same inputs.
- [ ] **Step 2:** `cargo test -p printdex-core grouped_ flat_unchanged` — FAIL.
- [ ] **Step 3:** Implement. In `push_search`, when `grouping == Folder` and not `(SortOrder::Collection, Scope::Collection(_))`, push these keys right after the optional catalogue-number clause and before the existing sort keys:
  - for scopes other than `Library` and `Folder`: `(SELECT display_name FROM libraries WHERE id = m.library_id) COLLATE NATURAL, m.library_id, `
  - the section expression, with `rest` = `substr(m.rel_path, <len(root)+2>)` when the root is non-empty, else `m.rel_path`: `CASE WHEN instr(rest, '/') > 0 THEN substr(rest, 1, instr(rest, '/') - 1) ELSE '' END COLLATE NATURAL, `
  Register the collation on `base` in `Db::open_pools` (so writer and readers both have it).
- [ ] **Step 4:** Tests PASS; then `cargo test -p printdex-core` (search module) to confirm nothing else moved.
- [ ] **Step 5:** Bench: in `bench/run.rs` time `engine.search_grouped(&Scope::All, "", &SearchFilter::default(), SortOrder::Name, Grouping::Folder, SEARCH_LIMIT)` into a new report field `grouped_ms`; add budget `"grouped_ms": 300` to `bench/baseline.json` budgets. Run `cargo run --release -p printdex-cli -- bench run --models 100000 --report /tmp/b.json` and check `grouped_ms` ≤ 300 and `search_p95_us` unchanged within tolerance.
- [ ] **Step 6:** Commit `engine: folder-grouped search order (#269)`.

### Task 3: Sections and layout (app, pure)

**Files:**
- Create: `crates/printdex-app/src/sections.rs`
- Modify: `crates/printdex-app/src/main.rs` (module)

**Interfaces:**
- Consumes: `SectionKey`, `section_key` (Task 1).
- Produces:
  - `pub struct Section { pub key: SectionKey, pub start: usize, pub len: usize }` — a run of `hits[start..start+len]`.
  - `pub fn split(hits: &[ModelHit], scope: &Scope) -> Vec<Section>` — consecutive runs by `section_key`.
  - `pub enum LayoutRow { Heading(usize /*section*/), Items { section: usize, items: Range<usize> } }`
  - `pub struct Layout { rows: Vec<LayoutRow>, tops: Vec<f32>, height: f32 }` with
    - `Layout::build(sections: &[Section], folded: &HashSet<SectionKey>, columns: usize, heading_h: f32, row_stride: f32, group_gap: f32) -> Layout` (folded sections keep their heading row and no item rows; `group_gap` is added above every heading except the first),
    - `Layout::flat(len: usize, columns: usize, row_stride: f32) -> Layout` (no headings, used when grouping is off),
    - `fn visible(&self, offset: f32, height: f32) -> Range<usize>` (binary search on `tops`, plus `crate::grid::OVERSCAN` rows each side),
    - `fn rows(&self) -> &[LayoutRow]`, `fn top(&self, row: usize) -> f32`, `fn height(&self) -> f32`,
    - `fn row_of_item(&self, item: usize) -> Option<usize>` (`None` when folded).
  - Constants: `SECTION_HEADING: f32 = 32.0` (heading row height incl. the 8px gap to content), `SECTION_GAP: f32 = 24.0`.

- [ ] **Step 1: Write the failing tests:** `split` on hits from two folders gives two sections with correct `start/len`; `Layout::build` with 2 sections of 7 and 3 items at 5 columns → rows `[Heading(0), Items 0..5, Items 5..7, Heading(1), Items 7..10]`, tops `[0, 32, 32+s, 32+2s+24, 32+2s+24+32]`; folding section 0 removes its two item rows and `row_of_item(3) == None`; `visible` on a 100k-item flat layout returns ≤ 10 rows; `Layout::flat` tops equal `row * stride`.
- [ ] **Step 2:** `cargo test -p printdex-app sections::` — FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `app: section split and virtual layout (#269)`.

### Task 4: Keyboard navigation over the layout

**Files:**
- Modify: `crates/printdex-app/src/nav.rs`
- Modify: `crates/printdex-app/src/app.rs` (`navigate`)

**Interfaces:**
- Consumes: `Layout`, `LayoutRow` (Task 3).
- Produces: `pub fn step_in(layout: &Layout, selected: Option<usize>, mv: Move) -> Option<usize>` — item index after `mv`. Left/Right: previous/next visible item (crossing sections, skipping folded). Up/Down: same column in the previous/next `Items` row, clamped to that row's last item. Home/End: first/last visible item. No visible items → `None`. Selected item folded away → behaves like nothing selected (first visible item). Existing `step` stays for callers that don't use sections.

- [ ] **Step 1: Write the failing tests** (layout from Task 3's 7+3 example, 5 columns): Down from item 6 (row 2, col 1) → 8 (section 1 row, col 1); Down from item 3 → 6 (shorter row: clamped to its last item 6); Up from 7 → 5; Right from 6 → 7; with section 0 folded, Home → 7 and `step_in(.., Some(2), Down) == Some(7)`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement; in `App::navigate` build the current layout (helper `App::layout()` from Task 5) and scroll so `layout.top(row)` (plus `GRID_PAD_Y`) is visible, the same way it does today with `metrics.scroll_target`. **Step 4:** `cargo test -p printdex-app nav::` PASS. **Step 5:** Commit `app: arrow keys move across sections (#269)`.

### Task 5: Grouping setting, query and fold state

**Files:**
- Modify: `crates/printdex-app/src/settings.rs`, `crates/printdex-app/src/search.rs`, `crates/printdex-app/src/app.rs`

**Interfaces:**
- Consumes: `Grouping`, `Engine::search_grouped` (Task 2), `split`, `Layout` (Task 3).
- Produces:
  - `Settings.group_by_folder: bool` (default `true`, toml key `group-by-folder`).
  - `Query.grouping: Grouping`; set to `Folder` when `settings.group_by_folder` and not `(Scope::Collection(_), SortOrder::Collection)`, else `Flat`. `run_search` calls `engine.search_grouped`.
  - `App.folded: HashSet<SectionKey>` (session only), `App.sections: Vec<Section>` recomputed when results are accepted.
  - `App::layout(&self) -> Layout` for the current view mode (grid: `metrics.columns`, `metrics.stride()`; list: 1 column, `ROW_HEIGHT`, list heading height), using `Layout::flat` when grouping is `Flat`.
  - `Message::ToggleSection(SectionKey)` — flips fold state; if the selected model is now folded away, clears selection.
  - `Message::GroupByFolder(bool)` — saves the setting, re-runs the search, scrolls to top (as `QuerySort` does).

- [ ] **Step 1: Write the failing tests** in `app.rs` tests (existing harness style): settings round-trip `group-by-folder = false`; default query in `Scope::All` has `Grouping::Folder`; in a collection with collection sort it is `Flat`; `ToggleSection` on the selected model's section clears `selected`; `GroupByFolder(false)` makes the next search ticket `Flat`.
- [ ] **Step 2:** FAIL. **Step 3:** Implement. **Step 4:** `cargo test -p printdex-app` PASS. **Step 5:** Commit `app: group-by-folder setting and fold state (#269)`.

### Task 6: Section headings in grid, list and toolbar

**Files:**
- Modify: `crates/printdex-app/src/view/grid.rs`, `crates/printdex-app/src/view/list.rs`, `crates/printdex-app/src/view/toolbar.rs`
- Create: `crates/printdex-app/src/view/section_heading.rs` (+ `view/mod.rs`)
- Modify: `crates/printdex-app/locales/en/main.ftl`

**Interfaces:**
- Consumes: `App::layout`, `App::sections`, `App.folded`, `Message::ToggleSection`, `Message::GroupByFolder`, `Message::SelectScope` (existing).
- Produces: `section_heading::view(app, p, section: &Section, folded: bool) -> Element<Message>`.

Heading content: fold chevron button (`Icon::ChevronDown` open / `Icon::Chevron` folded) → `ToggleSection`; folder name (last segment of `key.path`) as a link-style button → `SelectScope(Scope::Folder(lib, path))`; loose sections show `section-loose` ("In { $name }", name = folder's last segment, or the library's display name at the root) and are not clickable; count in mono (`format_number`); with more than one library and a scope other than `Library`/`Folder`, the library name small before the folder (`ink_3`). Typography as the sidebar `group_label` but in `ink_2` on the content background; check DESIGN.md before styling.

Strings: `section-loose = In { $name }`, `toolbar-group-by-folder = Group by folder`, `section-fold = Fold`, `section-unfold = Unfold`.

Toolbar: a toggle icon button (`Icon::Folder`, tooltip `toolbar-group-by-folder`, active style when on) right after the sort pick-list; hidden in a collection with collection sort. (Spec said "in the sort menu"; the sort control is an iced `pick_list`, which can't hold a switch, so it sits beside it. Builder's call, noted on the PR.)

- [ ] **Step 1:** Grid: replace the row loop with iteration over `layout.visible(...)`, pushing `section_heading::view` for `Heading` rows and today's pane row for `Items` rows; top/bottom spacers from `layout.top()` / `layout.height()`. List: same, headings as full-width rows inside the pane.
- [ ] **Step 2:** `cargo build -p printdex-app`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `cargo test --workspace` all PASS.
- [ ] **Step 3:** Screenshots (see project notes on cloud screenshots: Xvfb, xdotool, nudge the mouse before capture) of a demo library with root models, 3+ folders, natural-order names (`Part 2`, `Part 10`), one folded section, and a second library: grid dark, grid light, list dark, folder scope, toggle off. Put them in `docs/screenshots/folder-sections/`.
- [ ] **Step 4:** Commit `app: folder section headings in grid and list (#269)`.

### Task 7: PR

- [ ] Push branch, open PR into `dev` (`Closes #269`, close by hand after merge since dev isn't the default branch), screenshots embedded, note the toggle placement call. Run the full workspace checks once more before opening.
