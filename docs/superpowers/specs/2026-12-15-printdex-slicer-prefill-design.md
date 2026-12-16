# Printdex slicer prefill: design

Status: draft for Max's review (thread "Choose Printdex's next features", 2026-12-15). Issue #272.

## 1. Intent

After every print, Log a print asks for settings that the slicer already worked out: layer height, nozzle, temperatures, infill, walls, supports, adhesion, printer. Today the form fills them from the model's recipe, which only says what the print *should* use. The sliced file says what the print *did* use. Reading it removes most of the typing, and the log records what really happened.

Printdex only reads sliced files. It never slices, never changes a file and never talks to a printer (anti-goals in the v1 design).

This is the v1 design's post-MVP item "Reading print settings from slicer project 3MFs / G-code headers to prefill attempts (read-only)".

## 2. Decided by Max (2026-12-15, decision cards)

- **Direction:** prefill prints from slicer files, picked first out of four directions (the others were drag-and-drop import, library tidy-up/duplicates and a print insights page).
- **Where sliced files live:** in a mix of places: saved project 3MFs in the library, exported G-code in the library, or nowhere because the job went straight from the slicer to the printer. So Printdex reads 3MF and G-code, and you can pick a sliced file yourself when you log.
- **File vs recipe:** **the sliced file wins.** A field whose value differs from the recipe shows a small hint, such as "recipe says 0.16".
- **Slicers:** **Bambu Studio and OrcaSlicer only for now.** PrusaSlicer, Cura and binary G-code (`.bgcode`) come later.
- **Approach:** **list at scan, read settings on log** (§4).
- **Existing fake ".gcode" models (2026-12-16):** **move their data to the real model** (§5.1).
- Inherited: local-first, no server, GPL-compatible deps, no `unsafe`, async engine, model files never modified, stays fast on NAS.

## 3. Goals, non-goals, anti-goals

**Goals**
1. Log a print fills settings from the model's newest sliced file, with no clicks.
2. You can switch to another sliced file of the model, choose any file from disk, or drop one onto the form.
3. You can see which fields came from the slicer, and which ones differ from the recipe.
4. Bambu `.gcode.3mf` exports and Bambu/Orca `.gcode` files in a library attach to their model. They never show up as models of their own.
5. Scans stay as fast as they are today.

**Non-goals (this build)**
- PrusaSlicer, Cura, SuperSlicer, `.bgcode`.
- Searching or filtering by slicer settings (for example "layer 0.12"). Approach B would allow it later (§4).
- Previews, thumbnails or a 3D view of G-code toolpaths.
- Reading settings when a recipe is edited. "Save as recipe" from a logged print stays the way into recipes.
- Prefilling the outcome, date or notes.

**Anti-goals**
- Slicing, re-slicing, or editing G-code or 3MF files.
- Sending anything to a printer, or reading from one.
- A scan that opens every sliced file on a NAS.
- Overwriting something the user typed into the form.

## 4. Approaches

- **A. List at scan, read on log (chosen).** The scan only notes sliced files: path, size, mtime, and the plate count when that is cheap to get. Their settings are read when Log a print needs them and cached against the file's size and mtime. Scans stay as fast as today. The first log from a file pays for one read: a ZIP entry, or the tail of a G-code file.
- **B. Read everything during scans.** Every sliced file's settings go into the database, which would allow search by setting later. But it reads every sliced file on every changed scan, and on a NAS that cost lands on the path Printdex keeps fast.
- **C. Read only a file the user picks.** No scan changes, but the form can never fill itself, which defeats goal 1.

Max picked A.

## 5. What counts as a sliced file

A **sliced source** is a file the form can read settings from:

1. **Plain G-code** (`*.gcode`) written by Bambu Studio or OrcaSlicer. Printdex recognises it from its header comments (§7).
2. **Bambu/Orca sliced export** (`*.gcode.3mf`): a ZIP holding `Metadata/plate_N.gcode`, `Metadata/slice_info.config`, `Metadata/project_settings.config` and an almost empty model.
3. **Sliced project 3MF**: an ordinary `.3mf` part of the model that already holds `Metadata/slice_info.config` with plate data. Printdex reads these already for time, material and grams. They stay parts and also act as sliced sources.

