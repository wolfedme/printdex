# Recipe autofill Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Recipes fill themselves from a model's sliced file (one click) and from its first successful print (a tick in Log a print), and the recipe editor can fill empty fields from a sliced file.

**Architecture:** Reuse the slicer prefill machinery: `Engine::sliced_sources` / `read_sliced` / `slicer_printer`, and the app's `LogForm` sliced pick. One new engine call for the first-success rule; no migration.

**Tech Stack:** Rust, iced 0.14, tokio, sqlx (no query changes).

**Spec:** `docs/superpowers/specs/2026-12-19-printdex-recipe-autofill-design.md`

## Global Constraints

- No `unsafe` (workspace forbids it).
- An existing recipe's settings are never replaced without a press; typed fields are never overwritten.
- No extra file reads at scan time or in the grid; the sliced file is read only when a model page with no recipe settings opens.
- Strings in `crates/printdex-app/locales/en/main.ftl`.

## Review Focus

- Model has a recipe with only notes (from "Add as note"): counts as "no recipe yet"; notes survive Use as recipe and the tick. Tests in Task 1 and Task 2.
- Sliced file unreadable or empty: the card shows today's empty state, no button. Test in Task 2.
- Outcome switched Success → Failed after the tick: no recipe saved. Test in Task 3.
- Recipe editor showing a part: the sliced pick is hidden and nothing fills part settings. Test in Task 4.
- Model switched while the suggestion read is in flight: a late read for another model is dropped. Test in Task 2.

---

### Task 1: Engine `recipe_from_first_success`

**Files:** Modify `crates/printdex-core/src/user_data.rs`; Test `crates/printdex-core/tests/it/prints.rs`.

**Produces:** `Engine::recipe_from_first_success(&self, id: AttemptId) -> Result<bool>`: when the attempt is a Success and the model's recipe has empty `settings`, copies the attempt's settings (keeps notes, required, parts), sets `from_attempt`, sets `filament` from the attempt's spool when the recipe has none and the attempt used exactly one spool; returns whether it saved.

- [ ] Tests: `first_success_fills_empty_recipe_keeps_notes`, `first_success_leaves_existing_recipe`, `first_success_ignores_failed`, `first_success_takes_single_spool_filament` (in filament.rs).
- [ ] Implement, run `cargo test -p printdex-core --test it prints`, commit.

### Task 2: Recipe card suggestion

**Files:** Modify `crates/printdex-app/src/prints.rs` (state + messages), `crates/printdex-app/src/log_form.rs` (pure `suggested_recipe`), `crates/printdex-app/src/view/prints.rs` (card), `main.ftl`.

**Produces:**
- `pub fn suggested_recipe(existing: Option<&Recipe>, read: &SlicedSettings, printer: Option<String>) -> Option<Recipe>` in log_form.rs: `None` when the existing recipe has settings or the read gives no settings; else existing recipe (or default) with `settings` from `sliced_print_settings(read)` plus printer.
- `PrintsState.suggestion: Option<(ModelId, String /*file name*/, Recipe)>`; messages `Pr::Suggest(ModelId, Option<(String, Recipe)>)`, `Pr::UseSuggestion`.
- Load when model data arrives with no recipe settings: newest of `sliced_sources` (via `preselect(list, None)`), `read_sliced`, `slicer_printer`. Drop a result whose model isn't the open one.
- Card: empty state gets the settings rows (same `recipe_rows`), caption "From { $file }", buttons **Use as recipe** (primary) and **Write recipe**.

- [ ] Unit tests on `suggested_recipe`: empty read → None; recipe with settings → None; notes-only recipe keeps notes.
- [ ] Implement, `cargo test -p printdex-app`, commit.

### Task 3: Log a print "Save as recipe" tick

**Files:** `log_form.rs`, `prints.rs` (save), `view/prints.rs` (form foot), `main.ftl`.

**Produces:** `LogForm.offer_recipe: bool` (set in `LogForm::log` when recipe settings are empty), `LogForm.save_recipe: bool` (default true), `fn recipe_tick_shown(&self) -> bool` (Log mode, offer_recipe, outcome Success), `Pr::SaveRecipeTick(bool)`. On save: after `log_attempt`, call `recipe_from_first_success(a)` when `recipe_tick_shown() && save_recipe`.

- [ ] Unit tests: tick shown only for Success with no recipe settings; hidden with a recipe.
- [ ] Implement, test, commit.

### Task 4: Recipe editor "Fill from sliced file"

**Files:** `log_form.rs` (`apply_sliced` Recipe branch), `prints.rs` (open recipe lists sliced files; `log_form_of` accepts Recipe for sliced messages), `view/prints.rs` (sliced row in recipe mode, label "Fill from sliced file", starts at None, hidden while a part is shown).

**Produces:** In Recipe mode `apply_sliced` fills a field only when untouched and (empty or from_slicer); never parts; clearing the pick empties only slicer-filled fields. Time/spool prefill skipped in Recipe mode.

- [ ] Unit tests: `recipe_fill_only_empty_fields`, `recipe_fill_none_restores_empty`, `recipe_fill_ignored_while_part_shown`.
- [ ] Implement, test, commit.

### Task 5: Verify and screenshots

- [ ] `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
- [ ] Screenshots (card suggestion, tick, editor fill) into `docs/screenshots/recipe-autofill/`; push; update PR #296 body.
