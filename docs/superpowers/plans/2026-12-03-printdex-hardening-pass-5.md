# Hardening Pass 5 (Speed at Scale) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make Printdex meet its budgets at 100k models: fix the measured hotspots in scanning, the file watcher, search, selection and bulk actions.

**Architecture:** Each task fixes one measured hotspot from the diagnosis (`.superpowers/sdd/p5/diagnosis.md`, git-ignored; numbers repeated here where they matter) and pins it with a test that fails on today's code: a correctness test for every changed code path plus, where the cost is algorithmic, a counting test (statements, rows loaded, fs calls) rather than a wall-clock test. Wall-clock numbers come from `printdex bench` at the end, recorded in the PR, not in CI.

**Tech Stack:** Rust, tokio, sqlx 0.9 (SQLite, offline `.sqlx`), notify 8, rayon, iced 0.14.

**Spec:** `docs/superpowers/specs/2026-11-23-printdex-hardening-design.md`, section "Pass 5 — Speed at scale". Issue: #217.

## Global Constraints

- 100k-model budgets: start to usable ≤ 1 s, search p95 ≤ 50 ms, subtree rescan ≤ 200 ms, unchanged rescan fingerprints 0, idle CPU ≤ 1 %, RSS ≤ 400 MB. 250k is measured and reported only.
- In the app, scrolling and typing in search stay at 60 fps (no `update`/`view` work over ~16 ms per frame or keystroke).
- Architecture work (paging the grid, lazy card facts, Select all over every match) is **out of scope**: it goes to Max as its own issue.
- The grouping rule (`grouping.rs` module doc, Max 2026-12-02) does not change in this pass. Since #200 a 3MF project file is its own model named after the file (`Text/t.3mf` → model "t").
- No `unsafe` (no `malloc_trim` FFI). No new dependencies except where a task names one.
- Directory-mtime skipping is not allowed (misses rewritten files; unreliable on SMB/NFS/FAT).
- No users yet: a new migration may change tables freely (next number is `0014`). After query changes: `DATABASE_URL=sqlite://$PWD/target/dev.db cargo sqlx prepare --workspace`, commit `.sqlx/`.
- Core integration tests live in the single binary `crates/printdex-core/tests/it/`. Repro test per fix.
- Disk is small: if a build fails with "no space", delete `target/debug/incremental` and the executables in `target/debug/deps`.

## Review Focus

1. A subtree rescan after a change that flips the parent's grouping (last printable deleted from a folder, a part folder added, a 3MF dropped into a folder model) gives the same models as a full rescan. Task 6 pins this with a property test.
2. An "unchanged" fast path that misses a real change (same size, new mtime; a pending 3MF material read; an opaque or missing file; a library whose skips changed) must fall through to the full path. Task 5 pins each.
3. A cancelled or superseded search never shows stale results and never leaves the UI waiting forever. Task 3 pins it.
4. Bulk edits on thousands of models still write sidecars and sync changes for every model, exactly once. Task 2 pins it.
5. Catalogue numbers stay unique and are never reused after set-based numbering. Task 4 keeps `catalogue_numbers_are_never_reused` green and adds a sidecar-claimed-number case.

---

### Task 1: Honest bench library and bench numbers

**Files:**
- Modify: `crates/printdex-cli/src/bench/gen.rs`, `crates/printdex-cli/src/bench/run.rs`
- Test: unit tests in `gen.rs`

**Interfaces:**
- Produces: `gen` reports `models` as `printdex_core::grouping::group_models(&entries).len()` over the generated files (make `group_models` and what it needs `pub` if they are not), so the report can't drift from the engine.

