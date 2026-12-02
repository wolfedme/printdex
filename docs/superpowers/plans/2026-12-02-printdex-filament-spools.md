# Filament spools Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A filament drawer inside Printdex: filaments and spools, grams left from weigh-ins and logged prints, last dried, opt-in stock rules, a Filament page and spool rows in Log a print.

**Architecture:** New engine module `printdex-core/src/filament.rs` (types, pure `remaining`/`low` logic) plus `db/filament.rs` (SQL) behind `Engine` methods in a new `filament_api.rs`. Attempts gain spool usage rows stored as `used` spool events keyed by (attempt, spool). The drawer is install-wide, synced as space-wide entities like collections. The app adds `Screen::Filament`, `filament_ui.rs` (state/messages) and `view/filament.rs`.

**Tech Stack:** Rust, tokio, sqlx/SQLite (`.sqlx` offline data), iced, Fluent (`crates/printdex-app/locales`).

**Spec:** `docs/superpowers/specs/2026-11-29-printdex-filament-spools-design.md`

## Global Constraints

- No `unsafe`. GPL-compatible deps only; no new crates expected.
- Grams are whole numbers (`u32`), never metres. Diameter default 1.75 mm; net grams default 1000.
- Remaining = latest `weigh_in` by `at` (else spool net grams) minus `used`/`adjust` with later `at`, floored at 0. Ties: weigh-in counts as after a use at the same `at`.
- `used.at` = attempt `printed_at`; `used` id derived from (attempt, spool).
- Stock rules off by default; kinds `Grams(n)` (total remaining < n) and `Spares(n)` (unopened spools < n). No OS notifications, no startup toasts.
- Spool numbers per install, never reused, shown as `#12`.
- Log a print never requires a spool; zero rows is today's behaviour.
- Every user-visible string goes through Fluent. Light and dark. Tokens only, no raw colours except the filament's own colour hex.
- When queries change: `DATABASE_URL=sqlite://$PWD/target/dev.db`, then `cargo sqlx prepare --workspace`.
- Feature PRs target `dev`.

## Review Focus

- A print logged late (printed before the last weigh-in) must not change remaining. Test in Task 3.
- Editing an attempt's `printed_at` across a weigh-in moves its usage across it. Test in Task 3.
- Deleting a spool that prints reference is refused; Mark used up works. Test in Task 2.
- A 3MF with several plates or filaments, or no slice info, gives sensible prefill or none (never an error dialog). Test in Task 4.
- Two installs weigh the same spool offline; both converge on the later weigh-in. Test in Task 5.

---

### Task 1: Types and migration

**Files:**
- Create: `crates/printdex-core/migrations/0010_filament.sql`, `crates/printdex-core/src/filament.rs`
- Modify: `crates/printdex-core/src/lib.rs`, `crates/printdex-core/src/ids.rs`

**Interfaces:**
- Produces: `FilamentId`, `SpoolId`, `SpoolEventId` (UUID v7 newtypes like `CollectionId`); `Filament { id, brand, name, material: Material, color: Option<[u8;3]>, diameter_mm: f32, net_g: u32, tare_g: Option<u32>, notes, rule: Option<StockRule>, archived: bool, updated_at }`; `StockRule { Grams(u32), Spares(u32) }`; `Spool { id, filament, number: u32, net_g, tare_g: Option<u32>, location: String, added_at, opened: bool, last_dried: Option<i64>, used_up_at: Option<i64>, updated_at }`; `SpoolEvent { id, spool, at: i64, kind: EventKind, note: String }`; `EventKind { WeighIn{remaining_g}, Used{grams, attempt: AttemptId}, Adjust{grams}, Dried }`; `fn remaining(net_g: u32, events: &[SpoolEvent]) -> u32`; `fn is_low(rule: &StockRule, spools: &[(Spool, u32)]) -> bool`.

- [ ] Step 1: tests in `filament.rs`: `remaining_new_spool_is_net`, `remaining_subtracts_uses`, `weigh_in_resets`, `use_before_weigh_in_ignored`, `tie_weigh_in_wins`, `floors_at_zero`, `grams_rule_low_under_threshold`, `spares_rule_counts_unopened_only`, `used_up_spools_ignored`.
- [ ] Step 2: run `cargo test -p printdex-core filament::` → fail.
- [ ] Step 3: implement types and the two pure functions; migration with `filaments`, `spools` (`number` unique), `spool_events` (`attempt_id` nullable, unique `(attempt_id, spool_id)`), `recipes.filament_id` column, counter row in an existing meta table or `filament_meta(next_number)`.
- [ ] Step 4: tests pass; `cargo build` with migration applied.
- [ ] Step 5: commit `feat(core): filament types and migration`.

### Task 2: Database layer and engine API

**Files:**
- Create: `crates/printdex-core/src/db/filament.rs`, `crates/printdex-core/src/filament_api.rs`, `crates/printdex-core/tests/it/filament.rs`
- Modify: `db/mod.rs`, `events.rs` (`EngineEvent::FilamentChanged`), `tests/it/main.rs`, `.sqlx/`

**Interfaces:**
- Produces on `Engine`: `filaments() -> Vec<FilamentView>` where `FilamentView { filament, spools: Vec<SpoolView>, total_g, low: bool }`, `SpoolView { spool, remaining_g }`; `save_filament(&Filament) -> FilamentId`; `add_spools(FilamentId, count: u32) -> Vec<SpoolId>`; `save_spool(&Spool)`; `weigh_in(SpoolId, remaining_g, at)`; `adjust(SpoolId, grams, note, at)`; `mark_dried(SpoolId, at)`; `set_used_up(SpoolId, bool)`; `delete_spool(SpoolId)` (errors `CoreError::SpoolInUse` if a `used` event exists); `delete_filament(FilamentId)` (same rule over its spools); `spool_history(SpoolId) -> Vec<SpoolEvent>`; `low_stock_count() -> usize`. Every write emits `FilamentChanged`.

