# Hardening Pass 3 (Hostile Environments) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A hostile environment produces a clear state or message, never corruption or a hang. This covers a second running copy, a data folder on a share, odd file names, a full disk, a NAS that drops mid-operation, read-only or partly unreadable libraries, a clock that jumps back, and a missing keyring or trash.

**Architecture:**
- Core gets an instance lock in the data folder and picks the journal mode by the data folder's volume kind.
- A scan records the files it skipped, and the app shows them.
- Paths are compared NFC-normalized wherever two installs (or a backup) meet.
- Storage-full conditions surface as `CoreError::DiskFull` or `EngineEvent::DiskFull` instead of per-file noise.
- The sweep items get one reproducing test each and are fixed or logged in the follow-up issue.

**Tech Stack:** Rust 1.94 (std `File::try_lock`), tokio, sqlx/SQLite, iced 0.14, `unicode-normalization` (MIT/Apache-2.0).

**Spec:** `docs/superpowers/specs/2026-11-23-printdex-hardening-design.md`, section "Pass 3 — Hostile environments".

## Global Constraints

- Never add `unsafe` code (`unsafe_code = "forbid"`). Platform calls go through std or safe crates. New crates must pass cargo-deny and be GPL-3.0-compatible.
- No one uses Printdex yet. DB and file formats may change without migrations for old installs. A new table goes in a new migration.
- Every fix comes with a test that reproduces it. Write the test first and watch it fail.
- Anti-goals:
  - Don't refuse more than needed. One unreadable folder never stops a scan.
  - No error dialogs for things Printdex recovers from by itself.
  - No regression of `bench/baseline.json` budgets.
- One PR for the pass, into `dev`, with the `ci: full` label. It must be green on Linux, Windows and macOS, and the Linux PR job must stay under 5 minutes.
- User-facing text goes in `crates/printdex-app/locales/en/main.ftl`, written in plain sentences in the existing voice.
- The clippy panic lints from pass 2 stay clean. New `#[expect]`s need a `reason`.
- Gate checks:
  - `cargo fmt --all --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `SQLX_OFFLINE=true cargo test --workspace`
  - After query changes: `DATABASE_URL=sqlite://$PWD/target/dev.db cargo sqlx prepare --workspace`
- Core integration tests live in the single binary `crates/printdex-core/tests/it/`. Add a file there and a `mod` line.

## Review Focus

1. A second Printdex on the same data folder must not open the database at all, and the first copy keeps running untouched. (Task 1 test `second_engine_on_same_folder_is_refused`.)
2. A full disk while writing a sidecar, a thumbnail, a photo or a copied model must leave no half-written file and must not spin retrying. (Task 5 tests.)
3. A NAS that drops mid-move must leave every model either at its old or its new place, with the journal able to undo. (Task 6 test `share_drop_mid_move_leaves_models_whole`.)
4. A clock that jumped backwards must not stop backups until the clock catches up. (Task 8 test `future_last_run_counts_as_due`.)
5. A non-UTF-8 or permission-denied entry must not hide the rest of its folder from a scan or from the watcher. (Task 3 tests.)

---

### Task 1: One running copy per data folder

**Files:**
- Modify: `crates/printdex-core/src/engine.rs` (open path, struct field), `crates/printdex-core/src/error.rs`
- Modify: `crates/printdex-app/src/app.rs` (`BootFailure`), `crates/printdex-app/src/view/mod.rs` (boot screen), `locales/en/main.ftl`
- Test: `crates/printdex-core/tests/it/open.rs`, app unit tests

**Interfaces:**
- Produces:
  - `CoreError::AlreadyRunning(PathBuf)`, holding the data folder.
  - `Engine` holds the lock `File` for its lifetime. The lock lives at `data_dir/locks/instance.lock` and is taken with std `File::try_lock` (same pattern as `scan_lock`, engine.rs:96) **before** any database connection opens.
  - `BootFailure::AlreadyRunning`: "Printdex is already open on this data folder", with a **Try again** button that re-runs boot.