- [ ] **Step 1:** Test `generated_model_count_matches_grouping`: generate a small library (seed fixed, ~2,000 parts) in a temp dir, walk it with the engine's walker, group it, and assert the generator's reported `models` equals the grouped count, and that grouped count ≥ 0.9 × the number of model folders generated (i.e. 3MFs no longer explode folders).
- [ ] **Step 2:** Run it; it fails today (3MFs scattered into ~46 % of model folders).
- [ ] **Step 3:** Change placement: 3MFs are written only as project-shaped models: a folder `<name>/` holding one `<name>.3mf` and optionally `<name>.stl` (same stem, so they merge into one model), or a loose `<name>.3mf` in a container folder. Model folders made of STL/OBJ parts never get a 3MF. Keep the overall 3MF share near 10 % of parts. Fix the "About 5 % of parts are loose" comment to match the code (`0.25`). Write real (small, valid) 3MF archives only if it's cheap; 22-byte junk is acceptable for the bench.
- [ ] **Step 4:** In `run.rs`, measure idle CPU only after the monitor's start-up work is done (wait for the first `ScanFinished` after `start_monitor`, or 60 s), and report `rss_mb` both after the initial scan and at the end (`rss_mb` stays the end value; add `rss_scan_mb`).
- [ ] **Step 5:** Tests pass; commit `bench: generate project-shaped 3MFs and count models with the engine's grouping`.

### Task 2: Bulk material and tag edits in batches

Measured: `set_material` 1.6 ms per model (10k ≈ 16 s, holding the writer the whole time); tags have no bulk API (~1 ms each).

**Files:**
- Modify: `crates/printdex-core/src/user_data.rs`, `crates/printdex-core/src/db/organize.rs`, `crates/printdex-core/src/db/prints.rs` (recipes), the app's bulk set-material and bulk-tag handlers (#215 added bulk tag in the app; find it with `grep -n "tag" crates/printdex-app/src/app.rs`).
- Test: `crates/printdex-core/tests/it/` (new `bulk_edits.rs`, registered in `main.rs`)

**Interfaces:**
- Produces: `Engine::set_material(&self, ids: &[ModelId], material: Option<Material>) -> Result<usize>` keeps its signature; `Engine::add_tag_many(&self, ids: &[ModelId], name: &str) -> Result<usize>` and `Engine::remove_tag_many(&self, ids: &[ModelId], name: &str) -> Result<usize>` (count of models changed).

- [ ] **Step 1:** Tests:
  - `set_material_on_many_models_uses_few_transactions`: 3,000 models (build with the existing test-library helpers), `set_material` all to PETG; assert all 3,000 recipes have PETG, others' recipe fields are kept, and the number of write transactions is ≤ 10 (count via a test hook or `Db` counter; add a `#[cfg(any(test, feature = "test-support"))]` counter if none exists).
  - `bulk_tag_add_and_remove`: add tag "x" to 2,500 models, assert `tags()` shows count 2,500; remove from 1,000, shows 1,500; adding again to already-tagged models returns 0 changed.
  - `bulk_edits_notify_sidecars_and_sync_once_per_model`: with sidecars on, after a bulk edit every changed model's sidecar holds the new value after `flush_sidecars()`, and the change hook fired once per changed model (not zero, not twice).
- [ ] **Step 2:** Run; they fail (transaction count, missing API).
- [ ] **Step 3:** Implement: chunks of 1,000 ids per transaction; read old recipes / tags for the chunk in one query each; write with batched statements; `refresh_fts` once per model inside the chunk's transaction; fire the change hook per changed model after commit. Release the writer between chunks so a scan can interleave. The app's bulk actions call these instead of looping.
- [ ] **Step 4:** Tests pass; commit.

### Task 3: Snappy selection and search typing

Measured: `view()` with 5,000 picked 8.7–17 ms (O(n²): `targets_read_only` clones `picked` and does a linear `hits.iter().find` per id; each card does a linear `picked.contains`). Each keystroke runs a 5,000-row search + count (90–500 ms) with no debounce and no cancel. Broad prefixes ("s", 273k matches) spend ~350 ms in `bm25` ranking; the blank query sorts 333k rows by `name COLLATE NOCASE` without an index.

**Files:**
- Modify: `crates/printdex-app/src/files.rs`, `crates/printdex-app/src/view/files.rs`, `crates/printdex-app/src/app.rs` (`SearchChanged`, `run_search`), `crates/printdex-app/src/search.rs`, `crates/printdex-core/src/db/search.rs`
- Create: `crates/printdex-core/migrations/0014_scale.sql` (shared with Tasks 4 and 8; later tasks append to it while the branch is unmerged)
- Test: app unit tests next to the code; core `tests/it/search.rs` (or the existing search test file)