- [ ] Step 1: integration tests: `add_filament_and_spools_numbers_increase`, `weigh_in_then_history`, `delete_spool_with_usage_refused`, `used_up_hidden_from_total`, `low_stock_count_respects_opt_in`, `numbers_never_reused_after_delete`.
- [ ] Step 2: run `cargo test -p printdex-core --test it filament` → fail.
- [ ] Step 3: implement SQL and Engine methods.
- [ ] Step 4: pass; `cargo sqlx prepare --workspace`.
- [ ] Step 5: CLI `printdex filament list [--low]` printing `#12  PETG  Prusament Galaxy Black  640 g`; commit `feat(core): filament drawer engine API`.

### Task 3: Print usage on attempts and recipe filament

**Files:**
- Modify: `model_data.rs` (`NewAttempt.spools`, `Attempt.spools: Vec<SpoolUse>`, `SpoolUse { spool: SpoolId, grams: u32 }`, `Recipe.filament: Option<FilamentId>`), `db/prints.rs`, `sidecar.rs` (ignore new fields), `tests/it/prints.rs`

**Interfaces:**
- Consumes: Task 2 tables.
- Produces: attempt create/update/delete keep `used` events in the same transaction; `settings.filament` text filled from the filament display name when empty.

- [ ] Step 1: tests `log_attempt_with_spool_reduces_remaining`, `late_logged_print_before_weigh_in_no_change`, `edit_printed_at_across_weigh_in_moves_usage`, `edit_grams_updates_event`, `delete_attempt_restores_grams`, `recipe_filament_roundtrip`.
- [ ] Step 2: fail. Step 3: implement. Step 4: pass, sqlx prepare. Step 5: commit `feat(core): spool usage on print attempts`.

### Task 4: 3MF filament usage

**Files:**
- Modify: `crates/printdex-mesh/src/threemf.rs`, `crates/printdex-core/src/filament_api.rs`

**Interfaces:**
- Produces: `printdex_mesh::threemf::filament_usage(reader, limits) -> Result<Vec<FilamentUse>>`, `FilamentUse { material: String, color: Option<[u8;3]>, grams: f32 }` summed per filament id over all plates in `Metadata/slice_info.config`; `Engine::usage_prefill(model: ModelId, parts: &[String]) -> Vec<PrefillRow>` with `PrefillRow { material, color, grams: u32, spool: Option<SpoolId> }` (spool match: same material and colour within ΔE-ish RGB distance 40, else the most recently used open spool of that material, else recipe filament's newest open spool, else none).
- [ ] Steps: tests `usage_single_plate`, `usage_multi_plate_sums`, `usage_multi_filament`, `no_slice_info_empty`, `prefill_matches_colour`; implement; commit `feat: read filament grams from sliced 3MF`.

### Task 5: Sync

**Files:**
- Modify: `sync/log.rs` (`Key::Filament{id, field}`, `Key::Spool{id, field}`, `Key::SpoolEvent{id, field}`, `RecipeField::Filament`), `sync/state.rs` (`drawer_state`), `sync/run.rs` (publish drawer to every space; apply), `db/sync.rs`, `tests/it/sync.rs`
- [ ] Tests `drawer_syncs_between_installs`, `offline_weigh_ins_converge`, `usage_from_other_install_applies`, `spool_number_clash_renumbers_later`. Implement; commit `feat(sync): sync the filament drawer`.

### Task 6: Filament page

**Files:**
- Create: `crates/printdex-app/src/filament_ui.rs`, `crates/printdex-app/src/view/filament.rs`
- Modify: `app.rs` (`Screen::Filament`, messages, subscription to `FilamentChanged`), `view/sidebar.rs` (Workshop group, "Filament" with low count), `view/mod.rs`, `icons.rs` (spool icon), `locales/en/*.ftl`
- Layout: the option Max picks on the layout card (sketches at https://claude.ai/artifact/LJ8goJAHQFAHhk7wPsBK8Z).
- [ ] Unit tests in `filament_ui.rs`: `weigh_parse_scale_minus_tare`, `weigh_parse_remaining`, `filter_by_material`, `search_matches_number_brand_name`. Implement page, low-stock band, Weigh popover, Dried, ⋯ menu (Edit, Adjust, History, Used up/Restore, Delete), add/edit filament and spool forms (inline panel, not modal), empty state. Commit `feat(app): Filament page`.

### Task 7: Spools in Log a print and print log

**Files:**
- Modify: `log_form.rs`, `view/prints.rs`, `prints.rs`, `view/model.rs` (recipe filament picker), locales
- [ ] Tests in `log_form.rs`: `prefill_rows_from_usage`, `not_enough_left_flag`, `no_rows_is_valid`, `rows_saved_on_attempt`. Implement rows with spool dropdown (`view/dropdown.rs`), grams input, add/remove row, warning text "Needs 180 g, about 120 g left". Print log rows show `#12 Galaxy Black · 84 g`. Commit `feat(app): spools in Log a print`.

### Task 8: Verify and ship

- [ ] `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- [ ] Screenshots (Xvfb, see cloud-app-screenshots memory): Filament page dark/light/narrow, Weigh popover, Log a print with prefill + warning, empty state → `docs/screenshots/filament/` and `/mnt/project-files/printdex/screenshots/filament/`.
- [ ] Impeccable finish review on the screenshots; fix batch.
- [ ] PR(s) into `dev`: part A engine (#173–#175), part B app (#176–#177), screenshots attached.
