# AI Print Advice Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Printdex measures a model locally and, with a user-chosen AI (local Ollama or Claude), suggests starting settings, fixes after a failed print, and orientation/scale/split advice, without ever changing model files.

**Architecture:** New engine module `printdex-core/src/advice/` holds pure geometry facts, rule-based findings, the request context, the answer schema/validation and two providers behind one trait. `Engine` gets `advice_api.rs` commands. The app gets Settings › AI, a "Suggest settings" state on the recipe card, a "What should I change?" panel on failed attempts and a Model check panel.

**Tech Stack:** Rust 2024, tokio, sqlx/SQLite, iced 0.14, `printdex-mesh`, `printdex-render` (CPU rasterizer), `image` (PNG), `reqwest` 0.13 (Ollama), official `anthropic` crate 0.3 (Claude), fluent strings.

**Spec:** `docs/superpowers/specs/2026-12-20-printdex-ai-print-advice-design.md` (issue #309)

## Global Constraints

- No `unsafe` anywhere (`unsafe_code = "forbid"` stays).
- Model files are never modified or written; no mesh export.
- Every AI call starts from a click; none during scans or idle work.
- Never sent: file paths, folder names, library names or paths. Sent: model display name, part file names (last path component only), measurements, settings, notes, optional PNG renders/photos.
- Provider default **Off**. Local: URL default `http://localhost:11434`. Claude: model default `claude-opus-5-5`, effort `low`, adaptive thinking, `max_tokens` 16000, server-side fallback `fallbacks: "default"` (beta `server-side-fallback-2026-07-01`).
- Timeouts: local 120 s, cloud 60 s. Calls cancellable.
- Suggestions pass `PrintSettings::validate`; invalid or unknown fields are dropped silently.
- Whole-model settings only (no `PartOverride` writes).
- AI settings device-local: `settings.toml` + OS keychain via the engine's secrets `Store` (key `ai-claude-key`). Nothing synced; answers and the last request kept in memory only.
- Workspace `rust-version` becomes `1.94.1` (the `anthropic` crate needs it). If the crate fails `cargo deny check`, replace Task 5's Claude half with a small `reqwest` client on `POST https://api.anthropic.com/v1/messages` and note it in the PR.
- Copy: no "magic" wording; every answer shows "Suggested by { $model }".
- Three PRs into `dev`: PR 1 = Tasks 1–9, PR 2 = Task 10, PR 3 = Task 11. Close issues by hand (dev merges don't fire `Closes`). Screenshots on each PR.

## Review Focus

1. **A model whose parts can't be loaded (missing, too large, malformed):** facts for that part are `None`; advice still runs on the rest and says which parts weren't measured. Test in Task 2.
2. **AI returns junk:** non-JSON, wrong field names, `"layer_mm": "abc"`, values out of range, extra keys. Parse drops bad fields, retries once on non-JSON, then a plain error. Test in Task 4.
3. **Server not running / wrong key / unknown model / rate limit / refusal:** each maps to its own `AdviceError` variant and string, never a panic or a hang. Test in Task 5.
4. **User edits the recipe while a suggestion is in flight:** "Use suggestions" re-reads the current recipe and fills only fields still empty. Test in Task 8.
5. **A path sneaking into the request** via a display name that is a folder path or a part `rel_path` with `/`: context builder strips to the last component. Test in Task 4.

---

## File Structure

Core (`crates/printdex-core/src/`):
- `advice/mod.rs` – module root, re-exports.
- `advice/facts.rs` – `PartFacts`, `facts_of(&Mesh) -> Option<PartFacts>` (pure).
- `advice/findings.rs` – `Finding`, `findings(...)`, `scale_to_fit(...)` (pure).
- `advice/context.rs` – `Moment`, `AdviceContext` (serde), builder from DB data.
- `advice/answer.rs` – `Answer`, JSON schema, `parse_answer`.
- `advice/provider.rs` – `AiConfig`, `AdviceProvider` trait, `AdviceError`.
- `advice/ollama.rs`, `advice/claude.rs` – providers.
- `advice/views.rs` – PNG renders.
- `advice_api.rs` – `Engine` commands.
- `db/advice.rs` + `migrations/0026_advice_facts.sql` – facts cache.

App (`crates/printdex-app/src/`):
- `ai_ui.rs` – `Ai` messages/state (settings + in-flight calls + cached answers).
- `view/ai.rs` – Settings › AI page, advice panels.
- Modify `settings.rs` (fields), `view/settings.rs` (section), `view/prints.rs` (recipe card, attempt rows), `view/model.rs` (Model check panel), `app.rs` (wiring), `locales/en/main.ftl`.

---

## PR 1

### Task 1: Part facts (pure geometry)

**Files:** Create `crates/printdex-core/src/advice/{mod.rs,facts.rs}`; modify `lib.rs` (`pub mod advice;`).

**Interfaces – Produces:**
```rust
pub enum Axis { X, Y, Z }
/// A rotation from the file's own orientation: 0, 90, 180 or 270 degrees about one axis.
pub struct Turn { pub axis: Axis, pub degrees: u16 }
pub struct OrientationFacts { pub turn: Turn, pub overhang_share: f32, pub contact_mm2: f32, pub height_mm: f32 }
pub struct PartFacts {
    pub size_mm: [f32; 3],
    pub as_is: OrientationFacts,
    pub best: OrientationFacts,          // least overhang, ties → most contact, then as_is
    pub slenderness: f32,               // height ÷ smallest footprint side, for as_is
    pub triangles: u64,
}
pub fn facts_of(mesh: &printdex_mesh::Mesh) -> Option<PartFacts>;
```
Six candidate orientations: as-is, X±90, Y±90, X180 (each face of the box down). Overhang share = area of triangles whose normal points down more than 45° from vertical (n·(0,0,-1) > cos 45°), excluding faces within 0.2 mm of the lowest Z, ÷ total area. Contact = area of down-facing (n·down > 0.99) faces within 0.2 mm of lowest Z. Run on the blocking pool; `None` for no finite triangles.

- [ ] **Step 1: Failing tests** in `facts.rs`: `cube_has_no_overhang` (20 mm cube: `as_is.overhang_share < 0.01`, `contact_mm2 ≈ 400 ± 1`); `t_shape_best_turn_flips_it` (a T standing on its stem: `as_is.overhang_share > 0.15`, `best.overhang_share < as_is.overhang_share`, `best.turn != Turn{Z,0}`); `pin_is_slender` (5×5×60 box: `slenderness ≈ 12`); `empty_mesh_is_none`.
- [ ] **Step 2:** `cargo test -p printdex-core advice::facts` → fails (no module).
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Same command → pass. `cargo clippy -p printdex-core --all-targets -- -D warnings`.
- [ ] **Step 5:** Commit "advice: part facts".

### Task 2: Facts cache + engine command

**Files:** Create `migrations/0026_advice_facts.sql`, `db/advice.rs`, `advice_api.rs`; test `tests/it/advice.rs` (+ `mod advice;` in `tests/it/main.rs`).

**Interfaces – Consumes:** Task 1. **Produces:**
```rust
impl Engine {
    /// Facts per part, in `ModelDetail::parts` order; `None` for a part that couldn't be read.
    pub async fn model_facts(&self, id: ModelId) -> Result<Vec<(PartId, Option<PartFacts>)>>;
}
```
Table `advice_facts(fp_hash TEXT PRIMARY KEY, facts TEXT NOT NULL, version INTEGER NOT NULL)` keyed by the part's fingerprint, `facts` JSON (`PartFacts: Serialize + Deserialize`), `version` = `FACTS_VERSION: i64 = 1` (rows of an older version are recomputed). Load meshes the way `thumbs.rs::load_or_reduce` does (reuse it: make it `pub(crate)`), through `fsx::faults` so ChaosFs tests apply. Not synced, not in sidecars, not in backups' restore merge (derived data; a restore simply recomputes). Then `cargo sqlx prepare --workspace` with `DATABASE_URL=sqlite://$PWD/target/dev.db`.

- [ ] **Step 1: Failing tests:** `model_facts_measures_each_part` (fixture library with a cube STL and a pin STL → two `Some`, sizes match); `model_facts_unreadable_part_is_none` (a malformed STL beside a good one → `[Some, None]`, call is `Ok`); `model_facts_is_cached` (second call doesn't read the file: delete the file after the first call, second call still `Some`).
- [ ] **Step 2:** `cargo test -p printdex-core --test it advice::` → fail.
- [ ] **Step 3:** Implement migration, db fns `get_facts(&[String]) -> HashMap<String, PartFacts>`, `put_facts(&str, &PartFacts)`, engine command.
- [ ] **Step 4:** Pass; regenerate `.sqlx/`.
- [ ] **Step 5:** Commit "advice: cache part facts".

### Task 3: Findings (pure rules)

**Files:** Create `advice/findings.rs`.

**Interfaces – Produces:**
```rust
pub enum FindingKind { NeedsSupports, SmallContact, TallNarrow, BetterOrientation(Turn), TooBig { printers: Vec<String>, scale_pct: Option<u16> }, NotMeasured }
pub struct Finding { pub part: String, pub kind: FindingKind }
pub const OVERHANG_SUPPORTS: f32 = 0.15;   // share of area
pub const CONTACT_MIN_SHARE: f32 = 0.05;   // contact ÷ footprint area
pub const SLENDER: f32 = 4.0;
pub const ORIENT_GAIN: f32 = 0.05;         // suggest a turn only if it cuts overhang share by this much
pub fn findings(parts: &[(String, Option<PartFacts>)], printers: &[(String, Option<crate::fit::Volume>)]) -> Vec<Finding>;
/// Largest whole-percent uniform scale (≤ 100) so `fit` fits `vol`; None if it already fits.
pub fn scale_to_fit(fit: [f32; 3], vol: &crate::fit::Volume) -> Option<u16>;
```
TooBig: listed printers are those the part doesn't fit; `scale_pct` against the **largest** of them by volume (None means "split it").

- [ ] **Step 1: Failing tests:** `overhang_over_threshold_needs_supports`, `small_contact_flags_brim`, `pin_is_tall_narrow`, `turn_only_when_it_helps` (gain 0.04 → no BetterOrientation), `scale_to_fit_250_part_on_180_bed_is_72` (fit `[250,100,50]`, vol `[180,180,180]` → `Some(72)`), `fits_already_is_none`, `unmeasured_part_reported`.
- [ ] **Steps 2–5:** run `cargo test -p printdex-core advice::findings` (fail), implement, pass, commit "advice: findings".

### Task 4: Context, answer schema, parsing

**Files:** Create `advice/context.rs`, `advice/answer.rs`.

**Interfaces – Produces:**
```rust
#[derive(Serialize)] pub enum Moment { StartingSettings, AfterFailure { attempt: AttemptId }, ModelCheck }
#[derive(Serialize)] pub struct AdviceContext {
    pub moment: Moment, pub model: String, pub parts: Vec<PartContext>,
    pub findings: Vec<FindingText>, pub material: Option<String>,
    pub printers: Vec<PrinterContext>, pub filament: Option<String>,
    pub recipe: PrintSettings, pub attempt: Option<AttemptContext>,
    pub history: Vec<PrintSettings>,   // ≤ 5 successful attempts, same material, closest part size
}
impl Engine { pub async fn advice_context(&self, id: ModelId, moment: Moment) -> Result<AdviceContext>; }
pub fn last_component(name: &str) -> &str;  // after the last '/' or '\\'

pub struct SuggestedField { pub field: &'static str, pub settings: PrintSettings, pub reason: String }
pub struct Answer { pub summary: String, pub fields: Vec<SuggestedField>, pub notes: Vec<String>, pub findings: Vec<(String, String)> }
pub fn answer_schema() -> serde_json::Value;           // the spec's JSON schema, additionalProperties false
pub fn parse_answer(json: &str, empty_only: Option<&PrintSettings>) -> Result<Answer, AdviceError>;
```
`SuggestedField.settings` holds just that one field set, so the app can merge field by field with the existing recipe-row helpers. Field names are the `PrintSettings` serde names plus `material`. With `empty_only = Some(recipe)`, fields already set in `recipe` are dropped. History query: attempts with `result = success`, material equal, ordered by |sorted fit size difference| over all models, limit 5 (SQL in `db/advice.rs`).

- [ ] **Step 1: Failing tests:** `parse_keeps_valid_drops_invalid` (`layer_mm "0.2"` kept, `layer_mm "abc"` dropped, `nozzle_temp "900"` dropped, `colour "red"` dropped); `parse_empty_only_skips_filled`; `parse_non_json_is_bad_answer`; `context_has_no_paths` (it-test: library at `/tmp/x/My Lib`, model folder `secret/folder/Benchy`, part `secret/folder/Benchy/hull.stl`: `serde_json::to_string(&ctx)` contains `hull.stl`, contains no `/`, `\\`, `My Lib`, `secret`); `history_picks_same_material_successes`.
- [ ] **Steps 2–5:** fail, implement, pass, commit "advice: context and answer".

### Task 5: Providers

**Files:** Create `advice/provider.rs`, `advice/ollama.rs`, `advice/claude.rs`; modify `Cargo.toml` (workspace deps `reqwest = { version = "0.13", default-features = false, features = ["json", "rustls"] }`, `anthropic = "0.3"`, `rust-version = "1.94.1"`), `crates/printdex-core/Cargo.toml`, `deny.toml` only if a licence needs allowing (Apache-2.0 is already allowed—check). Look up current `anthropic` crate APIs in its `api.md`/`examples/` (and Context7) before writing; don't guess names.

**Interfaces – Produces:**
```rust
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub enum AiConfig { #[default] Off, Local { url: String, model: String }, Claude { model: String } }
pub struct Image { pub png: Vec<u8> }
#[derive(thiserror::Error, Debug)] pub enum AdviceError { Off, Unreachable(String), KeyRejected, NoKey, ModelNotFound(String), RateLimited, Refused, BadAnswer, Cancelled, TimedOut, Other(String) }
// No async-trait crate: return a boxed future.
pub trait AdviceProvider: Send + Sync {
    fn label(&self) -> String;                       // e.g. "claude-opus-5-5", "llava:13b"
    fn reads_images(&self) -> bool;
    fn advise(&self, ctx: &AdviceContext, images: &[Image]) -> BoxFuture<'_, Result<String, AdviceError>>; // raw JSON text
}
pub async fn ollama_models(url: &str) -> Result<Vec<(String, bool /*vision*/)>, AdviceError>; // /api/tags + /api/show capabilities
```
System prompt: a constant `INSTRUCTIONS: &str` in `provider.rs` (role, "only suggest fields in the schema", "use the history as what works on this printer", "keep reasons to one sentence", "explain the moment"); context as JSON text in the user message, images first. Ollama: `POST {url}/api/chat`, `stream:false`, `format: answer_schema()`, `images` base64. Claude: messages with `output_config.format` = JSON schema, images as base64 PNG blocks, `stop_reason` checked (refusal → `Refused`, max_tokens → `BadAnswer`). Errors map by HTTP status/kind, never by message text.

- [ ] **Step 1: Failing tests:** Ollama against a `tokio` TCP stub serving canned replies: `ollama_returns_message_content`, `ollama_404_model_is_model_not_found`, `ollama_down_is_unreachable`, `ollama_lists_models_with_vision`. Claude via the SDK's `test-util` mock: `claude_parses_text`, `claude_refusal_is_refused`, `claude_401_is_key_rejected`, `claude_429_is_rate_limited`.
- [ ] **Steps 2–4:** fail, implement, pass; `cargo deny check` passes.
- [ ] **Step 5:** Commit "advice: Ollama and Claude providers".

### Task 6: Renders for image-reading models

**Files:** Create `advice/views.rs`.

**Interfaces – Produces:** `pub fn views(mesh: &Mesh, best: &Turn) -> Vec<Image>` — four 512×512 PNGs (front, side, top, the `best` orientation) from `printdex_render::render` (CPU rasterizer) with the neutral grey material, encoded with `image`'s PNG encoder. Photos: `pub fn photo_for_ai(path: &Path) -> Option<Image>` downscales to ≤1024 px long side, PNG.

- [ ] **Step 1: Failing tests:** `views_are_four_pngs_of_512` (decode each, 512×512, not fully transparent); `photo_is_downscaled` (2000×1000 JPEG fixture → 1024×512).
- [ ] **Steps 2–5:** fail, implement, pass, commit "advice: model renders".

### Task 7: Engine `advise` command + Settings › AI

**Files:** Modify `advice_api.rs`; create `crates/printdex-app/src/ai_ui.rs`, `view/ai.rs`; modify `settings.rs` (`ai: AiConfig`, `ai_pictures: bool` default true), `view/settings.rs` (new `SettingsSection::Ai`, icon `Icon::Sparkle` if present else a new simple icon, after Apps), `app.rs`, `locales/en/main.ftl`.

**Interfaces – Produces:**
```rust
impl Engine {
    pub fn set_ai_key(&self, key: Option<&str>);         // secrets key "ai-claude-key", remember=true
    pub fn has_ai_key(&self) -> bool;
    pub async fn ai_test(&self, cfg: &AiConfig) -> Result<String, AdviceError>; // "Connected to { label }"
    /// One advice call. `pictures`: send renders/photos when the provider reads images.
    pub async fn advise(&self, id: ModelId, moment: Moment, cfg: &AiConfig, pictures: bool, cancel: CancellationToken)
        -> Result<(Answer, String /*label*/, String /*request JSON as sent, images elided*/), AdviceError>;
}
```
`advise` builds context (Task 4), renders (Task 6) when allowed, calls the provider with the timeout, parses with `empty_only` = recipe for `StartingSettings`, retries once on `BadAnswer`.

Settings › AI page: Provider segmented Off / Local / Claude. Local: URL field, model dropdown from `ollama_models` (vision models marked "reads pictures"), Test. Claude: key field (password style, "Saved in your system keychain"), model field (default `claude-opus-5-5`), Test, and the line "Measurements, settings, notes and pictures (if on) are sent to Anthropic when you press a Suggest or Explain button." Switch "Send pictures of the model". Link "What gets sent" (disabled until a call was made) opens a scrollable mono view of the last request.

- [ ] **Step 1: Failing tests:** core `advise_off_is_off_error`; app `settings_roundtrip_ai` (toml with `ai = { Local = { url, model } }` reads back); `ai_section_listed`.
- [ ] **Steps 2–4:** fail, implement, pass. Screenshot Settings › AI (dark) per cloud-app-screenshots notes.
- [ ] **Step 5:** Commit "app: Settings › AI".

### Task 8: Suggest settings on the recipe card

**Files:** Modify `ai_ui.rs`, `view/ai.rs`, `view/prints.rs` (`recipe_card`), `prints.rs`, `locales/en/main.ftl`.

**Interfaces – Consumes:** `Engine::advise(.., Moment::StartingSettings, ..)`. **Produces (app):** `Ai::Suggest(ModelId)`, `Ai::Answered(ModelId, Moment, Result<..>)`, `Ai::Cancel`, `Ai::Tick(usize, bool)`, `Ai::UseSuggestions(ModelId)`; state `answers: HashMap<(ModelId, MomentKey), AnswerView>` kept until the model's recipe/attempts change.

Shown while any recipe setting is empty (and below the sliced-file suggestion when that exists). Button "Suggest settings" (secondary); provider Off → disabled with caption "Set up AI in Settings" linking to Settings › AI. Busy: spinner line "Asking { $model }…" + Cancel. Answer: summary, rows of ticked fields (value + reason in `ink_2`), notes, "Suggested by { $model }", **Use suggestions** (primary). Use re-reads the current recipe from the engine and fills only fields still empty (whole-model settings), adds notes as recipe notes, saves via `set_recipe`. Errors show inline with the specific string and a Retry.

- [ ] **Step 1: Failing tests:** `use_fills_only_empty_fields` (recipe has `layer_mm 0.16`; answer has layer 0.2 + walls 3 → saved recipe layer 0.16, walls 3); `unticked_field_not_used`; `edited_while_waiting_keeps_user_value` (recipe changed after the call started → user's value kept); `off_shows_setup_hint`.
- [ ] **Steps 2–4:** fail, implement, pass. Screenshots: empty recipe with Suggest, busy, answer (dark + light).
- [ ] **Step 5:** Commit "app: Suggest settings".

### Task 9: PR 1 wrap-up

- [ ] Update `PRODUCT.md` line 25 to "It sends nothing anywhere unless you set up backup, sync or an AI helper." and line 43 "cloud upload" → "uploading model files".
- [ ] Add CHANGELOG entry under Unreleased.
- [ ] `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo deny check`.
- [ ] Sub-issues under #309 for PR 1/2/3; PR 1 into `dev` with screenshots; Max as assignee.

## PR 2

### Task 10: What should I change? on failed prints

**Files:** Modify `advice_api.rs` (photos into images for `AfterFailure` when allowed), `ai_ui.rs`, `view/ai.rs`, `view/prints.rs` (attempt row), `locales/en/main.ftl`.

On a Failed/Partial attempt row: ghost button "What should I change?" → inline panel: summary (the diagnosis), changed fields with ticks and reasons, notes, "Suggested by", **Try these next** saves ticked values into the recipe **replacing** those fields (whole-model), keeps everything else; toast "Saved to the recipe. Log a print starts from it." `parse_answer` with `empty_only = None`.

- [ ] **Step 1: Failing tests:** core `after_failure_context_has_attempt_and_notes`; `after_failure_sends_photos_only_when_pictures_on` (provider stub records image count); app `try_these_next_replaces_ticked_fields_only`; `button_only_on_failed_or_partial`.
- [ ] **Steps 2–5:** fail, implement, pass, screenshots, commit; PR 2 into `dev`.

## PR 3

### Task 11: Model check panel

**Files:** Modify `view/model.rs` (panel in the side column under the recipe card), `ai_ui.rs`, `view/ai.rs`, `viewer.rs` (turn the camera/model view to a `Turn`, view only), `locales/en/main.ftl`.

Panel "Model check": opens with `Engine::model_facts` + `findings` (no AI needed). One row per finding with icon and plain text (e.g. "hull.stl: about 22 % overhangs as it lies; supports needed", "Turn 90° around X: overhangs drop to 4 %" with **Show** → viewer rotates, "Too big for MK4; scale to 72 % or split it"). "Not measured yet" for unmeasured parts. With AI set up: **Explain** → `Moment::ModelCheck`, the answer's per-part advice is shown under each finding, summary on top.

- [ ] **Step 1: Failing tests:** app `panel_lists_local_findings_without_ai`; `explain_hidden_when_off`; `show_turn_changes_viewer_only` (engine never called with a write); core `model_check_answer_maps_findings_by_part_name`.
- [ ] **Steps 2–5:** fail, implement, pass, screenshots, commit; PR 3 into `dev`; close #309 and sub-issues by hand after merge.