**Interfaces:**
- Produces: `picked` becomes an insertion-ordered set (`indexmap::IndexSet<ModelId>` if `indexmap` is already in the tree via `cargo tree -i indexmap`, else a `Vec` plus a `HashSet`); the read-only state of the selection is computed when the selection, the hits or the libraries change and stored, not recomputed in `view()`.

- [ ] **Step 1:** Tests:
  - App: `selection_view_is_linear`: 5,000 hits, all picked; time 20 calls of the selection bar's inputs (`targets_read_only` and `picked()` for every hit) and assert < 20 ms total in release, or better, assert no call clones or scans the whole selection (structure the code so `picked(id)` is O(1) and `read_only` is a stored field; test the stored field updates when a read-only library's model is added to/removed from the selection).
  - App: `typing_debounces_search`: send `SearchChanged` for "d","dr","dra" within the debounce window; assert exactly one search runs (for "dra"), using the app's test harness for `Task`s or by checking the pending-ticket state.
  - App: `superseded_search_results_are_dropped`: results for an older ticket arriving after a newer query don't replace hits (keep / extend the existing ticket test).
  - Core: `blank_query_uses_name_index`: `EXPLAIN QUERY PLAN` of the blank-query SQL mentions the new index and no `USE TEMP B-TREE FOR ORDER BY`.
  - Core: `broad_prefix_orders_by_name`: with more than the threshold of matches (make the threshold a `pub(crate) const BROAD_MATCHES: usize = 20_000` and lower it in the test via a parameter), results come back in name order and the call does not rank with bm25 (assert on the SQL chosen via a small pure function `fn rank_by_bm25(match_count_estimate) -> bool`).
