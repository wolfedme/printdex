# Slicer prefill Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Log a print fills layer, nozzle, temperatures, infill, walls, supports, adhesion, printer, time and grams from the model's sliced file (Bambu Studio / OrcaSlicer `.gcode`, `.gcode.3mf`, sliced project 3MF). Sliced files attach to their model instead of becoming fake models, and existing fake ".gcode" models hand their data to the real model.

**Architecture:** A pure reader `printdex-mesh/src/sliced.rs` turns a file into `SlicedSettings`. In core, `walk::classify` gets `FileKind::Sliced`. Grouping attaches sliced files to models as assets with `kind = 'sliced'`. A one-time merge pass moves data off fake models. `sliced_api.rs` lists a model's sliced sources and reads them through a size+mtime cache. The existing `usage_prefill` / `duration_estimate` take the chosen source. The app adds a Sliced file row to Log a print (fill rule, marks, recipe hints, drop) and a Sliced group on the model page.

**Tech Stack:** Rust, tokio, sqlx/SQLite (`.sqlx` offline data), zip + quick-xml + serde_json (already deps), iced, Fluent.

**Spec:** `docs/superpowers/specs/2026-12-15-printdex-slicer-prefill-design.md` (approved by Max 2026-12-16, PR #278, issue #272).

## Global Constraints

- No `unsafe`. No new crates. Buffered reads only, never mmap.
- Read-only: never write, rename or re-slice a sliced file. Never talk to a printer.
- Bambu Studio and OrcaSlicer only. A PrusaSlicer/Cura/unknown `.gcode` is listed but fills nothing. No `.bgcode`.
- Scans never open a sliced file (approach A). Settings are read on demand and cached by (library, rel_path, size, mtime_ns). The cache is local only: not synced, not backed up.
- The sliced file wins over the recipe. A field the user typed in is never overwritten.
- G-code reads are bounded: the first 64 KiB plus a tail window of at most 2 MiB. ZIP entries use the existing `MAX_CONFIG` cap and EOCD checks.
- `.gcode.3mf` and `.gcode` (ignoring ASCII case) are `FileKind::Sliced`: never parts, never thumbnailed, never a model.
- Sliced files take no part in model identity or fingerprints.
- Migration `0019_sliced.sql`. When queries change: `DATABASE_URL=sqlite://$PWD/target/dev.db` (set it in every command), then `cargo sqlx prepare --workspace`.
- Every user-visible string goes through Fluent (`i18n.rs`, `en` file). Light and dark. Theme tokens only.
- Feature PRs target `dev`. Attach screenshots to the PR (Max's rule).

## Review Focus

- A `.gcode` from PrusaSlicer, or a truncated/garbage `.gcode`, sits beside a model. Expected: it's listed, fills nothing, no error toast, no panic. Test in Task 1 (`prusa_gcode_fills_nothing`, `truncated_gcode_is_ok`) and Task 4 (`unknown_gcode_listed_without_settings`).
- A NAS file whose mtime changes but whose size doesn't (re-slice to the same size). Expected: the cache misses and the file is read again. Test in Task 4 (`cache_misses_on_mtime_change`).
- The user types a layer height, then switches the sliced file or plate. Expected: the typed value stays and untouched fields refill. Test in Task 5 (`switching_source_keeps_typed_fields`).
- A fake ".gcode" model with prints whose file now joins a model that has a recipe of its own. Expected: prints, photos and tags move; the target's recipe stays; the fake model's recipe text lands in notes under "From <file>". Test in Task 3 (`merge_keeps_target_recipe_and_notes_the_other`).
- A sliced file beside two single-file models where no stem rule matches. Expected: it isn't attached, and no model gets it at random. Test in Task 2 (`ambiguous_sliced_file_is_unattached`).

---

### Task 1: Sliced-file reader (`printdex-mesh`)

**Files:** Create `crates/printdex-mesh/src/sliced.rs` and fixtures in `crates/printdex-mesh/tests/fixtures/sliced/`. Modify `lib.rs` (exports) and `threemf.rs` (make `entry_name`, `read_entry`, `zip_err`, `attr`, `MAX_CONFIG` `pub(crate)`).

**Interfaces (Produces):**
```rust
pub enum SlicedKind { Gcode, GcodeThreeMf, ProjectThreeMf }
pub enum Slicer { BambuStudio, OrcaSlicer }
pub enum SupportsRead { None, Normal, Tree }
pub enum AdhesionRead { None, Skirt, Brim, Raft }
pub struct PlateInfo { pub index: u32, pub name: Option<String>, pub seconds: Option<u64>,
    pub filaments: Vec<FilamentUse>, pub objects: Vec<String> }
pub struct SlicedSettings {
    pub slicer: Option<(Slicer, String /*version*/)>, pub printer: Option<String>,
    pub plates: Vec<PlateInfo>, pub plate: Option<u32>, // the plate the fields below describe
    pub layer_mm: Option<f32>, pub nozzle_mm: Option<f32>, pub nozzle_temp: Option<u16>,
    pub bed_temp: Option<u16>, pub infill_pct: Option<u8>, pub walls: Option<u8>,
    pub supports: Option<SupportsRead>, pub adhesion: Option<AdhesionRead>,
    pub material: Option<String>, pub filament: Option<String> }
impl SlicedSettings { pub fn is_empty(&self) -> bool } // no slicer recognised and nothing read
pub fn sliced_kind(file_name: &str) -> Option<SlicedKind> // .gcode / .gcode.3mf only; a plain .3mf is decided by the caller
pub fn read_sliced_gcode<R: Read + Seek>(reader: R, limits: Limits) -> Result<SlicedSettings>
pub fn read_sliced_3mf<R: Read + Seek>(reader: R, plate: Option<u32>, limits: Limits) -> Result<SlicedSettings>
pub fn has_slice_info<R: Read + Seek>(reader: R, limits: Limits) -> Result<bool>
```
Exported from `lib.rs` as-is. Material stays a string here; core maps it with its material parser.

- [ ] **Fixtures.** Build them from the real formats. Read OrcaSlicer's and BambuStudio's source on GitHub (`src/libslic3r/GCode.cpp`: header block, `CONFIG_BLOCK_START`; `Format/bbs_3mf.cpp`: `slice_info.config`, `model_settings.config`, plate gcode names) and write: `bambu.gcode` (header block + 20 toolpath lines + config block), `orca.gcode`, `prusa.gcode` (PrusaSlicer `; layer_height = 0.2` tail, no CONFIG_BLOCK), `two_plates.gcode.3mf` (plates 1 and 2, different objects, times and grams, `project_settings.config` JSON), `project_sliced.3mf` (a mesh + slice_info for one plate), `project_unsliced.3mf`. Keep each fixture under 64 KiB. Write the key list you confirmed into `sliced.rs`'s module doc comment.
- [ ] **Failing tests** in `sliced.rs` `mod tests`:
  - `bambu_gcode_reads_settings`: layer 0.2, nozzle 0.4, nozzle temp 220, bed temp from the key `curr_bed_type` names, infill 15 (from `"15%"`), walls 2, supports Tree from `enable_support = 1` + `support_type = tree(auto)`, adhesion Brim, printer "Bambu Lab X1 Carbon", material "PLA", slicer BambuStudio.
  - `orca_gcode_reads_settings`: same shape, slicer OrcaSlicer.
  - `prusa_gcode_fills_nothing`: `is_empty()`.
  - `truncated_gcode_is_ok`: the first 1 KiB of `bambu.gcode` → `Ok`, fields `None`, no panic.
  - `config_block_found_past_head`: config block placed after 3 MiB of padding is still read; padding of 3 MiB with the block cut off returns `Ok` with only header values.
  - `two_plates_default_is_newest_else_first`, `two_plates_pick_plate_2`: plate 2's seconds, grams and objects; `plate == Some(2)`.
  - `project_3mf_has_slice_info` true; `project_unsliced` false and `read_sliced_3mf` → `is_empty()`.
  - `sliced_kind`: `a.GCODE` → Gcode, `a.gcode.3mf` → GcodeThreeMf, `a.3mf` → None.
- [ ] **Run** `cargo test -p printdex-mesh sliced` → fails (module missing).
- [ ] **Implement.** G-code: read the head (64 KiB) for `; HEADER_BLOCK_START` (estimated time, slicer + version from the `generated by` line). Then seek to `len - min(len, 2 MiB)` and scan for `; CONFIG_BLOCK_START` … `; CONFIG_BLOCK_END`, parsing `; key = value` lines. Values that are lists are split on `,` or `;`, and the first filament slot is used. 3MF: `project_settings.config` JSON for settings, `slice_info.config` for plates (index, `prediction`, `<filament used_g>`, `<object name>`), `model_settings.config` for plate names. Default plate: the plate with the highest index that has a `prediction`, else 1 (the spec leaves "newest" to the builder; no timestamps exist per plate). Map the keys the same way for both formats (one `apply_key(&mut SlicedSettings, key, value, slot)`). Bad numbers become `None`.
- [ ] **Run** `cargo test -p printdex-mesh` → pass. `cargo clippy -p printdex-mesh --all-targets -- -D warnings`.
- [ ] **Commit** `feat(mesh): read Bambu/Orca sliced G-code and 3MF settings (#272)`.

### Task 2: Classify and attach sliced files (`printdex-core` scan)

**Files:** Modify `walk.rs` (`FileKind::Sliced`, `classify`), `grouping.rs` (attach pass), `scan.rs` (`unchanged_files` etc.: treat `Sliced` like `Other`), `db/files.rs` (`NewAsset.kind`, read/write `assets.kind`), `db/models.rs` (`AssetInfo.sliced: bool`). Create `migrations/0019_sliced.sql`. Test in `grouping.rs`/`walk.rs` unit tests and `tests/it/rescan.rs`.

**Interfaces (Produces):** `FileKind::Sliced`. `ModelGroup.sliced: Vec<usize>` (indexes into the files, ascending; stored as assets with `kind='sliced'`). `AssetInfo { id, rel_path, size, sliced: bool }`.

Migration `0019_sliced.sql` (all for Tasks 2–4):
```sql
ALTER TABLE assets ADD COLUMN kind TEXT NOT NULL DEFAULT 'file';
CREATE TABLE sliced_cache (library_id BLOB NOT NULL REFERENCES libraries(id) ON DELETE CASCADE,
  rel_path TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL,
  read_at INTEGER NOT NULL, settings TEXT NOT NULL, PRIMARY KEY (library_id, rel_path));
ALTER TABLE attempts ADD COLUMN sliced_from TEXT; -- JSON SlicedRef, NULL = none
ALTER TABLE libraries ADD COLUMN sliced_merge_done INTEGER NOT NULL DEFAULT 0;
```

- [ ] **Failing tests:**
  - walk: `classify("Benchy.gcode.3mf") == Sliced`, `classify("a.GCODE") == Sliced`, `classify("a.3mf")` unchanged.
  - grouping: `gcode_3mf_is_never_a_model` (a lone `x.gcode.3mf` in the root → no model; next to `x.3mf` → joins it). `same_stem_joins` (`Benchy.gcode.3mf` + `Benchy.3mf`). `longest_stem_prefix_joins` (`Benchy_PLA_0.2mm_1h2m.gcode` with `Benchy.stl` and `Ben.stl` → Benchy; separators `_`, ` `, `-`, `.`). `only_model_in_folder_joins`. `ambiguous_sliced_file_is_unattached` (two models, no stem match → no model's `sliced` holds it). `folder_model_takes_sliced_in_subtree` (a sliced file inside a folder model is in `sliced`, not `assets`).
  - it `rescan.rs`: `sliced_file_change_keeps_model_identity`: adding, touching and deleting a `.gcode` next to a model keeps the same `ModelId` and fingerprint, and the asset row's `kind` is `'sliced'`.
- [ ] **Run** `cargo test -p printdex-core grouping walk` and `--test it rescan` → fail.
- [ ] **Implement.** `DirNode` gets `sliced: Vec<usize>` (not `others`, not `has_printables`). After `visit` builds models, attach each directory's sliced files following spec §6 (folder model subtree first, then same stem, then longest prefix + separator, then the only single-file model in that folder). Fake-model data is Task 3; here the `.gcode.3mf` single-file model simply stops being produced (old rows go missing through the normal path until Task 3 runs first).
- [ ] **Run** the tests → pass; then `cargo test -p printdex-core` for the whole crate (scan suites are sensitive to `FileKind`).
- [ ] **Commit** `feat(core): sliced files attach to models, never become models (#272)`.

### Task 3: Move data off fake ".gcode" models (spec §5.1)

**Files:** Create `crates/printdex-core/src/db/sliced_merge.rs`. Modify `scan.rs` (call it after `apply_scan` when `sliced_merge_done = 0`), `db/mod.rs`. Test `tests/it/sliced_merge.rs` (+ `mod` in `tests/it/main.rs`).

**Interfaces:** Consumes Task 2's grouping. Produces `Db::merge_fake_sliced_models(lib: LibraryId, groups: &[ModelGroup], files: &[FileEntry]) -> Result<MergeReport { merged: u32, kept: u32 }>` and sets `libraries.sliced_merge_done = 1`.

A fake model is a `kind='file'` model whose only part's `rel_path` ends with `.gcode.3mf` (ignoring case). Its target is the model whose `sliced` now holds that path.

- [ ] **Failing tests:**
  - `merge_moves_prints_photos_tags`: the fake model has 2 attempts (one with a photo), tags `a`,`b`, and is in collection C. The target has 1 attempt and tag `b`. After the scan: the target has 3 attempts numbered by date, the photo file is still reachable, tags are `a`,`b`, it's in C, and the fake model row is gone (not `missing_since`).
  - `merge_keeps_target_recipe_and_notes_the_other`: both have recipes → the target's recipe is unchanged, and its notes end with `From Benchy.gcode.3mf` followed by the fake model's recipe rendered as text. Without a target recipe → the fake model's recipe moves.
  - `merge_queue_counts_add_up`, `merge_favourite_is_or`, `merge_source_url_kept_if_target_empty`.
  - `no_target_keeps_fake_model`: no model to join → the fake model stays as it is, and `kept == 1`.
  - `merge_runs_once`: a second scan doesn't call it (`sliced_merge_done = 1`).
  - `merge_trashes_fake_sidecar_and_rewrites_target`: `.Benchy.gcode.3mf.printdex.toml` goes to the OS trash through `file_ops` (journaled), and the target's sidecar holds the moved attempts.
  - `merge_syncs_as_edit_plus_removal`: in the existing two-install sync harness (`tests/it/sync.rs` helpers), install B sees the target with the moved attempts and no fake model.
- [ ] **Run** `cargo test -p printdex-core --test it sliced_merge` → fail.
- [ ] **Implement.** Use one transaction per fake model. Reuse the attempt, tag, collection, queue and photo SQL that sync aliasing uses (`sync/identity.rs`) where it fits. Retire the catalogue number in the same way removal does. Then mark the target's sidecar pending.
- [ ] **Run** the tests → pass. `cargo sqlx prepare --workspace`.
- [ ] **Commit** `feat(core): hand fake .gcode models' data to the real model (#272)`.

### Task 4: Engine API, cache, attempt field, printer match

**Files:** Create `crates/printdex-core/src/sliced_api.rs` and `db/sliced.rs`. Modify `filament_api.rs` (`usage_prefill`), `maintenance_api.rs` (`duration_estimate`), `model_data.rs` (`Attempt.sliced_from`, `NewAttempt.sliced_from`, `SlicedRef`), `db/prints.rs`, `sidecar.rs` (`SidecarAttempt.sliced_from`, skip if none), `sync/state.rs` + `sync/run.rs` (new `AttemptField::SlicedFrom`), `lib.rs`. Test `tests/it/sliced.rs`.

**Interfaces (Produces):**
```rust
pub enum SourcePath { Library(LibraryId, String /*rel*/), External(PathBuf) }
pub struct SlicedSource { pub path: SourcePath, pub file_name: String, pub kind: SlicedKind,
    pub mtime_ms: i64, pub info: Option<SlicedSettings> /* cached read, if any */ }
pub struct SlicedChoice { pub source: SourcePath, pub plate: Option<u32> }
pub struct SlicedRef { pub file: String, pub plate: Option<u32>, pub slicer: Option<String> } // serde, in attempts.sliced_from / sidecar / sync
impl Engine {
  pub async fn sliced_sources(&self, model: ModelId) -> Result<Vec<SlicedSource>>; // sliced assets + 3MF parts with slice info, newest mtime first
  pub async fn read_sliced(&self, choice: &SlicedChoice) -> Result<SlicedSettings>; // spawn_blocking, cache for Library paths
  pub async fn slicer_printer(&self, slicer_name: &str) -> Result<Option<String>>; // §9 printer rule
  pub async fn usage_prefill(&self, model: ModelId, parts: &[String], from: Option<&SlicedChoice>) -> Result<Vec<PrefillRow>>;
  pub async fn duration_estimate(&self, model: ModelId, parts: &[String], from: Option<&SlicedChoice>) -> Result<Option<(u32, DurationSource)>>;
}
```
`slicer_printer`: run the slicer's printer name through `maintenance::presets::search`. If its best exact name/alias hit is preset P and exactly one non-archived `Printer` has `model == Some(P.key)`, return that printer's `name`. Otherwise `None`.

- [ ] **Failing tests** (`tests/it/sliced.rs`):
  - `sources_list_sliced_assets_and_sliced_3mf_parts_newest_first`.
  - `read_uses_cache_when_size_and_mtime_match` (ChaosFs open counter: second read opens nothing), `cache_misses_on_mtime_change`.
  - `unknown_gcode_listed_without_settings`: a Prusa `.gcode` is in `sliced_sources`, and `read_sliced` returns `is_empty()`.
  - `scan_opens_no_sliced_file`: a ChaosFs open counter over a first scan and a rescan of a library holding 3 sliced files → 0 opens of those paths.
  - `external_file_reads_without_cache`.
  - `prefill_and_duration_follow_choice`: `usage_prefill`/`duration_estimate` with plate 2 return plate 2's grams and minutes. With `from: None`, they behave exactly as before (the existing tests stay green unchanged except for the new argument).
  - `slicer_printer_matches_one_preset_printer`, `slicer_printer_none_when_two_match`.
  - `attempt_sliced_from_round_trips_db_sidecar_sync`.
- [ ] **Run** → fail.
- [ ] **Implement.** The cache JSON is `SlicedSettings` via a serde mirror struct in core (the mesh crate stays serde-free). Prune cache rows whose path has no present asset or part in the same pass that marks assets missing. Update every caller of `usage_prefill` and `duration_estimate` (app `prints.rs`, queue page) to pass `None` for now.
- [ ] **Run** → pass; `cargo test -p printdex-core`; `cargo sqlx prepare --workspace`.
- [ ] **Commit** `feat(core): sliced sources, cached reads, printer match, attempt sliced_from (#272)`.

### Task 5: Log a print — sliced file row, fill rule, marks, hints, drop

**Files:** Modify `crates/printdex-app/src/log_form.rs` (state + pure logic), `prints.rs` (messages, tasks), `view/prints.rs` (row, marks, hints), `app.rs` (drop routing), `i18n` `en` strings. Tests in `log_form.rs` / `prints.rs` `mod tests`.

**Interfaces:** Consumes Task 4. New `LogForm` fields: `sliced: Vec<SlicedSource>`, `choice: Option<SlicedChoice>`, `from_slicer: BTreeSet<Field>`, `touched: BTreeSet<Field>`, `slicer_printer_hint: Option<String>`. New `Pr` messages: `SlicedLoaded(Vec<SlicedSource>)`, `PickSliced(Option<SlicedChoice>)`, `ChooseSlicedFile`, `SlicedRead(SlicedChoice, Result<SlicedSettings, Arc<CoreError>>)`. `LogForm::apply_sliced(&mut self, s: &SlicedSettings, recipe: Option<&Recipe>, printer: Option<String>)` and `LogForm::recipe_hints(&self, recipe: &Recipe) -> Vec<(Field, String, bool /*required*/)>`.

- [ ] **Failing tests:**
  - `preselects_newest_sliced_after_last_print` (else the newest, with `stale = true`).
  - `apply_sliced_fills_untouched_only`, `switching_source_keeps_typed_fields`.
  - `from_slicer_marks_follow_filled_fields`.
  - `recipe_hint_when_value_differs`, `required_field_hint_is_warning`, `hints_use_part_override_for_single_part`, `no_part_hints_when_parts_have_different_overrides`.
  - `plate_objects_set_parts_when_all_map` (and leave parts alone when one doesn't map).
  - `printer_filled_only_when_engine_matches` (else keep the last-print printer and set `slicer_printer_hint`).
  - `dropping_gcode_picks_it`, `dropping_image_still_adds_photo`.
  - `none_option_restores_recipe_values`.
  - `save_writes_sliced_from`.
- [ ] **Run** `cargo test -p printdex-app log_form prints` → fail.
- [ ] **Implement.** On OpenLog, load `sliced_sources`, preselect, read, then run `usage_prefill`/`duration_estimate` with the choice. Keep the existing `apply_duration`/`apply_prefill` guards. Place the row as the spec §9 sketch shows: the Sliced file pick_list, the Plate pick_list only when `plates.len() > 1`, the caption "from Bambu Studio 2.x · 1 h 12 m · 14 g", and the stale caption "sliced 12 Mar" when the pick is older than the last print. "Choose file…" uses the existing `rfd` file dialog filtered to `gcode`, `3mf`. Marks and hints use existing tokens (recipe-note colour; warning colour for required). Follow DESIGN.md for placement.
- [ ] **Run** → pass; `cargo clippy --workspace --all-targets -- -D warnings`.
- [ ] **Commit** `feat(app): Log a print fills from the sliced file (#272)`.

### Task 6: Model page — Sliced group

**Files:** Modify `crates/printdex-app/src/view/model.rs` (`part_groups` and the assets list), `i18n`.

- [ ] **Failing test:** `sliced_assets_render_in_own_group` (view helper that splits `AssetInfo` by `sliced`), and `format_pill_for_sliced` → "G-code" / "Sliced 3MF".
- [ ] **Implement** a "Sliced" group after the parts with file name, pill, age ("3 days ago") and the existing Open with menu (Open in slicer). Sliced files no longer show among plain assets.
- [ ] **Run** → pass. **Commit** `feat(app): sliced files on the model page (#272)`.

### Task 7: Verify and ship

- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- [ ] Bench: add 1 sliced file per 10 models to `printdex bench run` gen (`crates/printdex-cli/src/bench/gen.rs`, real headers from the Task 1 fixtures), run `bench run --report` at 100k and `bench check` → inside the current budgets.
- [ ] Screenshots (see project memory cloud-app-screenshots.md; demo library with real Task 1 fixtures copied in): Log a print with a sliced file picked (dark), the "recipe says 0.16 mm" hint (light), the two-plate pick, and the model page's Sliced group. Commit them in `docs/screenshots/slicer-prefill/`.
- [ ] Open the PR into `dev` with `Closes` for the task issues and #272, plus the screenshots.
