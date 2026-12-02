# Hardening Pass 4 (Bad and Huge Files) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** No file in a library, no photo and no sidecar can make Printdex use unbounded memory, hang, panic, or import nonsense.

**Architecture:** Mesh loads get their limits from the shared thumbnail/viewer memory budget instead of fixed defaults, and 3MF component expansion is counted. Photos are dimension-checked at import and shown from a bounded display copy. Sidecar values are validated on import. A random-input harness covers sidecar and settings parsing like the existing mesh one.

**Tech Stack:** Rust, printdex-mesh, printdex-core (thumbs.rs, photos.rs, sidecar.rs), printdex-app (settings.rs, apps.rs, view/prints.rs), `image`, `zip`, `fastrand`.

**Issue:** #199

**Spec:** `docs/superpowers/specs/2026-11-23-printdex-hardening-design.md`, section "Pass 4 — Bad and huge files".

## Global Constraints

- Never add `unsafe` code. No `unwrap`/`expect`/`panic!`/indexing that can panic in non-test code (clippy panic lints are on).
- Every fix has a test that fails before the fix.
- Commit trailer: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Claude-Session: https://claude.ai/code/session_01KdzheTpwY8MCHREKxUGUTq`. No model names elsewhere.
- Core integration tests live in the single `crates/printdex-core/tests/it/` binary (add a file + `mod` line).
- Tests that write odd file names must pass on macOS (APFS refuses non-UTF-8 names and is normalization-insensitive) and Windows (`\` separators).
- User-facing copy goes through the app's i18n (`t("…")`), plain and short, like existing strings.
- Nobody uses Printdex yet: formats may change without migration of old data, but migrations must still apply on a fresh DB.

## Review Focus

1. A 3MF whose components reference each other 16 levels deep, 10 copies each: expected "too large to preview", fast, small memory.
2. Several big models visible in the grid while the 3D viewer opens another: total mesh memory stays inside the budget (768 MiB).
3. A 1 MB JPEG that claims 30000×30000 pixels added as a print photo: refused at import with a clear message; an existing one never decoded at full size by the app.
4. A sidecar hand-edited to `duration_min = 99999999`, `printed_at = -5`, a 5 MB tag, 100 000 tags or an attempt id that is not a UUID: the scan still finishes, the model keeps its other data, and nothing absurd shows in the UI.
5. A model file still being copied onto the NAS when its thumbnail renders: not remembered as broken once the copy finishes.

---

### Task 1: Mesh loads fit the memory budget

**Files:**
- Modify: `crates/printdex-mesh/src/lib.rs` (Limits), `crates/printdex-mesh/src/threemf.rs` (flatten), `crates/printdex-core/src/thumbs.rs` (weight, load_mesh, load_preview, threemf_thumbnail call)
- Test: unit tests in those files

**Interfaces:**
- Produces: `printdex_mesh::Limits::for_bytes(budget_bytes: u64) -> Limits` (max_triangles = min(default, budget_bytes / BYTES_PER_TRIANGLE), max_entry_bytes = min(default, budget_bytes)); `pub const BYTES_PER_TRIANGLE: u64 = 48;` (36 B positions plus working copies); `printdex_core::thumbs::VIEWER_MAX_TRIANGLES: u64 = 20_000_000`.
- `weight(format, size)` for 3MF uses the sum of the uncompressed sizes of the archive's `.model` entries (central directory, no decompression) when readable; falls back to `size * 6`.

- [ ] **Step 1: Failing tests**
  - `threemf::tests::component_expansion_is_counted`: build in memory a 3MF with one 1-triangle mesh object and 16 levels of component objects, each level referencing the level below 10 times. `load(.., Limits::default())` returns `MeshError::TooLarge` within 2 s (assert with `Instant`).
  - `lib::tests::limits_for_bytes`: `Limits::for_bytes(768 << 20).max_triangles == (768 << 20) / 48`; `Limits::for_bytes(u64::MAX) == Limits::default()`.
  - `thumbs::tests::threemf_weight_uses_uncompressed_size`: a 3MF of a few KB whose model entry is 200 MiB of zeros-compressible XML gets weight ≥ 200.
  - `thumbs::tests::preview_refuses_over_viewer_limit`: a part over `VIEWER_MAX_TRIANGLES` (use a test-only lower limit seam, e.g. `load_preview_with(limit)`) returns `ThumbFailure::TooLarge`.
- [ ] **Step 2: Run, see them fail.** `cargo test -p printdex-mesh component_expansion` / `limits_for_bytes`; `SQLX_OFFLINE=true cargo test -p printdex-core --lib thumbs::tests`.
- [ ] **Step 3: Implement.** `flatten` counts triangles before pushing (check `out.triangles() + tris.len() > limits.max_triangles` → TooLarge; pass limits down). Thumbnails and viewer acquire their permit, then load with `Limits::for_bytes(permit_mib << 20)`; the viewer additionally caps at `VIEWER_MAX_TRIANGLES`. `threemf_thumbnail` / `threemf_filament*` keep `Limits::default()` (they read small entries) unless a test shows otherwise.
- [ ] **Step 4: Tests pass**, plus existing mesh "never panics" tests.
- [ ] **Step 5: Commit** `fix(mesh): bound mesh memory by the shared budget and count 3MF component expansion`.

### Task 2: Image decodes share the budget

**Files:** `crates/printdex-core/src/thumbs.rs` (image path ~line 919, `image_to_png`)

**Interfaces:** `fn image_weight(width: u32, height: u32) -> u32` (MiB for RGBA8 decode + thumbnail, clamped to [1, BUDGET_MIB]).

- [ ] **Step 1: Failing test** `thumbs::tests::image_decode_takes_budget_by_pixels`: header-only read of a PNG declaring 16000×16000 gives `image_weight` ≥ 900 MiB → clamped to BUDGET_MIB; and the worker acquires that weight (assert via `budget.available_permits()` during a stalled decode, or by unit-testing the acquire helper).
- [ ] **Step 2: Run, fail.**
- [ ] **Step 3: Implement.** Read dimensions with `ImageReader::into_dimensions()` first (no decode), acquire `image_weight` permits, then decode with the existing limits.
- [ ] **Step 4: Pass. Step 5: Commit** `fix(thumbs): image decodes take memory budget by pixel count`.

### Task 3: Photos are bounded at import and display

**Files:** `crates/printdex-core/src/photos.rs`, `crates/printdex-core/src/user_data.rs` (`add_photo`), `crates/printdex-core/src/error.rs`, `crates/printdex-app/src/view/prints.rs` (lines ~480, ~1197), app i18n file
- Test: `crates/printdex-core/tests/it/photos_bounds.rs` (new, add `mod`)

**Interfaces:**
- `pub const MAX_PHOTO_PIXELS: u64 = 100_000_000;` `pub const DISPLAY_EDGE: u32 = 2048;`
- `CoreError::PhotoTooLarge { width: u32, height: u32 }`.
- `Engine::photo_display(&self, path: &Path) -> Result<PathBuf>`: returns a cached display copy (≤ DISPLAY_EDGE on the long edge, PNG or JPEG) under `data/photos/display/`, creating it on first call (decode under `image::Limits` max_alloc 512 MiB, run on the CPU pool). Photos already small are returned as-is.
- PhotoRef gains nothing; the app calls `photo_display` and shows that path.

- [ ] **Step 1: Failing tests** `add_photo_refuses_pixel_bomb` (a PNG header declaring 30000×30000 with tiny body → `PhotoTooLarge`, nothing copied into data/photos); `photo_display_is_bounded` (a 4000×3000 photo → display file whose long edge is 2048); `photo_display_of_small_photo_is_original`.
- [ ] **Step 2: Fail. Step 3: Implement** (dimension check via `into_dimensions` before copying; app loads display path through a `Task::perform` and keeps a `HashMap<PathBuf, PathBuf>` cache; shows a neutral placeholder while loading or on error). Copy for the refusal: "This photo is too large (W × H pixels)."
- [ ] **Step 4: Pass. Step 5: Commit** `fix(photos): refuse pixel bombs and show bounded display copies`.

### Task 4: Odd and changing model files

**Files:** `crates/printdex-core/src/thumbs.rs` (part render path), `crates/printdex-mesh/src/{stl,obj}.rs` tests, `crates/printdex-core/src/scan.rs` (only if a test fails)
- Test: `crates/printdex-core/tests/it/bad_files.rs` (new)

- [ ] **Step 1: Failing/pinning tests**
  - `zero_byte_stl_is_invalid_not_a_crash`: scan + thumbnail of a 0-byte `.stl` → model listed, thumbnail `Invalid`.
  - `wrong_extension_is_invalid`: ASCII STL text saved as `.3mf`, a PNG saved as `.stl` → `Invalid`, no panic.
  - `obj_huge_index_is_malformed`: `f 1 2 4000000000` and `f 0 1 2` → `MeshError::Malformed`; `obj_missing_mtl_still_loads`: `mtllib missing.mtl` + `usemtl x` loads the geometry.
  - `file_growing_during_render_is_not_remembered`: part whose on-disk size differs from the DB's `size` (simulate a copy in progress: scan, then append bytes) → render outcome `Unreadable` (not stored as `fail`), and after a rescan the thumbnail renders.
- [ ] **Step 2: Run; keep the ones that already pass as pinning tests.**
- [ ] **Step 3: Implement** only what fails: compare `metadata.len()` and mtime to `src.size`/`src.mtime` before and after the read; a mismatch → `ThumbFailure::Unreadable`.
- [ ] **Step 4: Pass. Step 5: Commit** `fix(thumbs): don't remember a file that changed while it was read` (+ pinning tests).

### Task 5: Sidecar values are validated on import

**Files:** `crates/printdex-core/src/sidecar.rs` (import, ~line 413), `crates/printdex-core/src/model_data.rs` if limits live there
- Test: `crates/printdex-core/tests/it/sidecar_values.rs` (new)

**Interfaces:** `pub(crate) fn sanitize(file: SidecarFile) -> SidecarFile` in sidecar.rs, applied right after `parse` on import. Limits: `MAX_TAGS = 200`, `MAX_TAG_CHARS = 100`, `MAX_TEXT_CHARS = 100_000` (notes, recipe notes), `MAX_ATTEMPTS = 2_000`, `MAX_DURATION_MIN = 60 * 24 * 30`, timestamps outside `[0, now + 1 day]` → dropped attempt (printed_at) or 0 (updated_at). Floats: non-finite or ≤ 0 nozzle/layer → `None`. Attempt ids that aren't UUIDs get a fresh v7 id (record kept); `from_attempt` that isn't one of the file's attempts → `None`. Tags/collections trimmed, empty dropped, deduplicated.

- [ ] **Step 1: Failing tests** (one per Review Focus line 4 case): import a hand-written sidecar with each bad value; assert scan finishes, other fields imported, bad value clamped/dropped as above.
- [ ] **Step 2: Fail. Step 3: Implement `sanitize`. Step 4: Pass. Step 5: Commit** `fix(sidecar): validate imported values`.

### Task 6: Random-input harness for sidecar and settings parsing

**Files:** `crates/printdex-core/src/sidecar.rs` tests, `crates/printdex-app/src/settings.rs` tests, `crates/printdex-app/src/apps.rs` tests

- [ ] **Step 1: Tests** in the style of `printdex-mesh/src/obj.rs` `never_panics` (fastrand seed, 2000 iterations, truncations + byte flips of a valid file): `sidecar_parse_and_sanitize_never_panic`, `settings_parse_never_panics` (assert the result is a valid `Settings` and `ConfigStatus` is Ok or Broken), `apps_parse_never_panics`. Also a deep-nesting case (`a = [[[[…]]]]` 10 000 deep) for each parser.
- [ ] **Step 2: Run; fix anything that panics or overflows the stack** (e.g. reject text over `MAX_BYTES` before parsing, as the sidecar reader does).
- [ ] **Step 3: Commit** `test: random-input harness for sidecar and settings parsing`.

### Task 7: Screenshot

- [ ] Run the app (see project memory cloud-app-screenshots) with a library holding a too-large model and a refused photo; capture the viewer's "too large to preview" state and the photo refusal into `docs/screenshots/hardening/pass4-*.png`, copy to `/mnt/project-files/printdex/screenshots/hardening/`. Commit `docs: pass 4 screenshots`.
