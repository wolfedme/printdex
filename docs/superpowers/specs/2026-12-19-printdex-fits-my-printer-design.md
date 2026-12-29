# Fits my printer — design

Date: 2026-12-19 · Thread "Pick lean next additions" · Status: for Max's review

## 1. Intent

Max asked for useful additions that don't bloat Printdex, and picked this one
from a shortlist. The point (Claude's reading, not corrected): stop the
"open it in the slicer, it doesn't fit" round trip. While browsing, and
before queueing, Printdex should say whether a model fits on the printers you
own.

It reuses data Printdex already has (part sizes, the Printers page, the
maintenance presets), sits inside screens that already exist, and adds no new
page.

## 2. Goals, non-goals, anti-goals

**Goals**
- Each printer has a build volume, prefilled from its preset and editable.
- Every model in every library gets measured, including ones never shown
  on screen (Max's choice, 2026-12-19).
- Filter: "Fits on ‹printer›". Card badge: "Too big" when no part of a model
  fits any of your printers. Model page: which printers it fits, and which
  files are too big.
- Models where only some parts fit show as **Partly fits** (Max's choice,
  2026-12-19). Folders often hold a full-size version next to split pieces.

**Non-goals**
- Arranging parts on a plate, or checking whether several parts fit on one
  plate together. Each file is checked on its own.
- Diagonal placement, rotations other than the six axis-aligned ones,
  scaling, or splitting suggestions.
- Fit warnings in Log a print or the print queue (a possible later step).
- Unit guessing (inch/metre files). Sizes are taken as mm, as everywhere
  else in Printdex.

**Anti-goals** (would make it a failure even if it works)
- Scans get slower, or the grid stutters while measuring.
- Heavy network reads on a NAS that get in the way of browsing.
- A "Too big" badge on a model that does fit (for example a multi-plate 3MF
  flagged because its plates are stacked). When in doubt, say nothing rather
  than say "too big".

## 3. How it works today (what this builds on)

- `parts.dim_x/y/z` and `triangles` are written by `Db::set_measurements`,
  called only from the thumbnail worker after it renders a part
  (`thumbs.rs`, `Inner::rendered`). The worker's queue only holds what's on
  screen (`Queue::set_visible`). So a model that hasn't been seen has no
  size. A thumbnail that comes straight from the cache, or a cover from a
  folder image, doesn't measure anything either.
- `printdex_mesh::load` merges every object of a 3MF into one mesh, so the
  size of a multi-plate project is the size of all its plates stacked.
- `Printer` (`maintenance.rs`) has a name, a preset key (`model`), notes, and
  syncs row by row (last writer wins). Presets live in
  `presets/maintenance/*.toml`.
- Filter chips (`app/filters.rs`) feed `SearchFilter` (formats, multi-part,
  materials).

## 4. Approaches considered

| | Approach | Trade-off |
|---|---|---|
| **A (picked by Max)** | The thumbnail worker measures unmeasured parts when it is idle, as measure-only jobs (no render, no cache file) | Reuses the existing memory budget, crash recovery, `matches_scan` guard and fingerprint keying. Thumbnails for what's on screen always go first. Scans are unchanged. |
| B | Measure during the scan | Simplest code, but every scan reads whole files instead of a sample. First scans on a NAS get much slower, which breaks the "blazing fast" goal. |
| C | A separate measuring worker | Clean split, but duplicates throttling, memory limits and panic handling for no visible benefit. |

## 5. Design

### 5.1 Fit rule
- A part's **fit size** is its three dimensions sorted largest first. For
  STL/OBJ that is the sorted bounding box. For a 3MF it is computed **per
  object** (per build item, transform applied): sort each object's size,
  then take the largest value in each position. A 3MF part fits only when
  every object in it fits, which this triple captures exactly when compared
  against a sorted volume.
- A part **fits a printer** when its fit size is ≤ the printer's sorted build
  volume in every position. That means it fits lying on some side, which
  covers files saved in the wrong orientation.
- Per printer, a model is in one of three states (Max's choice):
  **Fits** when every present part fits, **Partly** when at least one part
  fits and at least one doesn't, **Too big** when no part fits. If any
  present part has no size yet, the model is **unknown** for that printer.
- Only printers that are not archived and have a volume count.

### 5.2 Data (migration 0024)
- `printers.build_x`, `build_y`, `build_z` (mm, nullable integers). They sync
  with the printer row, like its other fields. *(Claude's call)* A synced
  printer row with no volume keys (written by an older Printdex) keeps the
  local volume instead of clearing it. The sync format stays the same, so
  mixed versions keep working.
- `parts.fit_a`, `fit_b`, `fit_c` (sorted fit size, REAL, nullable). They're
  written together with `dim_*` by the same measurement call. `measured_fp`
  already records which fingerprint was measured.
- `parts.measure_failed_fp`: the fingerprint of a file that couldn't be
  measured (unreadable, malformed, too large), so the background pass doesn't
  retry it until the file changes.
- Parts measured before this change have `dim_*` but no `fit_*`. For STL/OBJ
  the migration fills `fit_*` from `dim_*` sorted. 3MF parts get `fit_*`
  cleared, so the background pass measures them again per object.

### 5.3 Presets
Each preset TOML gets `volume = [x, y, z]` in mm, the single-nozzle printable
volume from the maker's spec. Known values: X1, P1, A1, P2S 256×256×256;
A1 mini 180×180×180; MK4 250×210×220; Core One 250×220×270; H2D 325×320×325
(single nozzle); H2S 340×320×340. The builder reads X2D, H2C, A2L, H3C and
P3C from Bambu's wiki or spec pages. Generic has none.

- Adding a printer with a preset fills in the volume. Changing the model
  fills it in only if the volume is empty, or still equals the old preset's
  value.
- At engine open, existing printers with a preset and no volume get one
  (one-time, like the material backfill).

### 5.4 Background measuring (approach A)
- `Queue` gets a second, **idle lane**. A worker takes from it only when the
  visible lane is empty. Only **one** idle job runs at a time, so the other
  workers stay free for thumbnails, and on a NAS only one file is read at a
  time.
- The lane is refilled in batches of about 200 from the database: present
  parts where `fit_a IS NULL` (or `measured_fp` ≠ current fingerprint) and
  `measure_failed_fp` ≠ current fingerprint. Local libraries come before
  network ones, then newest first.
- The pass pauses while a scan, restore or backup run is active, and
  resumes after. It doesn't run when the library is offline.
- A measure-only job uses the existing `load_or_reduce` path inside
  `budgeted` with `matches_scan` before and after. It calls the new
  measurement write (dims, fit size, triangles) and draws nothing. Failure
  writes `measure_failed_fp`.
- Regular thumbnail renders also write fit size. A 3MF render computes
  per-object sizes from the same load.
- Setting: Settings › Storage › "Measure models in the background", on by
  default (Claude's call, for people who want to keep NAS traffic down).
  Turned off, sizes still come from thumbnails as today.
- Progress: the status bar shows "Measuring sizes · 1,204 left" while the
  pass runs, in the same place as scan progress, and nothing when done.

### 5.5 Engine API
- `SearchFilter.fits_on: Vec<PrinterId>`: keep models that are Fits or
  Partly on at least one of these. Unknown models are left out.
- `ModelHit.fit: Fit { Unknown, Fits, Partly, TooBig }`, the summary over all
  printers with a volume: Fits if it fits some printer whole, else Partly if
  some part fits some printer, else TooBig. When the fits filter is active,
  the summary only covers the filtered printers. No printers with a volume
  means `Unknown`, and nothing shows.
- `ModelDetail` gets the state per printer, and for each part, which printers
  it doesn't fit.
- `Engine::measure_progress()` (left count) and an event for status bar
  updates. `set_printer_volume`.
- Done in SQL where possible: for each printer volume (sorted in Rust and
  bound as parameters), count a model's present parts that fit, that don't,
  and that are unmeasured. It must stay within
  the grid paging budget (`search_refs` at 112k models).

### 5.6 App
- **Printers page, printer detail:** a "Build volume" row with three mm
  fields (X × Y × Z) next to the model. It shows "from preset" when it
  matches.
- **Filter menu:** one "Fits on ‹name›" entry per printer with a volume.
  Several match any of them. A chip reads "Fits P1S". When the filter is
  active and some models are still unmeasured, the results header adds
  "· 312 not measured yet".
- **Card:** a small "Too big" chip in the card chip row (same style as
  existing card chips, warning tone), only for `TooBig`. Hover tooltip:
  "Larger than every printer (largest side 312 mm)". With the fits filter
  active, Partly models get a quiet "Partly fits" chip, so it's clear
  they're in the results with a catch.
- **Model page:** a line under the size caption: "Fits P1S, X1C · partly
  fits A1 mini · too big for …", or just "Fits all your printers". Nothing
  when unknown. In the parts list, a file that's too big for a printer gets
  a small "Too big for A1 mini" note.
- The model page is being redesigned in parallel (issue #297, "Split
  stage" layout). Put the fit line and the part notes wherever size and
  files live in whichever layout is on `dev` when this gets built.
- Every new string goes in i18n. Screenshots of each go in the PR (dark +
  light).

### 5.7 Testing
- Unit: fit rule (sorting, per-object 3MF, unknown propagation, archived
  printers ignored, no printers, exact-edge equality).
- Queue: idle lane never runs ahead of visible work; one idle job at a
  time; restart after a panic doesn't loop on the crashed target.
- Integration: a library is fully measured with nothing on screen; a changed
  file is measured again; a broken file isn't retried; a scan running pauses
  the pass; the migration backfills STL fit sizes and clears 3MF ones.
- Bench: `bench run` shows unchanged scan times. Search p95 with a fits
  filter at 100k stays within budget.

## 6. Left to the builder
- Exact batch size, idle detection details, and how the pause hooks into
  scan/backup state.
- How to get per-object bounds out of the 3MF reader (new
  `printdex_mesh` function, or bounds per build item from the existing
  load) without a second parse.
- Chip and tooltip wording within the existing tone. Badge colour comes from
  the theme's warning colour.
- Preset volumes for the newer Bambu models, from maker sources (link them
  in the TOML `source`).

## 7. Calls Claude made (for Max to check)
- Each part is checked on its own, never as a full plate (§2, §5.1).
- Fits on any of the six axis-aligned sides (§5.1).
- 3MF measured per object, to avoid false "Too big" (§5.1).
- "Too big" on cards only when no part fits **any** of your printers. The
  per-printer detail lives on the model page (§5.5, §5.6).
- "Partly fits" chip shown on cards only while the fits filter is active,
  to keep the grid quiet (§5.6).
- One idle measuring job at a time, local libraries first, pausing during
  scans and backups (§5.4).
- A Settings switch for background measuring, on by default (§5.4).
- No fit warnings in Log a print or the queue for now (§2).
- An older Printdex syncing a printer row never wipes its volume (§5.2).
