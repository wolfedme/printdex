# Slicer preset history and restore — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Printdex keeps every version of every Bambu Studio / OrcaSlicer user preset, warns when presets vanish, and restores them into the slicer; data backups carry the history.

**Architecture:** A new `printdex-core::presets` module (pure: paths, parsing, `.info`, change list, retention, alert rules) plus `presets_api` on `Engine` (capture pass, watcher task, restore). History is content-addressed blobs in `<data>/presets/blobs/` plus three tables and an alerts table. The data snapshot stages `presets/`. The app gets a Presets page, sidebar entry, toasts and Settings › Presets.

**Tech Stack:** Rust, tokio, sqlx/SQLite, notify 8, xxhash-rust (xxh3-128), serde_json, sysinfo 0.40 (`system` feature), trash 5.4, iced 0.14. No new crates.

**Spec:** `docs/superpowers/specs/2026-12-16-printdex-slicer-presets-design.md` (PR #286, approved by Max 2026-12-16). Issue #279.

## Global Constraints

- No `unsafe` code anywhere (project rule).
- Printdex only **reads** slicer folders, except Restore and its Undo. Undo removes only files Printdex wrote, through the OS trash, and only if their bytes are unchanged.
- Captured: `<config>/user/<account>/{machine,filament,process}/**/*.json` and the sibling `.info`. Every account folder, symlinks not followed, files over 4 MB skipped.
- Full pass at engine start and every 15 min. Watcher debounce 2 s.
- Mass deletion = **3 or more** presets of one root and account deleted in one pass.
- Retention: past **200** versions, keep the first, the newest **50**, and one per day before that.
- Restore is refused while the slicer runs: "Close Bambu Studio to restore" / "Close OrcaSlicer to restore".
- All writes go to a temp file and are renamed in the same folder.
- Feature PRs target `dev`. Close issues by hand after merge. Attach screenshots to the PR.
- Migration: the next free number at build time. 0019 is taken by PR #273, so check `dev` and the open PRs first.
- When queries change: `DATABASE_URL=sqlite://$PWD/target/dev.db`, then `cargo sqlx prepare --workspace`.

### `.info` rules for a restored preset (researched from slicer source, 2026-12-16)

These come from Bambu Studio `master` and OrcaSlicer `main`: `Preset::save_info`, `PresetCollection::get_user_presets`, `PresetBundle::remove_users_preset` and `GUI_App::sync_preset`.
- `.info` is `key = value` lines: `sync_info`, `user_id`, `setting_id`, `base_id`, `updated_time`.
- On a cloud sync the slicer **deletes a local preset file** that the cloud list lacks, when `sync_info` is empty and `setting_id` is non-empty. A restored preset that keeps its old `setting_id` would be wiped again.
- A preset with empty `setting_id` and empty `sync_info` is **uploaded as new**, but only if `base_id` is set or it has no `inherits`.
- So a restored `.info` is: `sync_info =` (empty), `user_id = <target account folder name; empty for "default">`, `setting_id =` (empty), `base_id = <captured base_id>`, `updated_time = <now, unix seconds>`. With no captured `.info`, write one with empty `base_id`. It then stays local and isn't uploaded, which is acceptable.
- The slicer itself deletes preset JSON it can't parse, or that has no `version` key. Never restore a blob that fails `parse_preset` (Task 1).

## Review Focus

1. **A slicer writing a preset mid-pass** (half-written JSON): it is not recorded and not marked deleted. Retried next pass. Test in Task 3.
2. **The slicer running while the user clicks Restore**: refused, and nothing is written. Test in Task 5.
3. **Restoring over an existing file whose content changed since the version was picked**: the current bytes are captured as a version first, so Undo brings them back. Test in Task 5.
4. **A config folder deleted outright** (uninstall): no flood of "deleted" rows and one "folder gone" alert. A user-added folder that vanishes gets no alert. Test in Task 3.
5. **Unicode or odd preset names** (`@`, spaces, `/` in the name field versus the file name): `rel_path` comes from the file name and display comes from the `name` field. A restore writes back to the exact original `rel_path`. Test in Task 5.

---

### Task 1: Pure preset logic (`presets` module)

**Files:**
- Create: `crates/printdex-core/src/presets/mod.rs`, `presets/paths.rs`, `presets/parse.rs`, `presets/diff.rs`, `presets/rules.rs`
- Modify: `crates/printdex-core/src/lib.rs` (`pub mod presets;`)

**Interfaces (produces):**
```rust
pub enum Slicer { BambuStudio, OrcaSlicer }            // as_str(): "bambu_studio" | "orca_slicer"
pub enum PresetKind { Machine, Filament, Process }     // dir(): "machine" | "filament" | "process"
pub struct DetectedRoot { pub slicer: Slicer, pub path: PathBuf, pub flatpak: bool }
pub fn candidate_roots(home: &Path, appdata: Option<&Path>, os: Os) -> Vec<DetectedRoot>; // existing-or-not; caller filters by user/ existing
pub enum Os { Linux, MacOs, Windows }  // Os::current()
pub fn slicer_of_folder(path: &Path) -> Option<Slicer>; // for user-added folders: by folder name, else None → user picks
pub struct PresetMeta { pub name: String, pub inherits: Option<String> }
pub fn parse_preset(bytes: &[u8]) -> Option<PresetMeta>; // None if not JSON object, no "name", or no "version"
pub struct InfoFile { pub sync_info: String, pub user_id: String, pub setting_id: String, pub base_id: String, pub updated_time: i64 }
pub fn parse_info(text: &str) -> InfoFile;             // missing keys → empty / 0
pub fn restored_info(captured: Option<&InfoFile>, account: &str, now_s: i64) -> String; // the rules above
pub struct Change { pub key: String, pub old: Option<String>, pub new: Option<String> }
pub fn change_list(old: &[u8], new: &[u8], cap: usize) -> (Vec<Change>, usize /*total*/); // top-level keys; values rendered compact JSON, arrays joined ", "
pub fn thin(versions: &[(i64 /*seen_at ms*/, VersionId)]) -> Vec<VersionId>; // ids to drop
pub fn mass_deleted(deleted_in_pass: usize) -> bool;   // >= 3
pub fn left_behind(accounts: &[(String, i64 /*newest mtime*/, BTreeSet<String> /*names*/)]) -> Option<(String /*from*/, String /*to*/, usize)>;
pub fn running_slicers(process_names: impl Iterator<Item = String>) -> BTreeSet<Slicer>;
```
Paths per spec §5. Flatpak ids: `com.bambulab.BambuStudio`, `com.orcaslicer.OrcaSlicer`, `io.github.softfever.OrcaSlicer`. Process match is case-insensitive on the name with `.exe` stripped: Bambu = `bambu-studio` | `bambustudio` | `bambu studio`. Orca = `orca-slicer` | `orcaslicer`.

- [ ] **Step 1: Write the failing unit tests** (in each file's `#[cfg(test)]`):
  - `linux_roots_include_native_and_flatpak`: home `/h` → contains `/h/.config/BambuStudio`, `/h/.var/app/com.orcaslicer.OrcaSlicer/config/OrcaSlicer` (flatpak true), `/h/.var/app/io.github.softfever.OrcaSlicer/config/OrcaSlicer`.
  - `macos_and_windows_roots`: `/h/Library/Application Support/OrcaSlicer`. appdata `C:\A` → `C:\A\BambuStudio`.
  - `parse_preset_reads_name_and_inherits`: `{"name":"My PLA","inherits":"Bambu PLA Basic @BBL X1C","version":"2.0.0.0"}` → name and Some(inherits). `inherits: ""` → None.
  - `parse_preset_rejects_broken_and_versionless`: `{"name":` → None; `{"name":"x"}` → None.
  - `restored_info_clears_cloud_ids`: captured `setting_id=PFUS1, base_id=GFSA04, sync_info=update, user_id=123` with account `456`, now 1700 → text has `sync_info = \n`, `user_id = 456`, `setting_id = \n`, `base_id = GFSA04`, `updated_time = 1700`. Account `default` → `user_id = ` empty.
  - `change_list_reports_changed_added_removed_and_caps`: old `{"a":"1","b":["0.2"],"c":"x"}`, new `{"a":"2","b":["0.2"],"d":"y"}` → a changed, c removed, d added, b absent. With cap 1 → 1 change, total 3.
  - `thin_keeps_first_newest_50_and_daily`: 260 versions one hour apart → kept = first + newest 50 + one per day before; under 200 → nothing dropped.
  - `mass_deleted_threshold`: 2 → false, 3 → true.
  - `left_behind_picks_newest_as_active`: `default` (mtime 10, {A,B}) and `1234` (mtime 20, {A}) → Some(("default","1234",1)).
  - `running_slicers_matches_names`: `["bambu-studio","OrcaSlicer.exe","firefox"]` → both.
- [ ] **Step 2: Run** `cargo test -p printdex-core --lib presets` — expect compile failure.
- [ ] **Step 3: Implement** the signatures above. `change_list` uses `serde_json::Value` over top-level object keys and sorts the output by key.
- [ ] **Step 4: Run** `cargo test -p printdex-core --lib presets` — all PASS. Then `cargo clippy -p printdex-core --all-targets -- -D warnings`.
- [ ] **Step 5: Commit** `presets: pure paths, parsing, .info, change list, rules (#279)`.

### Task 2: Tables and queries

**Files:**
- Create: `crates/printdex-core/migrations/00NN_presets.sql`, `crates/printdex-core/src/db/presets.rs`
- Modify: `crates/printdex-core/src/db/mod.rs`, `crates/printdex-core/src/ids.rs` (`PresetRootId`, `PresetId`, `PresetVersionId`, `PresetAlertId`: UUID v7 newtypes like the existing ids)

**Schema:**
- `preset_roots(id BLOB PK, slicer TEXT, path TEXT UNIQUE, added_by TEXT CHECK IN ('detected','user'), enabled INTEGER DEFAULT 1, gone_since INTEGER NULL)`
- `presets(id BLOB PK, root BLOB REFERENCES preset_roots ON DELETE CASCADE, account TEXT, kind TEXT, rel_path TEXT, name TEXT, inherits TEXT NULL, first_seen INTEGER, last_seen INTEGER, deleted_at INTEGER NULL, file_size INTEGER, file_mtime INTEGER, UNIQUE(root, account, kind, rel_path))`
- `preset_versions(id BLOB PK, preset BLOB REFERENCES presets ON DELETE CASCADE, seen_at INTEGER, json_hash TEXT, info_hash TEXT NULL, json_size INTEGER, source TEXT CHECK IN ('capture','restore'))` with an index on `(preset, seen_at)`
- `preset_alerts(id BLOB PK, kind TEXT CHECK IN ('deleted','left_behind','root_gone'), root BLOB, from_account TEXT NULL, to_account TEXT NULL, presets TEXT /* JSON array of preset ids */, raised_at INTEGER, closed_at INTEGER NULL)`

These tables are not synced (spec non-goal), so leave them out of `sync/state.rs`.

**Interfaces (produces), on `Db` in `db/presets.rs`:** `upsert_root`, `roots() -> Vec<RootRow>`, `set_root_gone(id, Option<i64>)`, `repoint_root(id, new_path)`, `presets_of(root) -> Vec<PresetRow>`, `record_version(preset_key, meta, hashes, size, mtime, source, now) -> Option<PresetVersionId>` (inserts the preset if new and returns None when the hashes equal the newest version's), `mark_deleted(ids, now)`, `undelete(id)`, `versions(preset) -> Vec<VersionRow>`, `drop_versions(ids)`, `referenced_hashes() -> HashSet<String>`, `open_alert(kind, root, from, to, ids, now)`, `open_alerts()`, `close_alert(id, now)`, `list_presets(filter: PresetFilter) -> Vec<PresetListRow>` (joins the newest version and the version count). `PresetFilter { slicer: Option<Slicer>, kind: Option<PresetKind>, deleted: Option<bool>, search: String, ids: Option<Vec<PresetId>> }`.

- [ ] **Step 1: Failing test** `tests/it/presets.rs::db_records_versions_only_on_change` (register in `tests/it/main.rs`): record the same hashes twice → one version. Changed info hash → two versions. `mark_deleted` then `list_presets(deleted: Some(true))` shows it.
- [ ] **Step 2: Run** `cargo test -p printdex-core --test it presets::db_` — FAIL.
- [ ] **Step 3: Implement** the migration and queries. Then `cargo sqlx prepare --workspace`.
- [ ] **Step 4: Run** the same — PASS.
- [ ] **Step 5: Commit** `presets: tables and queries (#279)`.

### Task 3: Capture pass and blob store

**Files:**
- Create: `crates/printdex-core/src/presets_api.rs` (Engine methods), `crates/printdex-core/src/presets/store.rs` (blobs)
- Modify: `crates/printdex-core/src/events.rs`, `crates/printdex-core/src/engine.rs` (field `presets: Arc<presets_api::PresetState>`, a `home_override` for tests via `EngineOptions`)

**Interfaces (produces):**
```rust
// store.rs
pub struct BlobStore { dir: PathBuf }            // <data>/presets/blobs
impl BlobStore { pub fn put(&self, bytes: &[u8]) -> io::Result<String /*xxh3-128 hex*/>; pub fn get(&self, hash: &str) -> io::Result<Vec<u8>>; pub fn gc(&self, keep: &HashSet<String>) -> io::Result<usize>; }
// events.rs
EngineEvent::PresetsChanged
EngineEvent::PresetAlert(PresetAlertView)        // raised once when an alert opens
// presets_api.rs
pub struct CaptureSummary { pub new_versions: usize, pub deleted: usize, pub roots_gone: usize }
impl Engine {
  pub async fn capture_presets(&self) -> Result<CaptureSummary>;
  pub async fn preset_roots(&self) -> Result<Vec<PresetRootView>>;   // path, slicer, added_by, enabled, gone, preset count
  pub async fn add_preset_root(&self, path: PathBuf, slicer: Slicer) -> Result<()>;
  pub async fn set_preset_root_enabled(&self, id: PresetRootId, on: bool) -> Result<()>;
  pub async fn presets_history_bytes(&self) -> Result<u64>;
}
```
How one pass works: sync the detected roots into the table, then walk each enabled root whose `user/` exists. Skip a file when its size and mtime match `presets` and the newest version exists. Otherwise read it (cap 4 MB). `parse_preset` → None means skip, with no delete mark. Put the blobs, then `record_version`. Presets in the DB that weren't seen and whose root is present get `mark_deleted`. Then the rules: `mass_deleted` per root and account opens a `deleted` alert, and `left_behind` opens a `left_behind` alert when no open alert for that pair exists. A root whose `user/` is missing gets `set_root_gone` (deleted marks are not touched), and a detected root also opens a `root_gone` alert. Then thin and gc. The pass runs on `spawn_blocking` for file I/O and holds a `tokio::sync::Mutex` so passes never overlap.

- [ ] **Step 1: Failing tests** in `tests/it/presets.rs`, with a temp "home" laid out like `~/.config/BambuStudio/user/default/filament/My PLA.json` (+ `.info`):
  - `first_capture_records_every_preset`
  - `edit_makes_a_version_identical_rewrite_does_not` (touch mtime with the same bytes → no version)
  - `half_written_json_is_skipped_not_deleted` (Review Focus 1)
  - `delete_keeps_history`
  - `three_deletes_open_one_alert` (and a second pass opens no second alert)
  - `account_switch_opens_left_behind`
  - `removed_config_folder_marks_root_gone_not_deleted` and `user_added_root_gone_has_no_alert` (Review Focus 4)
  - `oversized_and_symlinked_files_are_skipped`
- [ ] **Step 2: Run** `cargo test -p printdex-core --test it presets::` — FAIL.
- [ ] **Step 3: Implement** the methods above.
- [ ] **Step 4: Run** — PASS. Then run clippy.
- [ ] **Step 5: Commit** `presets: capture pass, blob store, alerts (#279)`.

### Task 4: Watcher task

**Files:** Modify `presets_api.rs`, `crates/printdex-core/src/supervise.rs` (`TaskName::PresetWatch`), `crates/printdex-app/src/app.rs` (start at boot next to `start_monitor`).

**Interfaces (produces):** `pub fn Engine::start_preset_watch(&self) -> PresetWatch`, plus `PresetWatch::stop(self)`, which is shaped like `Monitor`. `pub struct PresetWatchConfig { pub interval: Duration /*15 min*/, pub debounce: Duration /*2 s*/ }` and `start_preset_watch_with(config)`.

It runs a pass at start, then on each debounced `notify` event under any enabled root's `user/` (recursive, `follow_symlinks(false)`), and on the interval. It re-reads the roots after `add_preset_root` / `set_preset_root_enabled`, through an internal `Notify`. It respects Settings off (Task 7) through `set_preset_root_enabled` on all roots, or a `presets_enabled` flag in `PresetState`.

- [ ] **Step 1: Failing test** `watcher_captures_an_edit_within_debounce` (config interval 1 h, debounce 100 ms; write a file, wait up to 3 s for a `PresetsChanged` event, assert 2 versions).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `presets: watcher task (#279)`.

### Task 5: Restore and undo

**Files:** Modify `presets_api.rs`. Create the tests in `tests/it/presets.rs`.

**Interfaces (produces):**
```rust
pub enum RestoreTarget { Original, Account(String) }
pub struct RestoreOutcome { pub written: Vec<PathBuf>, pub undo: RestoreUndo }
pub struct RestoreUndo { entries: Vec<(PathBuf, Option<PresetVersionId> /*before*/, String /*hash written*/)> }  // Clone, opaque
pub enum CoreError::SlicerRunning(Slicer)     // new variant, Display "Close Bambu Studio to restore" / "Close OrcaSlicer to restore"
impl Engine {
  pub async fn restore_preset_version(&self, version: PresetVersionId, target: RestoreTarget) -> Result<RestoreOutcome>;
  pub async fn restore_deleted(&self, presets: Vec<PresetId>, target: RestoreTarget) -> Result<RestoreOutcome>; // newest version of each
  pub async fn undo_preset_restore(&self, undo: RestoreUndo) -> Result<()>;
  pub async fn preset_versions(&self, preset: PresetId) -> Result<Vec<PresetVersionView>>; // with change_list vs previous (cap 20)
  pub fn running_slicers(&self) -> BTreeSet<Slicer>;   // sysinfo refresh of processes; overridable in tests via EngineOptions
}
```
Rules: check `running_slicers` first and write nothing if the root's slicer runs. Before writing to an existing path, capture its current bytes as a version (Review Focus 3). Write the JSON with temp + rename, then write `restored_info(captured, account, now)`. Record the written state as a version with `source = 'restore'` and call `undelete`. Close alerts whose presets are all present again. Undo puts back the `before` version, or, where there was none, sends the file to the trash with `trash::delete`, but only if the file's hash equals the hash written. The `.info` follows its JSON.

- [ ] **Step 1: Failing tests:** `restore_version_writes_json_and_cleared_info`, `restore_refused_while_slicer_runs` (fake running set, Review Focus 2), `restore_over_changed_file_captures_it_first`, `restore_deleted_batch_closes_alert`, `restore_into_other_account`, `undo_puts_back_previous_or_trashes_new` (trash test `#[ignore]` on CI-headless Linux if the trash isn't available; assert the before-version case unconditionally), `odd_names_round_trip` (`"PLA @Bambu Lab X1C 0.4 nozzle (2).json"`, Review Focus 5).
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `presets: restore with cloud-safe .info and undo (#279)`.

### Task 6: Backups and a new computer

**Files:** Modify `crates/printdex-core/src/backup/data.rs` (`stage_files` also links `presets/blobs`), `backup/run.rs` (pass the dir), `backup/restore.rs` (`apply_staged`: **merge** staged `presets/blobs` into live, never move aside; blobs are content-addressed), `presets_api.rs` (re-pointing at the start of each pass).

Re-pointing per spec §9: a root whose `path` is missing, while no other root row of the same slicer exists at a detected path, moves to the detected root (`repoint_root`). If two detected roots of that slicer exist, it opens a `root_gone` alert, and `PresetRootView.needs_choice = true` makes Settings ask. Expose `pub async fn choose_preset_root(&self, old: PresetRootId, new_path: PathBuf) -> Result<()>`.

- [ ] **Step 1: Failing tests:** in `tests/it/backup_data.rs`, `data_snapshot_includes_preset_blobs`. In `tests/it/backup_restore.rs`, `restore_merges_preset_blobs`. In `tests/it/presets.rs`, `old_root_repoints_to_detected_root_and_shows_deleted` and `two_candidates_wait_for_choice`.
- [ ] **Step 2: Run** — FAIL. **Step 3: Implement.** **Step 4: Run** — PASS, including all existing `backup_*` tests.
- [ ] **Step 5: Commit** `presets: carry history in data backups and re-point roots (#279)`.

### Task 7: CLI

**Files:** Modify `crates/printdex-cli/src/main.rs`.

`printdex presets` lists roots and presets with version counts and deleted marks. `printdex presets capture` runs one pass. `printdex presets restore <preset-id> [--version <id>]`. This is for scripting and the manual cloud test in Task 10.

- [ ] **Step 1:** Add the subcommands. **Step 2:** In a temp home, `cargo run -p printdex-cli -- --data-dir /tmp/pd presets capture` prints a summary. **Step 3: Commit** `cli: presets commands (#279)`.

### Task 8: Page mockups for Max (gate before Task 9)

- [ ] **Step 1:** Make 2–3 Presets page layouts (Frosted print, current theme tokens), in the same style as `printdex/maintenance/printers-layouts.html`, in `/mnt/project-files/printdex/presets/presets-layouts.html`. Each shows: list with filters, detail panel with timeline and change list, alert banner, empty state.
- [ ] **Step 2:** Post them to Max with a decision card. **Do not start Task 9 until he picks.**

### Task 9: App UI

**Files:** Create `crates/printdex-app/src/presets_ui.rs` (state, messages, update) and `crates/printdex-app/src/view/presets.rs`. Modify `app.rs` (`Screen::Presets`, `Message::OpenPresets`, toast on `PresetAlert`), `view/sidebar.rs` (entry next to Printers/Filament, dot while `open_alerts()` is non-empty), `view/settings.rs` + `settings.rs` (Settings › Presets: on/off persisted as `presets.enabled` in settings.toml, roots with slicer and count, "Add folder…" via the existing folder picker, "History uses N MB", the API-key/encryption note, the root choice when `needs_choice`), the i18n Fluent strings, and the command list entry.

Behaviour per spec §10 and Max's chosen layout: grouped slicer › account › kind. Account labels: `default` → "Not signed in", numeric → "Bambu Cloud account", UUID → "OrcaCloud account", else the folder name. Filters: slicer, kind, Present/Deleted, search. Detail: versions with change lists and Restore/Reveal. Restore disabled with the `SlicerRunning` text while the slicer runs (poll `running_slicers` every 2 s only while the page is open). Toast after restore with Undo. Alert banner with "Restore all" and "Dismiss". Keyboard: arrows, Enter, Esc.

- [ ] **Step 1:** Unit tests in `presets_ui.rs` for the account label and filter-to-query mapping. **Step 2:** Implement. **Step 3:** `cargo test -p printdex-app` and clippy PASS. **Step 4:** Screenshots (dark and light page, detail with change list, mass-deletion toast, Settings › Presets) per `cloud-app-screenshots` notes, into `docs/screenshots/presets/`. **Step 5: Commit** `app: Presets page, alerts and settings (#279)`.

### Task 10: Verification and PR

- [ ] `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`. All PASS.
- [ ] Manual cloud check (needs Max, or a signed-in slicer on his Linux machine): delete 3 user presets in Bambu Studio and close it. Restore them in Printdex, start the slicer, wait for its sync, restart it, and check the presets are still there and in the cloud. Repeat in OrcaSlicer with OrcaCloud. If one fails, switch that slicer to the spec's fallback (restore as "<name> (restored)" with no `.info`) and note it in the PR.
- [ ] Open a PR into `dev` with screenshots, "Refs #279" and the task issues. Close the issues by hand after merge.