- [ ] **Step 2:** Run; they fail.
- [ ] **Step 3:** Implement: debounce 120 ms (iced `Task` with a timer; a keystroke bumps the ticket, the timer fires the search only if its ticket is still current); results of superseded tickets are discarded before any work in `update`. Index in `0014_scale.sql`: `CREATE INDEX models_name_nocase ON models(name COLLATE NOCASE, rel_path) WHERE missing_since IS NULL;` (match the blank query's ORDER BY exactly; adjust if the query orders differently). Broad prefix: estimate matches cheaply (e.g. `SELECT count(*) FROM (SELECT 1 FROM models_fts WHERE … LIMIT BROAD_MATCHES+1)`) and above the threshold order by name. Do not add paging.
- [ ] **Step 4:** Tests pass; commit.

### Task 4: Fast first scan writes

Measured initial scan 103 s at 333k models: per-row writes 51 s (877k statements), `fill_path_materials` 24 s (unindexed `IS NULL` scan, quadratic rounds, 504k single-row updates), `assign_numbers` 24 s (two statements per model).

**Files:**
- Modify: `crates/printdex-core/src/db/files.rs` (`apply_scan` write path, `fill_path_materials`), `crates/printdex-core/src/db/numbers.rs`, `0014_scale.sql`
- Test: `tests/it/` (scan tests, numbers tests)

- [ ] **Step 1:** Tests:
  - `first_scan_statement_count_is_bounded`: scan a generated library of ~5,000 parts; assert the write path issued ≤ parts/50 + models/50 + 100 statements (count via the same test counter as Task 2), and the resulting rows equal what today's code produces (compare model/part/asset rows to a snapshot built by scanning the same tree; the existing scan tests should stay green unchanged).
  - `path_material_is_set_on_insert`: after a scan, no part has `path_material IS NULL`, and a part under `PETG/` has `petg` without `fill_path_materials` running (call the scan with it disabled, or assert it found 0 rows to fill).
  - `numbers_assigned_in_bulk_skip_sidecar_claims`: a library where sidecars claim numbers 5 and 7; a scan of 20 new models assigns unique numbers, skips 5 and 7, and `catalogue_numbers_are_never_reused` still passes.
- [ ] **Step 2:** Run; they fail.
- [ ] **Step 3:** Implement: multi-row `INSERT … VALUES (…),(…)` with ~100 rows per statement (stay under SQLite's 32,766 variable limit) via `sqlx::QueryBuilder` (runtime-checked queries are fine here); compute `Material::infer_from_path` in Rust and write `path_material` in the part insert/update; keep `fill_path_materials` for legacy rows only, with `CREATE INDEX parts_path_material_null ON parts(id) WHERE path_material IS NULL;`; numbering as one set-based `UPDATE … row_number() OVER (ORDER BY …)` keeping today's order, with the taken-check only for numbers sidecars claimed above `next_number`. Optionally rebuild FTS once after a first scan instead of per-row triggers, only if it measurably helps and the triggers stay correct for later edits.
- [ ] **Step 4:** Tests pass; commit.

### Task 5: Cheap unchanged full rescans and lower peak memory

Measured: unchanged full rescan 18 s (walk 0.8 s; `known_files` 4.7 s; `apply_scan` re-loads models+parts+assets 10.8 s); peak RSS 575 MB. sqlx decoding costs ~0.7 µs per column per row.

**Files:**
- Modify: `crates/printdex-core/src/scan.rs`, `crates/printdex-core/src/db/files.rs`
- Test: `tests/it/` scan tests

**Interfaces:**
- Produces: `apply_scan` takes the rows `known_files` already loaded (one load per scan); an unchanged fast path inside the scan.

- [ ] **Step 1:** Tests:
  - `unchanged_rescan_loads_rows_once_and_skips_apply`: scan, rescan unchanged; assert rows loaded on the rescan ≤ number of files + 1 query-count bound (test counter), and `apply_scan` was not entered (counter or a returned stat like `ScanSummary.fast_path = true`).
  - Fall-through cases, each asserting the change is picked up: same size with a new mtime; a file added; a file removed (goes missing); a 3MF whose material is pending (`material_fp != fp_hash`); a file listed as opaque/skipped whose state changed; a library root that is missing.
- [ ] **Step 2:** Run; they fail.
- [ ] **Step 3:** Implement: load the lean comparison columns once (`rel_path, size, mtime_ns`, plus whatever the fall-through checks need); if the walked set equals the present rows and none of the fall-through conditions hold, skip grouping and `apply_scan`. Otherwise pass the loaded rows into `apply_scan` instead of reloading. Make `ModelGroup` hold borrowed or shared strings instead of cloned `rel_path`/`name` where it is local. Process full scans one top-level scope at a time when that is simple (grouping never crosses top-level folders); skip it if it complicates the code.
- [ ] **Step 4:** Tests pass; commit.

### Task 6: Subtree rescans scoped to the model folder

Measured: one changed 9-file model costs 1.07 s; 3.2 s in a large top-level folder, because `scope_of` widens every subtree to its top-level folder.

**Files:**
- Modify: `crates/printdex-core/src/scan.rs` (`scope_of` and the scoped scan), maybe `grouping.rs` (a pure helper)
- Test: `tests/it/` scan tests, plus a property test

- [ ] **Step 1:** Tests:
  - `subtree_rescan_is_scoped_to_the_model_folder`: library with 10 top-level folders × 200 models; touch one file in one model; assert the rescan loaded rows only under that model's folder (test counter on rows loaded ≤ 50).
  - `scoped_rescan_matches_full_rescan` (property test, `proptest` is fine if already a dev-dependency, else a seeded random loop of ≥ 200 cases): random small trees; apply a random change (add/delete/rename printable, add/remove a part folder such as `stl/`, drop a 3MF into a folder model, delete the last printable of a folder); run the scoped subtree rescan for the changed path; compare the models/parts/assets to a fresh full scan of the same tree in another DB; they must be equal.
- [ ] **Step 2:** Run; the first fails, the second guards the change.
- [ ] **Step 3:** Implement: start from the nearest ancestor that is the root of a known model (or the changed dir itself); escalate one level while the change can flip the parent's decision (the folder gained/lost its only printables, a part folder is involved, or a 3MF appeared/disappeared under a folder model), up to the top-level folder as today's worst case. Skip `fill_path_materials` when no part was inserted or moved.
- [ ] **Step 4:** Tests pass; commit.

### Task 7: No surprise rescan when the watcher starts

Measured: on Linux, notify adds ~103k inotify watches without reading events; `IN_OPEN` events overflow the 16,384 queue; the monitor turns the overflow into a full rescan on every start (~20 s CPU at this size). With fewer watches allowed than folders, `watch()` fails and the monitor rescans every 15 minutes.

**Files:**
- Modify: `crates/printdex-core/src/monitor.rs`
- Test: `crates/printdex-core/tests/it/` monitor tests (fault/fake watcher if one exists)

- [ ] **Step 1:** Tests:
  - `startup_overflow_does_not_rescan_twice`: with a fake watcher that emits a `Rescan` flag while `watch()` is still being set up, `start_monitor` runs exactly one catch-up rescan after arming (count `ScanStarted`), not one per overflow.
  - `catch_up_rescan_finds_changes_made_while_closed`: change a file with no engine running, open + `start_monitor`, the change is seen without any watcher event.
  - `watch_limit_preflight_picks_timer_mode`: unit test of a pure `fn watch_mode(dirs: u64, max_watches: Option<u64>) -> WatchMode` (Linux reads `/proc/sys/fs/inotify/max_user_watches`): above 80 % of the limit → timer mode with the reason logged.
- [ ] **Step 2:** Run; they fail.
- [ ] **Step 3:** Implement: drop `Rescan`/overflow events that arrive before the watcher setup returns; after arming, run one deliberate catch-up rescan (cheap after Task 5); the preflight uses the walk's folder count from the last scan. The settings line that shows the watcher state says "checking every 15 minutes (too many folders to watch)" in timer mode; reuse existing text if there is one.
- [ ] **Step 4:** Tests pass; commit.

### Task 8: Faster NAS walks and filter chips

Measured: the walk makes 1.18 fs calls per file and runs on the 4-thread global rayon pool, so at 2 ms latency an unchanged rescan takes 380 s. Filter chips (format, multi-part, material) take 0.7–1.2 s because of correlated subqueries per model.

**Files:**
- Modify: `crates/printdex-core/src/walk.rs`, `crates/printdex-core/src/db/search.rs`, `crates/printdex-core/src/db/files.rs` (keep the new columns current), `0014_scale.sql`
- Test: `tests/it/` walk/scan and search tests

- [ ] **Step 1:** Tests:
  - `network_walk_runs_many_calls_in_flight`: with `ChaosFs` latency 20 ms on a tree of 400 files, a Network-kind library walks in < 400 × 20 ms / 12 (i.e. ≥ 12 calls in flight); the same walk returns the same entries as the local walk.
  - `filter_chips_use_model_columns`: `models.part_count` and `models.formats` (bitmask, one bit per `PrintableFormat`) match the parts after a scan, after adding a part, after deleting one; and the format / multi-part chip queries read them (`EXPLAIN QUERY PLAN` shows no correlated subquery on `parts`, or assert on the SQL).
- [ ] **Step 2:** Run; they fail.
- [ ] **Step 3:** Implement: a dedicated walk pool, 16 threads for Network libraries (4 otherwise), built once and reused; on Windows take size/mtime from `DirEntry::metadata()` (free there), keep `stat` elsewhere. Columns `part_count INTEGER NOT NULL DEFAULT 0`, `formats INTEGER NOT NULL DEFAULT 0` on `models`, backfilled in the migration and maintained in `apply_scan` and in file actions that move/delete parts. The material chip keeps its precedence (recipe → print → 3MF → path) and is not denormalised unless it is still over 50 ms after the index work.
- [ ] **Step 4:** Tests pass; commit.

### Task 9: Budgets and numbers

**Files:**
- Modify: `bench/baseline.json`, `crates/printdex-cli/src/bench/check.rs` if a new metric needs it

- [ ] **Step 1:** Run `printdex bench gen` at 100k and 250k models (release build) and `bench run` locally and with `--chaos-latency-ms 2`; record the tables for the PR (`/tmp/claude-0/p5/`).
- [ ] **Step 2:** Add `rss_scan_mb` and any new metric worth guarding to `bench/baseline.json` budgets (CI library), and update the baseline numbers from the CI library run.
- [ ] **Step 3:** Commit `bench: budgets for pass 5`.