**Finding today:** `walk::classify` treats `*.gcode.3mf` as a printable 3MF. So every Bambu sliced export in a library currently becomes a model of its own, named "… .gcode". This build fixes that: `.gcode.3mf` and `.gcode` get a new `FileKind::Sliced`, so they are never parts and never thumbnailed.

### 5.1 Existing fake ".gcode" models (Max's pick)

Libraries scanned before this build already hold single-file models made from `*.gcode.3mf` files. On the first scan after the upgrade, for each such model (a single-file model whose only part is a `.gcode.3mf`):

1. Work out the model the file now joins, by the rules in §6.
2. If there is one, move the user's data onto it: print attempts (renumbered after the target's own, by date), their photos and spool uses, tags (union), collection memberships (union, keeping the target's place), favourite (on if either is), notes (appended under a "From <file name>" line when both have some), source URL (kept if the target has none), queue entry (counts added together when both have one). The recipe moves only when the target has none. Otherwise it's kept as a note under the same "From …" line, so nothing is lost silently.
3. Remove the fake model without leaving it in the missing grace period. Its catalogue number is retired, not reused, the same as any removed model.
4. If no model can be found to join, keep the fake model as it is, so nothing is lost. It stays until its file goes away, then follows the normal missing rules.

The move is one DB transaction per fake model. Sidecars of the target are rewritten from the DB as usual, and the fake model's single-file sidecar (`.<file>.printdex.toml`) goes to the OS trash (undo journal). Sync sends the merge as edits to the target plus a removal of the fake model, the same way aliasing works today. *(Claude's call)* This runs once per library, marked done in the library row, so later scans don't pay for it.

## 6. Which model a sliced file belongs to

Grouping (`grouping.rs`) gets one extra pass after models are formed. It touches nothing else:

- **Inside a folder model's subtree:** the file belongs to that model. Folder models already collect non-printable files as assets. A sliced file becomes a sliced asset instead of a plain one.
- **Next to single-file models** (in a library root, a container folder, or a folder holding a 3MF), a sliced file joins the single-file model in the same folder that:
  1. has the same stem, ignoring case (`Benchy.gcode.3mf` goes with `Benchy.3mf`), else
  2. has the longest stem that the sliced file's stem starts with, followed by `_`, ` `, `-` or `.` (`Benchy_PLA_0.2mm_1h2m.gcode` goes with `Benchy.stl`), else
  3. is the only model in that folder.
- Otherwise the sliced file is not attached. Nothing shows it, but it can still be picked with "Choose file…".

