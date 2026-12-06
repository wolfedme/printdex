# Printer maintenance Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Printers as devices in Printdex, with maintenance jobs that come due by print hours, days or filament used, counted from the print log; editable maker presets; a Printers page with a sidebar badge and a toast when a job becomes due; duration prefill in Log a print.

**Architecture:** Pure module `printdex-core/src/maintenance.rs` (types, `usage_at`, `job_status`, name matching) plus `db/maintenance.rs` (SQL) behind `Engine` methods in `maintenance_api.rs`. Presets are TOML in `crates/printdex-core/presets/maintenance/`, compiled in with `include_str!` (`maintenance/presets.rs`). Printers are install-wide and synced like the filament drawer. The app adds `Screen::Printers`, `printers_ui.rs` (state, messages) and `view/printers.rs`.

**Tech Stack:** Rust, tokio, sqlx/SQLite (`.sqlx` offline data), serde/toml, iced, Fluent.

**Spec:** `docs/superpowers/specs/2026-12-05-printdex-printer-maintenance-design.md`. Layout: the option Max picks from https://claude.ai/artifact/MR8C6FxhZPkpGRer6Yge55.

## Global Constraints

- No `unsafe`. GPL-compatible deps only; no new crates expected (toml, serde already in core).
- Printdex never talks to a printer.
- Attempt ↔ printer match is by `settings.printer` text, trimmed, case-insensitive. No attempt column.
- Usage is derived, never stored: latest counter reading at or before t, plus attempt hours after it. Attempts without a duration use the printer's median duration, else 2 h, and the total is flagged estimated.
- Due when any trigger reaches 100 % since the last done record (or the job's start). Soon at ≥ 85 % or < 3 days left on a days trigger.
- Failed attempts count.
- Presets are copied into the printer; app updates never silently change user jobs.
- Log a print never requires a printer.
- No OS notifications. One toast per job per due period; `notified_for` is local, not synced.
- Every user-visible string goes through Fluent. Light and dark. Tokens only.
- Migration `0018_maintenance.sql`. When queries change: `DATABASE_URL=sqlite://$PWD/target/dev.db`, then `cargo sqlx prepare --workspace`.
- Feature PRs target `dev`.

## Review Focus

- Counter reading in the middle of the log: attempts before it must not add to the total. Test in Task 1.
- Renaming a printer with rewrite updates past attempts through the normal attempt path (sidecar pending, sync). Test in Task 3.
- Marking done then undo restores the previous due state. Test in Task 3.
- Two installs marking the same job done offline both keep their rows. Test in Task 5.

### Task 1: Types, due computation, migration

**Files:** `crates/printdex-core/src/maintenance.rs`, `migrations/0018_maintenance.sql`, `ids.rs`, `lib.rs`

- [ ] Ids: `PrinterId`, `JobId`, `DoneId`, `ReadingId` (UUID v7).
- [ ] Types: `Printer`, `Job { triggers: Triggers { hours, days, grams }, kind: Scheduled | AsNeeded, preset_key, source_url, how_to, position, archived }`, `DoneRecord`, `CounterReading`, `Usage { hours, grams, estimated: u32 }`, `JobStatus { state: Due | Soon | Ok | AsNeeded, progress, left: Left::Hours | Days | Grams }`.
- [ ] Pure `usage_between(printer, attempts, readings, from, to)` and `job_status(job, start, usage, now)`; `name_key(&str)` for matching.
- [ ] Migration: `printers`, `maintenance_jobs`, `maintenance_done`, `printer_counter_readings`, `maintenance_notified` (local), tombstone table + triggers like `drawer_tombstones`.
- [ ] Unit tests: readings before and after attempts, estimate fallback and flag, every trigger and any-of, Soon thresholds, name matching.

### Task 2: Presets

**Files:** `crates/printdex-core/presets/maintenance/*.toml`, `src/maintenance/presets.rs`

- [ ] Files: generic, prusa-mk4 (MK4/MK4S), prusa-mk3 (MK3S+/MK3.5), prusa-core-one, prusa-mini, bambu-x1, bambu-p1, bambu-a1, bambu-a1-mini, creality-ender3-v3, creality-k1, voron. Each job has a source URL from the maker's own pages; intervals the maker doesn't give are `as_needed` or marked `suggested = true`.
- [ ] `presets()`, `preset(key)`, `search(query)` over name and aliases.
- [ ] Test: every file parses; every job has a title, a trigger or `as_needed`, and a source URL.

### Task 3: Database layer and engine API

**Files:** `src/db/maintenance.rs`, `src/maintenance_api.rs`, `src/events.rs`

- [ ] `printers()` → `PrinterView { printer, usage, jobs: Vec<(Job, JobStatus, last_done)> }`, `add_printer(name, preset, last_maintained: Today | Unknown)`, `update_printer`, `rename_printer(rewrite_attempts)`, `archive_printer`, `delete_printer`.
- [ ] Jobs: `add_job`, `update_job`, `remove_job`, `move_job`, `reset_to_preset` (re-adds missing, restores intervals), `preset_changed(printer)`.
- [ ] `mark_done(job, at, note)` → `DoneId`, `undo_done`, `history(printer)`, `add_counter_reading`, `remove_counter_reading`.
- [ ] `unadded_printer_names()` with print counts; `due_summary()` for the badge; `newly_due()` returns jobs due and not yet announced, then records them.
- [ ] Every write emits `EngineEvent::PrintersChanged` and pokes sync.
- [ ] Integration tests in `tests/it/maintenance.rs`.

### Task 4: Duration prefill

**Files:** `src/maintenance_api.rs` (`duration_estimate(model, parts)`), 3MF reader, G-code header reader

- [ ] 3MF `Metadata/slice_info.config` plate `prediction` seconds, summed; `.gcode` comments (`; estimated printing time (normal mode) = 1h 2m 3s`, Cura `;TIME:`), `.bgcode` metadata block. Buffered reads, bounded header size.
- [ ] Fallback: last attempt of the model with a duration.
- [ ] Returns `(minutes, Source::Slicer | LastPrint)`.

### Task 5: Sync

**Files:** `src/sync/state.rs`, `src/sync/run.rs`, `src/sync/log.rs` keys

- [ ] Keys `Printer`, `Job`, `Done`, `Reading` with field enums, published and applied like the drawer; tombstones publish deletes. `maintenance_notified` stays local.
- [ ] e2e: done on both installs offline → two history rows, same due state.

### Task 6: Printers page

**Files:** `crates/printdex-app/src/printers_ui.rs`, `view/printers.rs`, `view/sidebar.rs`, `app.rs`, `locales/en/*.ftl`

- [ ] Sidebar entry next to Filament with the due badge; command list entry.
- [ ] The picked layout (A hour rail / B due list / C cards), unadded names banner, empty state, Add printer form with preset search and "Last maintained".
- [ ] Printer detail: jobs grouped Due / Soon / OK / When needed, how-to, source link, Done (now) with undo toast, Done earlier (date + note), edit job, history with remove + undo, Enter hour counter, rename (with rewrite), model, archive, Reset to maker's list.
- [ ] Toast when a job becomes due (after Log a print and at launch).
- [ ] Keyboard: Done on focused rows, Esc closes popovers.

### Task 7: Log a print

**Files:** `log_form.rs`, `view/prints.rs`

- [ ] Printer field suggests added printers first, then log names; free text still works.
- [ ] Duration prefilled when empty, labelled "from slicer estimate" / "from last print", editable.

### Task 8: Verify and ship

- [ ] `cargo fmt`, clippy, workspace tests, `cargo sqlx prepare --workspace --check`.
- [ ] Screenshots dark and light: page, detail, toast, Log a print prefill. PR into `dev`; close issues by hand.