- [ ] **Step 1: Write the failing tests.**
  - `second_engine_on_same_folder_is_refused`: open an engine on a temp dir, then open a second one on the same dir. Assert `Err(CoreError::AlreadyRunning(dir))`. Assert the first engine still answers a query.
  - `lock_is_released_on_close`: open, `close().await`, drop, open again. Assert Ok.
  - App: `already_running_shows_try_again`: build `view()` for `Boot::Failed{reason: AlreadyRunning}` and assert it doesn't panic. Assert `Message::RetryBoot` (or the existing retry message) re-enters booting.
- [ ] **Step 2: Run** `cargo test -p printdex-core --test it open::`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - Take the lock first in `open_with_fs`.
  - `WouldBlock` maps to `AlreadyRunning`. Any other lock error maps to the existing `Io` error.
  - `set_aside_database` and restore staging must keep working while the lock is held (they run inside the same engine or before it opens; check both).
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat(engine): one running copy per data folder`.

### Task 2: Data folder on a network share

**Files:**
- Modify: `crates/printdex-core/src/db/mod.rs` (connect options), `crates/printdex-core/src/engine.rs`, `crates/printdex-core/src/volume.rs`
- Modify: `crates/printdex-app/src/view/settings*.rs` (Storage section note), `locales/en/main.ftl`
- Test: `db/mod.rs` unit tests, `tests/it/open.rs`

**Interfaces:**
- Produces:
  - `pub fn journal_mode_for(kind: LibraryKind) -> SqliteJournalMode`. Network maps to `Delete` and everything else to `Wal`.
  - `Db::open` takes the mode, or a `DbOptions { journal: SqliteJournalMode }`.
  - `Engine::open_with_fs` detects the kind with `volume::kind_for(data_dir, &volume::mounts())`.
  - Tests use a seam to force the kind: `Engine::open_with_options(.., OpenOptions { force_data_kind: Option<LibraryKind> })`, or an equivalent the implementer picks.
  - `Engine::data_on_share() -> bool`.
- Ruling (builder's call in the spec): degrade, don't refuse. WAL needs shared memory that SMB and NFS don't provide. Rollback-journal mode works there, and Task 1's instance lock stops two machines writing at once on the same share when the share honours locks.

- [ ] **Step 1: Write the failing tests.**
  - `network_kind_uses_rollback_journal`: `journal_mode_for(LibraryKind::Network) == Delete`, and Local or Removable give `Wal`.
  - `forced_share_opens_without_wal`: open with the kind forced to Network. Assert `PRAGMA journal_mode` is `delete` and that a write followed by a read works. Assert no `-wal` file exists after close.
  - `wal_database_moved_to_share_still_opens`: create in WAL mode, close, then reopen with the kind forced to Network. Assert the rows are intact and the journal mode is now `delete`.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.**
  - The pass-2 read-only pre-check (`check_existing`) must not checkpoint or alter a WAL database before the mode switch. Order the mode switch after the pre-check, on the writer connection.
  - The app shows a quiet line in Settings › Storage when `data_on_share()`: "Your Printdex data is on a network share. It works, but it is slower and only one computer should open it at a time." No dialog.
- [ ] **Step 4: Run** `cargo test -p printdex-core --lib db` and `--test it open::`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(db): rollback journal when the data folder is on a share`.

### Task 3: Skipped files are counted, listed and still watched

**Files:**
- Modify: `crates/printdex-core/src/walk.rs`, `scan.rs`, `monitor.rs:262-275` (`relevant`)
- Create: migration `crates/printdex-core/migrations/00NN_scan_skips.sql`, table `scan_skips(library_id, path TEXT, reason TEXT)`. `path` is the lossy display form, relative to the root.
- Modify: `crates/printdex-core/src/db/` (a small module or `libraries.rs`), `engine.rs` (`pub async fn skipped_files(&self, lib: LibraryId, limit: u32) -> Result<(u64, Vec<SkippedFile>)>`)
- Modify: `crates/printdex-app/src/app.rs` (`scan_summary_text`), the library details or Settings › Libraries row, `locales/en/main.ftl`

