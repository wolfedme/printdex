# Print queue Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A print queue ("what's next"): queue models from cards and the model page, see them on a Print queue page In order or By material, count prints down as they succeed, plus favourites.

**Architecture:** Pure logic in `printdex-core/src/queue.rs`, SQL in `db/queue.rs`, `Engine` methods in `queue_api.rs`, one entry row per model. Successful attempts are linked to the entry (`queue_counted`) inside the attempt transactions; prints left = wanted − linked. Synced lib/model-keyed like recipes. The app adds `queue_ui.rs` (popover, page state, messages), `view/queue.rs` (page) and hover actions in `view/grid.rs`/`view/list.rs`.

**Tech Stack:** Rust, tokio, sqlx/SQLite (`.sqlx` offline data), iced, Fluent (`crates/printdex-app/locales/en/main.ftl`).

**Issues:** epic #225, tasks #226–#232 (#220 superseded).

**Spec:** `docs/superpowers/specs/2026-12-04-printdex-print-queue-design.md` (mockups: https://claude.ai/artifact/Gj3ehZAdsz7nx1tXMYS9Gm, boards 1, 2, 3A, 3B; board 3C is NOT in this build, issue #224).

## Global Constraints

- No `unsafe`. No new crates expected; GPL-compatible only.
- One entry per model. Amount ("wanted") 1–99, default 1. Parts are file names; empty = whole model.
- Only `Success` attempts count, and only when the user leaves "Takes one off the queue" on. Default on when the attempt's parts cover the entry's parts (empty on either side = whole model), off otherwise.
- Left = wanted − counted attempts. Left 0 → `done_at` set. Losing a counted attempt (delete, result changed away from Success) reopens a done entry.
- Queueing a done model reopens it: `done_at` NULL, counted links cleared, new wanted/place.
- Done entries older than 90 days are deleted at engine open.
- Positions are a global `REAL` sort key; ties by model id. Next up = lowest position.
- Queue is install-wide and not written to sidecars; `favourite` IS written to the model sidecar (`favourite = true`, omitted when false).
- Sync: `Key::Queue { lib, model, field }` with field-level LWW; `Key::QueueCount { lib, model, attempt }` value `true`/`null` (a set); `ModelField::Favourite`.
- Every string through Fluent. Tokens only (DESIGN.md); light and dark; Material Owns the Hue; One Signal (the favourite star uses `accent`).
- Keys: `Q` queue (or open the popover when queued), `Shift+Q` options popover, `F` favourite — but `F` stays "Failed" while the Log a print form is open. Queue page: `Alt+↑/↓` move, `Del` remove, `Enter` open, `L` log.
- When queries change: `DATABASE_URL=sqlite://$PWD/target/dev.db` (set it in every command), then `cargo sqlx prepare --workspace`.
- Feature work lands on branch `claude/project-thread-pdhjij` → PR into `dev`. Close issues by hand after merge.
- A separate thread works on scanner/grouping code: don't touch `scan.rs`, `walk.rs`, `grouping.rs`, `monitor.rs`.

## Review Focus

- A model in the queue is forgotten (Missing → Forget): its entry and links vanish, page and badge counts update. Test in Task 2.
- A model whose library is offline or missing stays in the queue and renders (no panic on missing thumbnail/material); Log a print/Open disabled. Test in Task 2 (engine flags) and Task 7 (view state unit test).
- Editing a counted attempt from Success to Failed, then back to Success: the link goes, and comes back only if the user turns the switch on again; never double counts. Test in Task 3.
- Two installs both print the same entry once offline (wanted 2): after sync it is done, not at 1 left. Test in Task 4.
- Dragging or Alt-moving with only one entry, or moving the first entry up / last down, is a no-op, not an error. Test in Task 2 (`queue_move` bounds) and Task 7.

---

### Task 1: Queue types, pure logic and migration (#226)

**Files:**
- Create: `crates/printdex-core/migrations/0015_queue.sql`, `crates/printdex-core/src/queue.rs`
- Modify: `crates/printdex-core/src/lib.rs`

**Interfaces:**
- Produces: `QueueEntry { model: ModelId, wanted: u32, position: f64, parts: Vec<String>, note: String, added_at: i64, done_at: Option<i64>, updated_at: i64 }`; `Place { Next, End, After(ModelId) }`; `QueueOptions { wanted: u32, place: Place, parts: Vec<String>, note: String }` with `Default` = 1, `End`, empty, empty; `fn position_for(place: &Place, order: &[(ModelId, f64)]) -> f64` (order sorted ascending; Next = first − 1.0 or 0.0, End = last + 1.0 or 0.0, After(m) = midpoint to the next, or last + 1.0; After an unknown model = End); `fn covers(entry_parts: &[String], attempt_parts: &[String]) -> bool`; `fn left(wanted: u32, counted: u32) -> u32` (saturating); `pub const DONE_KEEP_MS: i64 = 90 * 24 * 60 * 60 * 1000`.
- Migration: `queue_entries(model_id BLOB PRIMARY KEY REFERENCES models(id) ON DELETE CASCADE, wanted INTEGER NOT NULL, position REAL NOT NULL, parts TEXT NOT NULL DEFAULT '[]', note TEXT NOT NULL DEFAULT '', added_at INTEGER NOT NULL, done_at INTEGER, updated_at INTEGER NOT NULL)`, index on `(done_at, position)`; `queue_counted(model_id BLOB NOT NULL REFERENCES queue_entries(model_id) ON DELETE CASCADE, attempt_id BLOB NOT NULL REFERENCES attempts(id) ON DELETE CASCADE, PRIMARY KEY (model_id, attempt_id))`; `ALTER TABLE models ADD COLUMN favourite INTEGER NOT NULL DEFAULT 0`.

- [ ] Step 1: tests in `queue.rs`: `next_goes_before_first`, `end_goes_after_last`, `empty_queue_is_zero`, `after_is_midpoint`, `after_last_is_end`, `after_unknown_is_end`, `covers_empty_entry_is_whole_model`, `covers_empty_attempt_prints_all`, `covers_subset_false`, `left_saturates`.
- [ ] Step 2: `cargo test -p printdex-core queue::` → fails to compile.
- [ ] Step 3: implement types, the three functions and the migration.
- [ ] Step 4: tests pass; `cargo build -p printdex-core` applies the migration on a fresh DB.
- [ ] Step 5: commit `feat(core): print queue types and migration`.

### Task 2: Queue and favourites engine API (#227)

**Files:**
- Create: `crates/printdex-core/src/db/queue.rs`, `crates/printdex-core/src/queue_api.rs`, `crates/printdex-core/tests/it/queue.rs`
- Modify: `db/mod.rs`, `db/search.rs` (`Smart::Favourites`, `ModelHit.favourite: bool`, `ModelHit.queue_place: Option<u32>` = 1-based place among active entries), `events.rs` (`EngineEvent::QueueChanged`), `engine.rs` (purge old done at open), `tests/it/main.rs`, `crates/printdex-cli/src/main.rs`, `.sqlx/`

**Interfaces:**
- Consumes: Task 1.
- Produces on `Engine`: `queue_add(model, &QueueOptions) -> Result<()>` (merge: an active entry gets the new wanted/parts/note and moves to the place; a done entry reopens with links cleared); `queue_update(model, &QueueOptions)`; `queue_move(model, Place)` (no-op when already there or alone); `queue_skip(model)` (= `After(second)`); `queue_remove(model)`; `queue_mark_done(model)`; `queue_add_many(&[ModelId]) -> Result<u32>` (adds one each at the end, returns how many were added; queued ones untouched); `queue() -> Result<Vec<QueueItem>>` (active, by position); `queue_done(limit: u32) -> Result<Vec<QueueItem>>` (newest done first); `queue_stock() -> Result<Vec<MaterialStock>>`; `set_favourite(model, bool)`; `set_favourites(&[ModelId], bool)`.
- `QueueItem { entry: QueueEntry, place: u32, left: u32, counted: u32, hit: ModelHit, offline: bool, minutes_per_print: Option<u32>, grams_per_print: Option<u32> }`. Minutes: latest Success attempt's `duration_min`, else latest attempt with one. Grams: sum of `usage_prefill(model, &entry.parts)` grams when > 0, else `None` (call it lazily only for the page; never in the grid).
- `MaterialStock { material: Material, total_g: u32, spools: u32 }` from the drawer, non-used-up spools.
- Every write emits `QueueChanged` (favourites also `ModelDataChanged(id)` and queue the sidecar via the existing `changed()`).
- CLI: `printdex queue list` (`1  Dishwasher wheel  2 of 2 left`), `printdex queue add <model-id> [--amount N] [--next]`.

- [ ] Step 1: integration tests: `add_appends_at_end`, `add_next_goes_first`, `add_again_updates_not_duplicates`, `requeue_done_clears_counts`, `move_after_and_bounds_noop`, `skip_moves_to_second`, `remove_and_mark_done`, `add_many_skips_queued`, `forget_model_drops_entry`, `missing_model_stays_queued`, `offline_library_flagged`, `done_older_than_90_days_purged_on_open`, `favourite_smart_filter_and_hit_flag`, `hit_queue_place_matches_order`, `stock_sums_open_spools_by_material`.
- [ ] Step 2: `DATABASE_URL=… cargo test -p printdex-core --test it queue` → fail.
- [ ] Step 3: implement SQL, Engine methods, CLI.
- [ ] Step 4: pass; `cargo sqlx prepare --workspace`.
- [ ] Step 5: commit `feat(core): print queue and favourites API`.

### Task 3: Counting prints down (#228)

**Files:**
- Modify: `model_data.rs` (`NewAttempt.queue_count: bool`, default false), `db/prints.rs` (`log_attempt`, `update_attempt`, `delete_attempt` keep links in the same transaction), `queue_api.rs` (`queue_line`), `tests/it/queue.rs`

**Interfaces:**
- Consumes: Task 2.
- Produces: `Engine::queue_line(model, attempt_parts: &[String]) -> Result<Option<QueueLine>>`, `QueueLine { left: u32, wanted: u32, default_on: bool }` (None when not actively queued); `default_on = covers(entry.parts, attempt_parts)` — the app turns it off for non-Success outcomes. `Engine::attempt_counted(AttemptId) -> Result<bool>` for the edit form. `update_attempt` accepts the same switch via `Attempt.queue_count: bool` (loaded from the link).
- Rules: link only when result is Success, `queue_count` is true and the entry is active; left reaching 0 sets `done_at = now`; removing a link from a done entry with left > 0 clears `done_at`. Imported/synced attempts never create links themselves.

- [ ] Step 1: tests `success_counts_down`, `partial_and_failed_do_not_count`, `switch_off_does_not_count`, `last_print_marks_done`, `delete_counted_attempt_reopens`, `edit_success_to_failed_unlinks_and_back_needs_switch`, `no_double_count_on_edit`, `queue_line_default_follows_parts`, `import_attempt_never_counts`.
- [ ] Step 2: fail. Step 3: implement. Step 4: pass; sqlx prepare.
- [ ] Step 5: commit `feat(core): successful prints count the queue down`.

### Task 4: Sidecar favourite and sync (#229)

**Files:**
- Modify: `sidecar.rs` (`favourite: bool`, skip when false; import sets it), `sync/log.rs` (`Key::Queue`, `QueueField { Wanted, Position, Parts, Note, AddedAt, DoneAt, Deleted }`, `Key::QueueCount`, `ModelField::Favourite`), `sync/state.rs`, `sync/run.rs`, `db/sync.rs`, `tests/it/sync.rs`, `tests/it/sidecars.rs`

**Interfaces:**
- Consumes: Tasks 2–3. Follow how `Recipe`/`Member` keys are built, diffed and applied; queue keys live in every space that holds the model's library (lib-keyed, so this falls out of the existing per-space model set). `DoneAt` null = active. `Deleted` true removes the entry.
- Apply order: entries before counts; a `QueueCount` for an attempt not yet present waits like other attempt-dependent keys do.

- [ ] Step 1: tests `favourite_round_trips_through_sidecar`, `false_favourite_not_written`, `queue_syncs_between_installs`, `reorder_on_both_converges`, `offline_prints_on_two_installs_both_count` (wanted 2 → done), `same_model_queued_on_both_merges`, `remove_syncs`, `favourite_syncs`.
- [ ] Step 2: fail. Step 3: implement. Step 4: pass.
- [ ] Step 5: commit `feat(sync): sync the print queue and favourites`.

### Task 5: Card actions, keys and bulk (#230)

**Files:**
- Create: `crates/printdex-app/src/queue_ui.rs` (state + `Qu` message enum, popover state shared with Tasks 6–7)
- Modify: `app.rs` (`Message::Queue(Qu)`, key routing, `QueueChanged` subscription, toast with Undo), `view/grid.rs` (corner buttons, badge, star), `view/list.rs` (same actions in the hovered/cursor row; badge as an icon + mono place before the name), bulk bar in `view/organize.rs` or wherever the selection bar lives (`Add N to queue`, `Favourite`), `view/statusbar.rs` hints, `icons.rs` (`list-plus`, `list`, `star`), `locales/en/main.ftl`

**Interfaces:**
- Consumes: Task 2 API, `ModelHit.favourite`, `ModelHit.queue_place`.
- Produces: `Qu::Quick(ModelId)` (add one at end, or open popover when queued), `Qu::Options(ModelId)`, `Qu::ToggleFavourite(ModelId)`, `Qu::AddPicked`, `Qu::FavouritePicked`, `Qu::Undo`, popover messages `Qu::Pop(PopMsg)` with `PopMsg { Amount(u32), Place(Place), Part(String, bool), Note(String), Save, Remove, Close }`; `QueuePopover { model, opts: QueueOptions, existing: bool, anchor: Anchor }`.
- Look (board 1, variant A): buttons over the preview top right only while hovered or under the keyboard cursor, 160 ms fade, card size unchanged; star (secondary, filled `accent` when on) then "Queue" (primary fill, list-plus) / "In queue" (pressed style) when queued. At rest: pill "In queue · #2" bottom left of the well (list icon, mono place), filled star top right when favourite. Toasts: "Added to queue · #6" with Undo; bulk: "Added 3 to queue" / "2 were already queued".

- [ ] Step 1: unit tests in `queue_ui.rs`: `quick_on_queued_opens_popover`, `f_key_is_failed_when_log_form_open`, `f_key_favourites_otherwise`, `amount_clamps_1_to_99`, `undo_restores_previous_state` (removes a fresh add; restores previous options of an edit).
- [ ] Step 2: fail. Step 3: implement. Step 4: pass; `cargo clippy -p printdex-app`.
- [ ] Step 5: commit `feat(app): queue and favourite from cards`.

### Task 6: Model page and Log a print (#231)

**Files:**
- Modify: `view/model.rs` (header star after №; split button "Add to queue | ▾" between Open and Log a print, secondary style; "In queue · #2" pressed when queued; side-column "In the queue" pane), `queue_ui.rs` (popover view: How many stepper, Place segmented Next up / At the end / After… with a dropdown of queued models via `view/dropdown.rs`, Parts checkboxes when > 1 part, Note one line, Cancel, "Add N to queue"/"Save", Remove when existing), `log_form.rs` + `view/prints.rs` (line "Takes one off the queue (2 of 4 left)" with a switch; on for Success when `default_on`, off for other outcomes; sends `NewAttempt.queue_count`), `prints.rs` (after Save from the queue page, return to it), locales

**Interfaces:**
- Consumes: Tasks 2, 3, 5.
- Produces: `LogForm.queue: Option<QueueLine>` and `LogForm.queue_on: bool`.

- [ ] Step 1: tests: `log_form_queue_switch_defaults` (Success+covering → on; Partial → off; parts subset → off), `switch_survives_outcome_toggle_back_to_success_only_if_user_set`, `popover_after_lists_other_entries_only`, `popover_hides_parts_for_single_part`.
- [ ] Step 2: fail. Step 3: implement. Step 4: pass.
- [ ] Step 5: commit `feat(app): queue options on the model page and in Log a print`.

### Task 7: Print queue page (#232)

**Files:**
- Create: `crates/printdex-app/src/view/queue.rs`
- Modify: `app.rs` (`Screen::Queue`, load on show and on `QueueChanged`), `queue_ui.rs` (page state: items, done list, `sort: QueueSort { InOrder, ByMaterial }`, `time: Option<u32>` minutes cap, drag state, cursor), `settings.rs` (`queue_sort: QueueSort`, default `InOrder`), `view/sidebar.rs` ("Print queue" row above Filament with active count; "Favourites" smart filter row with count), `view/mod.rs`, `motion.rs` if a moment needs cueing, locales

**Interfaces:**
- Consumes: Tasks 2–6.
- In order (board 3A): header title + "5 models · 9 prints · about 11 h" + sort segmented; Up next pane (first item: big preview, name, №, recipe chips, "2 of 2 left · 15 m each · note", Open in slicer = existing Open/Open with, Log a print primary → opens model with log form, Skip for now); table rows (drag handle, place, thumb, name + № + folder/parts/note line, material swatch + word, "2 of 4", time, ↑ ↓ ×); drag to reorder (press on the handle, drop between rows → `queue_move(After(prev))` or `Next`); "N printed from the queue this week · Show done" (done list with Queue again).
- By material (board 3B): groups by `hit.material` else inferred `preview_material` word else "No material set"; two columns; group header swatch + word + "2 models · 5 prints · 8 h 50 m"; stock line from `queue_stock()`: "2 spools in the drawer · 1.4 kg", or "Low: 180 g in the drawer, about 420 g needed" (partial colour + icon) when known grams × left exceed it; panes with "#n" pill; "Time I have" menu Any / Under 1 h / 2 h / 4 h / 8 h dims (opacity) items with known longer time.
- Empty state: copy pointing at Q and the card button, Fluent key `queue-empty-*`.

- [ ] Step 1: unit tests in `queue_ui.rs`: `summary_counts_prints_and_time` (unknown times excluded, "about"), `group_by_material_keeps_place_order`, `low_stock_only_when_grams_known`, `time_filter_dims_known_longer_only`, `drop_index_to_place` (top → Next, between → After(prev), same spot → no-op), `alt_move_bounds_noop`, `offline_item_disables_log_and_open`.
- [ ] Step 2: fail. Step 3: implement. Step 4: pass; clippy.
- [ ] Step 5: commit `feat(app): Print queue page`.

### Task 8: Verify and ship

- [ ] `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- [ ] Screenshots under Xvfb (see project memory cloud-app-screenshots): card hover + queued badge (dark, light), model page popover, Log a print with the queue line, queue page In order and By material (dark, light), empty state, Favourites filter → `docs/screenshots/queue/` and `/mnt/project-files/printdex/screenshots/queue/`.
- [ ] `/impeccable` finish review of the screenshots against DESIGN.md and boards 1–3B; fix one batch.
- [ ] Update PR #223 (title "Print queue", body with screenshots, closes the task issues); close issues by hand after merge.
