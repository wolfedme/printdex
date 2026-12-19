# Fits my printer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Printers get a build volume, every part in every library gets measured in the background, and the app shows whether models fit: a "Fits on" filter, a "Too big" card chip, "Partly fits", and per-printer detail on the model page.

**Architecture:** `printdex-mesh` learns object boundaries in 3MF meshes and computes a sorted "fit size". `printdex-core` stores fit sizes per part (migration 0024), printer volumes (synced), and judges fit in a small pure `fit` module. The thumbnail service gets an idle lane that runs one measure-only job at a time, fed from the database. The app adds the volume field, filter entries, chips, the model page line, a Settings switch, and status bar progress.

**Tech Stack:** Rust 1.94, tokio, sqlx/SQLite (regenerate `.sqlx/` with `DATABASE_URL=sqlite://$PWD/target/dev.db cargo sqlx prepare --workspace`), iced 0.14, fluent i18n (`crates/printdex-app/locales/en`).

**Spec:** `docs/superpowers/specs/2026-12-19-printdex-fits-my-printer-design.md`

## Global Constraints

- No `unsafe` code (Max's standing rule).
- Sizes are millimetres; no unit guessing.
- Fit = sorted part size ≤ sorted printer volume in every position, with an epsilon of 0.01 mm. Only printers with `archived == false` and a volume count.
- Per printer: **Fits** (every present part fits), **Partly** (≥1 fits and ≥1 doesn't), **Too big** (none fit), **Unknown** (any present part unmeasured, unless a part already fits and another doesn't).
- Card "Too big" only when the model is measured and no part fits any printer. "Partly fits" card chip only while a fits filter is active.
- Scans must not get slower; only one idle measuring job runs at a time; thumbnails for what's on screen always first.
- An older Printdex syncing a printer row without volume keys never clears the local volume.
- Background measuring is on by default (Settings › Storage).
- Migration number: `0024_fit.sql` (0023 is the latest on `dev`; recheck before committing, other threads add migrations).
- Every user-facing string goes through i18n; feature PRs target `dev`; screenshots (dark + light) in the PR.

## Review Focus

1. **A 3MF whose plates are stacked far apart** (multi-plate Bambu project): each object fits, so no false "Too big". Test in Task 1 (`fit_size_of_two_build_items_is_per_object`).
2. **A file changed on disk after it was measured** (`measured_fp` ≠ fingerprint): it goes back into the idle lane and is measured again; its old fit size doesn't count meanwhile. Test in Task 5 (`changed_file_is_measured_again`).
3. **A model with no printers set up, or only archived printers**: nothing shows, no chip, the filter menu has no fits entries. Test in Task 4 (`no_printers_with_volume_means_unknown`).
4. **An offline NAS library during the pass**: its parts are skipped without being marked failed, so they're measured once it's back. Test in Task 5 (`offline_library_parts_are_not_marked_failed`).
5. **Grid at 112k models with a fits filter on**: search stays within the paging budget. Bench step in Task 4.

---

### Task 1: Per-object fit size in printdex-mesh

**Files:**
- Modify: `crates/printdex-mesh/src/lib.rs` (Mesh field, `fit_size`)
- Modify: `crates/printdex-mesh/src/threemf.rs` (`read_from` records object starts)
- Test: same files' `#[cfg(test)]` modules

**Interfaces:**
- Produces: `Mesh.object_starts: Vec<usize>`: the index into `positions` where each 3MF build item starts. Empty means one object (STL, OBJ, reduced STL).
- Produces: `pub fn fit_size(mesh: &Mesh) -> Option<[f32; 3]>`: each object's bounding-box size sorted largest first, then the per-position maximum across objects. `None` when there are no finite positions.
- Produces: `pub fn sorted_size(size: [f32; 3]) -> [f32; 3]`, largest first.

- [ ] **Step 1: Write failing tests.** In `lib.rs`: `fit_size_of_cube_is_its_sorted_size` (a 10×30×20 box → `[30, 20, 10]`), `fit_size_none_for_empty_mesh`. In `threemf.rs` (build the package with the existing test helpers): `fit_size_of_two_build_items_is_per_object`. Two 100×100×10 objects placed 400 mm apart on X give `[100, 100, 10]`, while `bounds().size()[0] > 400`. Also `fit_size_takes_largest_per_position`: objects 300×10×10 and 50×200×50 give `[300, 50, 10]`.
- [ ] **Step 2: Run them.** `cargo test -p printdex-mesh fit_size` → FAIL (no `fit_size`).
- [ ] **Step 3: Implement.** Add the field (keep `Default`/`PartialEq`), and push `positions.len()` before each build item in `read_from`'s final loop. Then add `sorted_size` and `fit_size`, which compute bounds per slice `object_starts[i]..object_starts[i+1]`.
- [ ] **Step 4: Run.** `cargo test -p printdex-mesh` → all pass.
- [ ] **Step 5: Commit** `feat(mesh): per-object fit size for 3MF`.

### Task 2: Fit sizes in the database and the fit rule

**Files:**
- Create: `crates/printdex-core/migrations/0024_fit.sql`
- Create: `crates/printdex-core/src/fit.rs` (pure rule), register in `lib.rs`, re-export types
- Modify: `crates/printdex-core/src/db/thumbs.rs` (`set_measurements`)
- Modify: `crates/printdex-core/src/thumbs.rs` (`Rendered`/`render_part`/`build_preview` carry fit size)
- Test: `fit.rs` unit tests; `crates/printdex-core/tests/it/thumbs.rs`

**Interfaces:**
- Produces (`fit.rs`):
  - `pub struct Volume(pub [u16; 3])` (X, Y, Z mm) with `fn sorted(&self) -> [f32; 3]`
  - `pub fn part_fits(fit: [f32; 3], vol: &Volume) -> bool` (epsilon 0.01)
  - `pub enum FitState { Unknown, Fits, Partly, TooBig }`
  - `pub fn model_state(parts: &[Option<[f32; 3]>], vol: &Volume) -> FitState`
  - `pub fn summary(per_printer: &[FitState]) -> FitState`: Fits if any is Fits, else Partly if any Partly, else TooBig if all TooBig, else Unknown. Empty → Unknown.
- Produces: `Db::set_measurements(&self, id: PartId, fp: Option<u64>, dims: [f32; 3], fit: [f32; 3], triangles: u64) -> Result<()>`. It also clears `measure_failed_fp`.
- Produces: `Db::set_measure_failed(&self, id: PartId, fp: u64) -> Result<()>`.
- Migration 0024: `ALTER TABLE parts ADD fit_a REAL; ADD fit_b REAL; ADD fit_c REAL; ADD measure_failed_fp INTEGER;` `ALTER TABLE printers ADD build_x INTEGER; ADD build_y INTEGER; ADD build_z INTEGER;`. Backfill non-3MF parts with dims: `fit_*` = dims sorted descending (use SQLite `max`/`min` and the middle as `dim_x+dim_y+dim_z-max-min`). 3MF parts keep `fit_* NULL`. Add an index `parts(fit_a) WHERE fit_a IS NULL AND missing_since IS NULL` for the feeder (Task 5).

- [ ] **Step 1: Write failing tests in `fit.rs`:** `part_fits_on_any_side` (a 250×10×200 part fits 256×256×210 lying down), `part_fits_exact_edge` (256.004 fits 256), `model_state_partly` (one fitting, one too big → Partly), `model_state_unknown_when_unmeasured` (`[Some(fits), None]` → Unknown), `model_state_partly_beats_unknown` (`[fits, too big, None]` → Partly), `model_state_too_big`, `summary_rules`.
- [ ] **Step 2: Write a failing it-test** `migration_backfills_fit_for_stl_and_clears_3mf` in `tests/it/thumbs.rs`. It opens a DB at 0023, inserts an STL part with dims (10, 30, 20) and a 3MF part with dims, migrates, and expects `[30, 20, 10]` and NULL.
- [ ] **Step 3: Run.** `cargo test -p printdex-core fit` → FAIL.
- [ ] **Step 4: Implement** the migration, `fit.rs`, the extended `set_measurements` (update every caller), and fit size from `printdex_mesh::fit_size` in `render_part`/`build_preview`. The reduced-STL path uses `sorted_size(bounds.size())`.
- [ ] **Step 5: Regenerate `.sqlx/`, run** `cargo test -p printdex-core` → pass.
- [ ] **Step 6: Commit** `feat(core): store part fit sizes, fit rule`.

### Task 3: Printer build volume (presets, API, sync)

**Files:**
- Modify: `crates/printdex-core/presets/maintenance/*.toml` (add `volume`)
- Modify: `crates/printdex-core/src/maintenance/presets.rs` (`Preset.volume`)
- Modify: `crates/printdex-core/src/maintenance.rs` (`Printer.build_volume`)
- Modify: `crates/printdex-core/src/db/maintenance.rs` (row read/write)
- Modify: `crates/printdex-core/src/maintenance_api.rs` (`add_printer`, `update_printer`, new backfill)
- Modify: `crates/printdex-core/src/sync/printers.rs`
- Modify: `crates/printdex-core/src/engine.rs` (call backfill at open)
- Test: `tests/it/maintenance.rs`, `tests/it/sync.rs`, presets test in `presets.rs`

**Interfaces:**
- Produces: `Preset.volume: Option<[u16; 3]>` (serde `#[serde(default)]`).
- Produces: `Printer.build_volume: Option<Volume>`. `validate` rejects any side of 0 or over 2000 → `CoreError::PrinterValueInvalid("build_volume")`.
- `add_printer` fills `build_volume` from the preset. `update_printer`: if `model` changed and the stored volume is `None` or equals the old preset's volume, set the new preset's volume, unless the caller changed the volume in the same call.
- Produces: `Db::fill_preset_volumes(&self) -> Result<u64>`, run once at engine open: printers with a preset key and `build_x IS NULL`.
- Sync: `printer_value` adds `"build": [x, y, z]` or `null`. `printer_from` returns `(Printer, has_build_key: bool)`. In `apply_devices`, when `has_build_key` is false, keep the local printer's `build_volume`. Treat the row as unchanged (skip saving) when the incoming value plus the local `build` equals the local value.
- Preset values (mm): bambu-x1, bambu-p1, bambu-a1, bambu-p2s `[256, 256, 256]`; bambu-a1-mini `[180, 180, 180]`; prusa-mk4 `[250, 210, 220]`; prusa-core-one `[250, 220, 270]`; bambu-h2d `[325, 320, 325]`; bambu-h2s `[340, 320, 340]`. bambu-x2d, bambu-h2c, bambu-a2l, bambu-h3c, bambu-p3c: read single-nozzle volume from wiki.bambulab.com / bambulab.com spec pages, and leave the key out if no source gives it. generic: none.

- [ ] **Step 1: Write failing tests:** `presets_have_known_volumes` (P1 is `[256, 256, 256]`, generic is `None`); it-tests `add_printer_fills_volume_from_preset`, `changing_model_updates_untouched_volume`, `changing_model_keeps_custom_volume`, `open_backfills_preset_volume`; sync it-test `old_peer_row_without_build_keeps_volume` (feed a row JSON without `"build"` and expect the volume to stay and no event to be sent).
- [ ] **Step 2: Run** `cargo test -p printdex-core volume` → FAIL.
- [ ] **Step 3: Implement** in the files above. Regenerate `.sqlx/`.
- [ ] **Step 4: Run** `cargo test -p printdex-core maintenance sync presets` → pass.
- [ ] **Step 5: Commit** `feat(core): printer build volumes`.

### Task 4: Fit in search, hits and model detail

**Files:**
- Modify: `crates/printdex-core/src/db/search.rs` (`SearchFilter.fits_on`, filter SQL)
- Create: `crates/printdex-core/src/db/fit.rs` (part fit reads per model id)
- Modify: `crates/printdex-core/src/db/models.rs` (`PartInfo.fit`)
- Modify: `crates/printdex-core/src/engine.rs` (`hits`, `model`, judge with volumes)
- Test: `crates/printdex-core/tests/it/fit.rs` (new, add to `tests/it/main.rs`)

**Interfaces:**
- Consumes: Task 2 `fit::*`, Task 3 `Printer.build_volume`.
- Produces: `SearchFilter.fits_on: Vec<(PrinterId, Volume)>`. The app passes volumes, so the db layer doesn't read printers. SQL: `EXISTS (SELECT 1 FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL AND p.fit_a <= ? AND p.fit_b <= ? AND p.fit_c <= ?)` ORed per printer, bound with the sorted volume + 0.01. `is_empty()` includes it.
- Produces: `Db::part_fits(&self, ids: &[ModelId]) -> Result<HashMap<ModelId, Vec<Option<[f32; 3]>>>>` (present parts only, chunks of 500).
- Produces: `ModelHit.fit: FitState`, filled in `Engine::hits` from `part_fits` against active printers with a volume. Takes `fits_scope: Option<&[PrinterId]>` through a new `Engine::hits_for(ids, fits_scope)`; `hits(ids)` calls it with `None`. With a scope, the summary covers only those printers.
- Produces: `ModelDetail.fit: Vec<(PrinterId, String /*name*/, FitState)>` and `PartInfo.fit: Option<[f32; 3]>`, plus `PartInfo.too_big_for: Vec<String>` (printer names), filled in `Engine::model`.

- [ ] **Step 1: Write failing it-tests:** `fits_filter_keeps_fits_and_partly` (three models: fits, partly, too big; the filter on one printer returns the first two), `fits_filter_any_of_two_printers`, `unmeasured_model_left_out_of_filter`, `hit_fit_too_big_only_when_no_part_fits_any_printer`, `no_printers_with_volume_means_unknown` (also with only an archived printer), `detail_lists_per_printer_state_and_too_big_parts`.
- [ ] **Step 2: Run** `cargo test -p printdex-core --test it fit` → FAIL.
- [ ] **Step 3: Implement.** Regenerate `.sqlx/`.
- [ ] **Step 4: Run** the it-tests → pass. Run `cargo test -p printdex-core` → pass.
- [ ] **Step 5: Bench.** `cargo run --release -p printdex-cli -- bench gen --parts 400000` (112k models), then time `search_refs` with a fits filter on one printer, grouped and ungrouped, using a quick ignored it-test or a CLI flag added to `bench run` (`--fits 256x256x256`). It must stay at or under the grid paging budget (grouped ≤ 330 ms, which is today's `dev` worst case from #291). If it doesn't, add `models.fit_max_*` maintained by triggers as a fast path for "every part fits", and record the numbers in the PR.
- [ ] **Step 6: Commit** `feat(core): fit filter, card fit state, model fit detail`.

### Task 5: Background measuring in the thumbnail service

**Files:**
- Modify: `crates/printdex-core/src/thumbs.rs` (Queue idle lane, `ThumbTarget::Measure`, feeder, measure job)
- Create: `crates/printdex-core/src/db/measure.rs` (feeder queries)
- Modify: `crates/printdex-core/src/events.rs` (`EngineEvent::Measured`)
- Modify: `crates/printdex-core/src/engine.rs` (pause guard around scans, restores and backup runs; setting)
- Test: Queue unit tests in `thumbs.rs`; `tests/it/thumbs.rs`

**Interfaces:**
- Produces: `ThumbTarget::Measure(PartId)` (never sent to the app).
- `Queue` gains `idle: VecDeque<PartId>` and `idle_running: bool`. `next()` returns visible work first, then one `Measure` when `!idle_running`. `set_visible` never touches `idle`. `restart()` drops a crashed `Measure` from `idle` (the feeder marks it failed via `set_measure_failed`).
- Produces: `Db::unmeasured_parts(&self, limit: u32) -> Result<Vec<PartId>>`. These are present parts in online libraries where `(fit_a IS NULL OR measured_fp IS NOT fp_hash) AND measure_failed_fp IS NOT fp_hash`, ordered `libraries.kind = 'local' DESC, parts.id DESC` (uuid v7 → newest first). `Db::unmeasured_count(&self) -> Result<u64>`.
- Feeder task (supervised with the workers): when `idle` is empty, not paused and enabled, it fetches 200, pushes them and wakes a worker. When the fetch is empty, it waits on a `Notify` (rung after scans, setting changes and library online changes) or 5 minutes.
- Measure job: `PartSource` lookup, `budgeted` + `matches_scan` before and after, `load_or_reduce` with `THUMB_REDUCED_TRIANGLES`, then `fit_size`/`sorted_size`, then `set_measurements`. `Unreadable` (offline, changed during the read) is **not** marked failed; `Invalid`/`TooLarge` call `set_measure_failed`.
- Produces: `EngineEvent::Measured { models: Vec<ModelId>, left: u64 }`, sent at most every 2 s and when the lane drains.
- Produces: `ThumbnailService::set_measuring(&self, on: bool)`, `ThumbnailService::pause_measuring(&self) -> MeasurePause` (an RAII guard with a counter; measuring resumes when all guards drop). `Engine::set_background_measuring(on: bool)` and `Engine::measure_left() -> Result<u64>`.

- [ ] **Step 1: Write failing Queue unit tests:** `idle_lane_waits_for_visible_work`, `only_one_measure_runs_at_a_time`, `set_visible_keeps_idle_lane`, `restart_drops_crashed_measure`.
- [ ] **Step 2: Write failing it-tests:** `library_fully_measured_with_nothing_on_screen` (scan the demo fixtures, request nothing, wait for `Measured { left: 0 }`, and every part has `fit_a`), `changed_file_is_measured_again`, `broken_file_not_retried` (a malformed STL gets `measure_failed_fp` and doesn't come back from `unmeasured_parts`), `offline_library_parts_are_not_marked_failed`, `measuring_pauses_during_scan` (hold a `MeasurePause` and expect no progress), `measuring_off_does_nothing`.
- [ ] **Step 3: Run** `cargo test -p printdex-core measure` → FAIL.
- [ ] **Step 4: Implement.** Hook `pause_measuring()` guards into the scan entry, the backup run and the restore paths in `engine.rs`/`backup/run.rs` (whichever function owns each run).
- [ ] **Step 5: Run** `cargo test -p printdex-core` → pass. Run `cargo run --release -p printdex-cli -- bench run` → unchanged rescan and first-scan numbers versus `dev` (record both in the PR).
- [ ] **Step 6: Commit** `feat(core): measure every part in the background`.

### Task 6: App: printer volume, Settings switch, progress

**Files:**
- Modify: `crates/printdex-app/src/printers_ui.rs`, `crates/printdex-app/src/view/printers.rs` (Build volume row)
- Modify: `crates/printdex-app/src/settings.rs`, `crates/printdex-app/src/view/settings.rs` (Storage switch, key `measure-in-background = true`)
- Modify: `crates/printdex-app/src/view/statusbar.rs`, `crates/printdex-app/src/app.rs` (handle `Measured`)
- Modify: `crates/printdex-app/locales/en/*.ftl`
- Test: app unit tests next to the changed code (the existing `App` update tests)

**Interfaces:**
- Consumes: `Printer.build_volume`, `Engine::update_printer`, `Engine::set_background_measuring`, `EngineEvent::Measured`.
- Printer detail: a "Build volume" row with three numeric inputs (X × Y × Z mm) beside the model, saved on blur/Enter through `update_printer`, and a quiet "from preset" caption when it equals the preset's volume. Invalid input stays local and shows the field's error style; nothing is saved.
- Status bar: "Measuring sizes · {left} left" while `left > 0`, in the scan progress slot. Scan progress wins when both are running.

- [ ] **Step 1: Write failing tests:** `volume_field_saves_valid_input`, `volume_field_rejects_zero`, `settings_switch_calls_engine`, `status_shows_measure_progress_until_zero`.
- [ ] **Step 2: Run** `cargo test -p printdex-app volume settings_switch status_shows` → FAIL.
- [ ] **Step 3: Implement** with i18n strings.
- [ ] **Step 4: Run** `cargo test -p printdex-app` → pass.
- [ ] **Step 5: Commit** `feat(app): printer build volume, background measuring switch`.

### Task 7: App: fits filter, card chips, model page

**Files:**
- Modify: `crates/printdex-app/src/filters.rs` (`Chip::FitsOn(PrinterId)`, dynamic menu)
- Modify: `crates/printdex-app/src/view/toolbar.rs` or wherever the "+ Filter" menu is built (fits entries)
- Modify: `crates/printdex-app/src/search.rs` (pass fits scope, drop cached cards on `Measured`)
- Modify: `crates/printdex-app/src/view/prints.rs` (`card_chips`: Too big / Partly fits)
- Modify: `crates/printdex-app/src/view/model.rs` (fit line, per-part note; follow the layout on `dev` at build time, see #297)
- Modify: results header ("· {n} not measured yet" via `Engine::count` with an unmeasured-only filter, or a dedicated `Engine::unmeasured_in(scope, filter)`)
- Modify: `crates/printdex-app/locales/en/*.ftl`

**Interfaces:**
- Consumes: Task 4 (`SearchFilter.fits_on`, `Engine::hits_for`, `ModelHit.fit`, `ModelDetail.fit`, `PartInfo.too_big_for`), Task 5 `Measured`.
- `to_filter(chips, printers: &[Printer]) -> SearchFilter` resolves `FitsOn` ids to volumes. A chip whose printer lost its volume or was archived is dropped.
- `card_chips` must show the Too big chip even when the model has no recipe (today it returns `None` without a recipe). Too big uses the theme's warning tone and carries a tooltip: "Larger than every printer (largest side {mm} mm)". Partly fits is a quiet chip, shown only when the fits scope is set.
- Model page: "Fits {names} · partly fits {names} · too big for {names}", or "Fits all your printers". It's hidden when every state is Unknown or there are no printers. Each part row gets "Too big for {names}" when that list is non-empty.

- [ ] **Step 1: Write failing tests:** `fits_chip_resolves_volume`, `fits_chip_dropped_for_archived_printer`, `card_shows_too_big_without_recipe`, `partly_chip_only_with_fits_filter`, `model_fit_line_text` (all three groups, and the "all" case), `measured_event_refreshes_cached_cards`.
- [ ] **Step 2: Run** `cargo test -p printdex-app fits card_shows partly model_fit measured_event` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p printdex-app` → pass.
- [ ] **Step 5: Commit** `feat(app): fits filter, too-big chip, model fit line`.

### Task 8: Verify, screenshot, PR

- [ ] **Step 1:** `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace` → clean.
- [ ] **Step 2:** Build a demo library with models that fit, partly fit and are too big for an A1 mini + P1S. Launch the app under Xvfb (see project memory `cloud-app-screenshots.md`). Screenshot dark + light: printer volume row, filter menu with "Fits P1S" active (Partly chip visible), grid with a Too big chip, model page fit line, status bar measuring progress. Save them to `docs/screenshots/fits/`.
- [ ] **Step 3:** Open the PR into `dev` (closes #298 by hand after merge), with screenshots and the bench numbers from Tasks 4 and 5.