**Interfaces:**
- Produces:
  - `pub struct SkippedFile { pub path: String, pub reason: SkipReason }` (reuse the walk's `SkipReason`, made `pub` and serializable as text).
  - A full scan replaces the library's rows. A subtree scan replaces the rows under that subtree.
  - `ScanSummary.skipped` keeps its meaning.

- [ ] **Step 1: Write the failing tests.**
  - Scan:
    - `skipped_files_are_recorded`: create a library with a non-UTF-8 file name (unix only, `#[cfg(unix)]`) and a `chmod 000` subfolder (unix only; skip the test when running as root, since root ignores permissions). Scan.
    - Assert `skipped_files` lists both with reasons `NonUtf8` and `Unreadable`.
    - Assert the sibling readable files are indexed.
  - Rescan: `skips_are_replaced_on_rescan`: fix the bad name and rescan. Assert the list is empty.
  - Monitor:
    - `non_utf8_change_triggers_parent_rescan`: `relevant` no longer returns `None` for a non-UTF-8 component. It returns the nearest UTF-8 ancestor (`a/b` for `a/b/<bad>/x.stl`), or `""` for the root.
    - Unit-test `relevant` directly with an `OsStr::from_bytes` path (`#[cfg(unix)]`).
  - App: `scan_summary_mentions_skipped`: `scan_summary_text` with `skipped: 3` contains "3 files skipped" (exact wording from the ftl). With `skipped: 0` the text is unchanged from today.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.** Write the rows in the same transaction as the scan's commit. The app shows "N files skipped" on the library row, with up to 50 paths and their reasons in a popover or expandable list, using existing widgets.
- [ ] **Step 4: Run them, then run the scan bench smoke** (`cargo run -p printdex-cli --release -- bench run` with the smoke settings CI uses). Expected: PASS, within budget.
- [ ] **Step 5: Commit** `feat(scan): show skipped files and keep watching around them`.

### Task 4: Unicode normalization where installs meet

**Files:**
- Modify: `Cargo.toml` (workspace dep `unicode-normalization`), `crates/printdex-core/Cargo.toml`
- Modify: `crates/printdex-core/src/sync/identity.rs` (`LocalIndex::new`, `match_model`). Also modify every other place where a `rel_path` from another install or from a backup snapshot is compared with a local one. Grep `sync/`, `backup/restore.rs` (relink and per-model restore) and the library linking in sync.
- Create: `crates/printdex-core/src/paths.rs` (or add to an existing util module) with `pub fn path_key(rel: &str) -> Cow<'_, str>`. It returns the NFC form, borrowed when already NFC.

**Interfaces:**
- Produces: `path_key`. Paths on disk and in the DB stay as the OS returned them. Only comparison keys are normalized.

- [ ] **Step 1: Write the failing tests.**
  - `nfd_remote_matches_nfc_local`: build a `LocalIndex` with `"Modelle/Bücher"` in NFC. Match an `Identity` whose path is the NFD form (`"Bu\u{0308}cher"`) with a shared fingerprint. Assert it matches.
  - Add the same NFD-vs-NFC test for each other comparison point found, for example `restore_relinks_nfd_snapshot_path` if restore compares paths.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement** using `unicode_normalization::is_nfc_quick` plus `.nfc()`. Run `cargo deny check` and confirm it passes.
- [ ] **Step 4: Run** `cargo test -p printdex-core sync` and `restore`. Expected: PASS.
- [ ] **Step 5: Commit** `fix(sync): compare paths NFC-normalized across installs`.

### Task 5: Full disk is reported once and leaves nothing half-written

**Files:**
- Modify: `crates/printdex-core/src/db/mod.rs` (map `SQLITE_FULL` from any query, not only open), `error.rs`
- Modify: `sidecar.rs` (writer), `thumbs.rs:743` (`store`), `photos.rs` (import), `file_ops.rs` (copy paths), `events.rs`
- Modify: `crates/printdex-app/src/app.rs` (event and error handling), `locales/en/main.ftl`

**Interfaces:**
- Produces:
  - `EngineEvent::DiskFull { path: PathBuf }`, emitted at most once per 10 minutes per volume root (the background writers emit it).
  - A foreground action (photo import, copy, DB write from a user action) returns `CoreError::DiskFull(path)`.
  - The thumbnail cache stops writing for 5 minutes after a `StorageFull`. Thumbnails still render and are delivered from memory (`ThumbnailReady` with a temp or in-memory path, whichever the existing path type allows; the implementer picks and documents it). They are not retried per file.
  - The sidecar writer keeps its queue on `StorageFull` and retries with the existing backoff. Nothing is dropped.
  - App: one persistent toast, "The disk holding {path} is full. Printdex will keep your changes and finish writing once there is space."

- [ ] **Step 1: Write the failing tests** (use `faults::arm(.., Action::Fail(ErrorKind::StorageFull))`).
  - `sidecar_disk_full_keeps_queue_and_reports_once`: arm a failure on the sidecar path, edit a model, and assert exactly one `DiskFull` event. Disarm and assert the sidecar is written with the edit and no temp files are left in the folder.
  - `thumb_cache_full_pauses_cache_not_rendering`: arm a failure on the cache dir and request 5 thumbnails. Assert 5 `ThumbnailReady` events, one `DiskFull` event, at most one write attempt (count via the fault guard), and no partial files in the cache dir.
  - `photo_import_disk_full_leaves_no_file`: assert `Err(CoreError::DiskFull(_))` and that the photos dir has no new or temp file.
  - `copy_disk_full_leaves_no_partial_target`: copy a model across libraries with the copy op armed. Assert the error is `DiskFull`, the source is intact and no target exists.
  - `db_write_full_is_disk_full`: unit-test the error classifier on an `SQLITE_FULL` database error from a query, not from open.
- [ ] **Step 2: Run them.** Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `fix: full disk is reported once and leaves nothing half-written`.

### Task 6: A share that drops mid-operation

**Files:**
- Modify: `crates/printdex-core/src/fs.rs` (`ChaosFs`) and/or `fsx/faults.rs`, so that "unmount" also fails write ops (`Op::Write`, `Op::Copy`, `Op::Rename`, `Op::Trash`) under the root with the error a real dropped share gives (`NotConnected` or `TimedOut`). Add a stall action: `Action::Stall(Duration)`.
- Modify: whatever the tests below show is broken (file_ops, thumbs, backup run, restore).
- Test: `crates/printdex-core/tests/it/chaos.rs` (extend)

- [ ] **Step 1: Write the tests**, each reproducing a drop after the N-th op.
  - `share_drop_mid_move_leaves_models_whole`: move 5 models and drop the share after the 2nd rename. Assert each model is wholly at its old or its new place, with its sidecar beside it. Assert the DB agrees after a rescan once the share returns, and that undo puts the moved ones back.
  - `share_drop_mid_thumbnail_does_not_spin`: drop while rendering. Assert the worker fails the job once, emits no flood of events, and renders after remount.
  - `share_drop_mid_backup_reports_offline`: back up a library's models and drop mid-run. Assert the run ends `Offline` or `Skipped` for that library (not `Failed` forever), the repo passes `check`, and the next run completes.
  - `share_drop_mid_restore_resumes`: per-model restore with a drop mid-copy. Assert no half-restored file is left in place and that a retry after remount completes.
  - `stall_does_not_block_ui_queries`: stall reads under a library root for 3 s. Assert `search` on the engine still answers within 500 ms.
- [ ] **Step 2: Run them.** Fix each failure at its root cause. A drop that is already handled correctly needs no code change; the test stays as the proof.
- [ ] **Step 3: Run** `cargo test -p printdex-core --features fault-injection --test it chaos`. Expected: PASS.
- [ ] **Step 4: Commit** `test(chaos): shares dropping mid-move, -thumbnail, -backup and -restore`.

### Task 7: Library environment sweep

**Files:**
- Modify: `crates/printdex-core/src/scan.rs` or `engine.rs`, adding a write probe per library on each full scan (create and remove `.printdex-probe-<pid>` with `fsx`). Store the result in `libraries.read_only` (add the column in the Task 3 migration if it lands first, or in its own migration).
- Modify: `crates/printdex-core/src/db/libraries.rs` (`Library.read_only: bool`), `file_ops.rs` (refuse with `CoreError::LibraryReadOnly(id)` before touching anything)
- Modify: `crates/printdex-app/src/` (selection actions bar and context menu: Rename, Move and Trash are disabled with the tooltip "This library is read-only"), `locales/en/main.ftl`

- [ ] **Step 1: Write the failing tests.**
  - `read_only_library_is_flagged_and_actions_refuse`: `#[cfg(unix)]`, skipped as root. `chmod 555` the library root and scan. Assert `read_only` is set, that `rename` returns `LibraryReadOnly` and that the file is untouched. Restore permissions, rescan and assert the flag clears.
  - `library_root_becomes_a_file`: replace the root folder with a file and scan. Assert the library is `Offline` (or the existing equivalent), its models are NOT marked missing, and the 30-day grace doesn't start.
  - `same_folder_twice_via_symlink_is_refused`: `#[cfg(unix)]`. Add a library, then add a symlink to it. Assert `LibraryOverlaps`.
  - `names_windows_cannot_hold_are_refused`: add cases to the `valid_name` tests for `"a."`, `"a "`, `"con.txt"`, `"LPT1"` and a name over 255 bytes. Check the existing tests first; add only what's missing.
  - `long_paths_move_on_windows`: `#[cfg(windows)]`. Move a model into a folder chain whose full path exceeds 260 characters. Assert it succeeds, or returns a named error rather than a panic or a partial move.
- [ ] **Step 2: Run them.** Expected: the new ones FAIL where behaviour is missing.
- [ ] **Step 3: Implement.** The app reads `Library.read_only` for the action bar. The probe must not run on offline libraries.
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `feat: read-only libraries and library-root edge cases`.

### Task 8: Clock, keyring and trash

**Files:**
- Modify: `crates/printdex-core/src/backup/scheduler.rs:116` (`older_than`), `sync/log.rs` (tests only unless broken), `file_ops.rs` (trash failure), `backup/secrets.rs` (tests only unless broken)
- Modify: `crates/printdex-app/src/` (trash-unavailable message), `locales/en/main.ftl`

- [ ] **Step 1: Write the failing tests.**
  - `future_last_run_counts_as_due`: `due(now, s)` with `last_data_ok = now + 3 days` (the clock jumped back) includes `Job::Data`. The same holds for a library's `last_ok` against the model period. Rule: a last run more than 1 hour in the future counts as never run.
  - `hlc_survives_clock_going_back`: `tick(now)` then `tick(now - 60_000)`. Assert the second stamp sorts after the first. Add it only if no such test exists.
  - `catalogue_numbers_ignore_the_clock`: assert in a test that numbers come from `next_number`, so a clock change can't reuse one. If that's already proven by an existing test, add a comment pointing to it and no new test.
  - `keyring_unavailable_keeps_passphrase_for_session`: with `with_secret_store` set to a store that always errors, configure an encrypted backup. Assert `backup_now` works in the same session and the backup status says the passphrase is only kept until Printdex closes. Use existing strings if present.
  - `trash_unavailable_is_named_and_leaves_files`: arm `Op::Trash` to fail as a missing trash would (`io::ErrorKind::Unsupported` or the trash crate's error, mapped). Assert `CoreError::TrashUnavailable`, all files in place and the journal clean. The app shows "This system has no trash for {library}. Nothing was deleted." There is no permanent-delete fallback (that would be a feature).
- [ ] **Step 2: Run them.** Expected: FAIL where behaviour is missing.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** the tests. Expected: PASS.
- [ ] **Step 5: Commit** `fix: clock jumps, missing keyring and missing trash`.

### Task 9: Screenshots and PR

- [ ] Run the app in the cloud (Xvfb; see memory `cloud-app-screenshots`) and capture:
  - the "already open" boot screen
  - the skipped-files list
  - the read-only library action bar
  - the disk-full toast
  - the share note in Settings › Storage

  Save them to `docs/screenshots/hardening/pass3-*.png`.
- [ ] Run the gate checks, push, open the PR into `dev` with label `ci: full`, closing #171.