*(Claude's call)* When a sliced file moves, the model it belongs to is worked out again at the next scan. Sliced files take no part in model identity or fingerprints, so adding or deleting one never re-keys a model.

## 7. Reading settings

New reader in `printdex-mesh` (next to `threemf.rs`, for example `sliced.rs`), pure and synchronous:

`read_sliced(reader, kind, plate: Option<u32>, limits) -> SlicedSettings`, where `SlicedSettings` holds:
`slicer` (Bambu Studio / OrcaSlicer plus version), `printer` (printer model name), `plates: Vec<PlateInfo>` (index, name, time, grams per filament, materials), and, for the chosen plate, `layer_mm`, `nozzle_mm`, `nozzle_temp`, `bed_temp`, `infill_pct`, `walls`, `supports`, `adhesion`, `material`, `filament` (profile name).

- **`.gcode`:** Bambu and Orca put a `; HEADER_BLOCK_START` block at the top (estimated time, layers) and a `; CONFIG_BLOCK_START … ; CONFIG_BLOCK_END` block with `; key = value` lines. Read the first 64 KiB, and the config block wherever it is, scanning from the end within a bounded window (for example the last 2 MiB). Never read the whole toolpath. If neither block is found, the file is "not a Bambu/Orca file": it can be listed, but it fills nothing.
- **`.gcode.3mf` and sliced project 3MFs:** `project_settings.config` (JSON) for settings, `slice_info.config` for each plate's time, grams and filaments, `model_settings.config` for plate names. Reuse the ZIP limits and the EOCD checks the 3MF reader already has.
- **Key mapping** (Bambu and Orca share names; the builder confirms them against real files from both and keeps fixtures):
  - `layer_height` → layer
  - `nozzle_diameter[0]` → nozzle
  - `nozzle_temperature[f]` (the plate's first filament) → nozzle temp
  - bed temp is the key named by `curr_bed_type` (`hot_plate_temp`, `textured_plate_temp`, …) for that filament
  - `sparse_infill_density` → infill % (strip the `%`)
  - `wall_loops` → walls
  - `enable_support` + `support_type` (`normal…`, `tree…`) → None/Normal/Tree
  - `brim_type` (and `raft_layers` > 0 → Raft; `skirt_loops` > 0 → Skirt) → adhesion
  - `printer_model` → printer
  - `filament_type[f]` → material (through the existing material parser)
  - `filament_settings_id[f]` → filament
- Values that are missing, or don't parse, stay `None`. A partly read file still fills what it can.
- **Plates:** for a multi-plate file, the default plate is the one with the newest data in `slice_info` (the most recently sliced), else plate 1. The form lets you switch plates (§9).

**Cache** (approach A): new table `sliced_cache(library_id, rel_path, size, mtime_ns, read_at, settings_json)`, keyed by path and checked against size and mtime. Rows for files that disappear are pruned the same way assets are. It lives in the local DB only: it is not synced or backed up, because it can always be rebuilt.

## 8. Engine

- **Scan:** `FileKind::Sliced` files are stored as assets with a new `kind` column (`'file'` default, `'sliced'`). That is migration `0019_sliced_assets.sql`, plus the grouping pass in §6. No file is opened during a scan.
- `Engine::sliced_sources(model) -> Vec<SlicedSource>`: the model's sliced assets plus its 3MF parts that hold slice info, newest mtime first. Each entry has path, kind, mtime and, once cached, slicer and plates. Whether a 3MF part has slice info is found on the first call and cached in `sliced_cache`.
- `Engine::read_sliced(source, plate) -> SlicedSettings`. A source is a library-relative path, or an absolute path for "Choose file…" and dropped files. Runs in `spawn_blocking` and uses the cache for library files.
- The existing `duration_estimate` and spool prefill (`PrefillRow`) read the chosen sliced source and plate, so time, grams and settings all come from the same file. Their current fallbacks stay: summed 3MF estimates, last print, the drawer.
- **Attempt:** new optional field `sliced_from: Option<SlicedRef>`, made of a file name, a plate, and the slicer name/version. It goes in the DB (same migration), sidecars and sync like the other attempt fields, and it's hidden when `None`. *(Claude's call)* The settings themselves are still stored in `PrintSettings` as today. `sliced_from` only records where they came from.

## 9. Log a print (UI)

```
┌ Log a print ─────────────────────────────────────────┐
│ Sliced file  [Benchy_PLA_0.2mm.gcode.3mf ▾] Plate [1 ▾] │
│              from Bambu Studio 2.x · 1 h 12 m · 14 g  │
│                                                      │
│ Settings  0.2 mm · 0.4 nozzle · 220/65 °C · 15 % ·   │
│           3 walls · tree supports · brim      Edit ▸ │
│           ⓢ from slicer   ⚠ recipe says 0.16 mm layer│
└──────────────────────────────────────────────────────┘
```

- A **Sliced file** row at the top of the form, shown only when the model has a sliced source or a file was dropped. It's a dropdown of the model's sliced sources (newest first, labelled with file name and age), then "Choose file…" and "None (use recipe)". A **Plate** pick appears only for files with more than one plate.
- **Preselection:** the newest sliced source. *(Claude's call)* Prefer one whose mtime is after the model's last logged print, so it doesn't preselect a file you already logged. If every source is older than the last print, still preselect the newest, but caption it with the date it was sliced so a stale pick is obvious.
- **Fill rule:** values from the file take the place of the recipe's in fields the user hasn't touched. A field the user typed in is never overwritten, the same as the duration and spool prefill today (`apply_duration`, `spools_touched`). Switching the file or plate fills the untouched fields again.
- **Marks:** fields filled from the file get a small "from slicer" mark in the folded summary and next to the field when it's open. A field whose value differs from the recipe's value for it gets a hint, "recipe says X", in the recipe-note colour. A difference in a field the recipe lists as *required* uses the warning colour. That catches slicing with the wrong profile.
- **Drop:** dropping a `.gcode` or `.gcode.3mf` (or a sliced `.3mf`) on the open form picks it as the sliced file. Dropped images keep doing what they do today (photos).
- **Model page:** the model's file list shows sliced assets in their own "Sliced" group, with the format pill `G-code` or `Sliced 3MF`, file age, and Open with (Open in slicer).
- "Save as recipe" on a logged print stays as it is, so one good print turns its slicer settings into the recipe.
- **Printer** *(Claude's call)*: the slicer's `printer_model` (for example "Bambu Lab X1 Carbon") is matched against the user's printers on the Printers page by their preset model. If exactly one printer matches, the form fills in *that printer's name*, so maintenance hours keep counting. If none or several match, the printer field keeps today's prefill (the last print's printer), with a hint "sliced for Bambu Lab X1 Carbon". The raw slicer name never becomes a new printer name on its own.
- **Plate and parts** *(Claude's call)*: when a plate's objects (from `model_settings.config` / `slice_info.config`) map cleanly onto the model's part files by file name or stem, the form's parts selection is set to those parts. Otherwise it stays as it is (the whole model). The time and grams shown are always the plate's.
- **Which recipe values the hints compare against** *(Claude's call)*: the effective recipe settings for the parts being logged. That means the whole-model settings when the whole model is logged, or a part's override when exactly one part is logged. When several parts with different overrides are logged, the whole-model settings are used and no part-level hints show, so the warning never fires falsely.

## 10. Testing

- Reader unit tests on real fixtures: a small Bambu Studio `.gcode` (toolpath cut down to a few lines, headers kept), an Orca `.gcode`, a two-plate `.gcode.3mf`, a sliced project 3MF, a PrusaSlicer `.gcode` (must fill nothing), and truncated or corrupt files (no panic, inside limits).
- Grouping tests for every rule in §6, plus "a `.gcode.3mf` is never a model" as a regression test for today's bug.
- Engine tests: the cache is reused when size and mtime match and invalidated when they change. Every scan test in the suite opens no sliced file (checked with ChaosFs counters).
- App tests: preselection, the fill rule (typed fields kept), switching file or plate, recipe-difference hints, drop handling.
- Bench: a 100k bench with sliced files added must stay inside the current scan budgets.
- Screenshots for the PR (Max's rule): the form with a sliced file picked, the recipe-mismatch hint, and the model page's Sliced group.

## 11. Follow-ups (not in this build)

- PrusaSlicer (`.gcode`, `.bgcode`, `Slic3r_PE.config` settings) and Cura.
- Search and filter by slicer settings (needs approach B or a background fill).
- Prefill from a sliced file when editing a recipe.

## 12. Left to the builder

- Exact key names and edge cases, checked against real Bambu Studio and OrcaSlicer files (current versions). Write them down in the reader's doc comment.
- Where the "from slicer" mark and hints sit in the existing form layout, following DESIGN.md.
- The size of the G-code tail window, as long as it stays bounded.
- How "newest data" is worked out for a plate in `slice_info` when there are no timestamps (fall back to plate 1).
