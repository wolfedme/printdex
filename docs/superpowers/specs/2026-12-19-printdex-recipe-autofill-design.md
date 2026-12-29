# Printdex recipe autofill: design

Status: for Max's review (thread "Automate filling in print recipes", 2026-12-19). Issue #295.

## Intent

Writing a model's recipe by hand is tedious (Max). Most of it is already known to Printdex: the model's sliced 3MF/G-code files hold the planned settings, and a successful print in the log holds settings that are proven to work. The recipe should fill itself from those, so typing is left for what no file knows: orientation, where supports go, notes, and which fields must match.

## Decided by Max (2026-12-19, decision cards)

- **Sources: both the sliced file and successful prints.** (Other options were sliced file only, prints only, or slicer presets.)
- **A sliced file never saves a recipe on its own.** The empty recipe card previews it, with one click to use it. Reason: a sliced file says what was planned, a successful print says what worked.

## Goals

1. **Empty recipe card offers the sliced file.** A model with no recipe but with a sliced file shows, in its recipe card, the settings read from the newest sliced file (same pick as Log a print: newest file, default plate), "from Benchy.gcode.3mf", and a **Use as recipe** button. Pressing it saves the recipe. If the read fails or finds nothing, the card stays as it is today.
2. **First success becomes the recipe.** Log a print shows a **Save as recipe** tick when the model has no recipe settings yet. It is on by default for outcome Success, hidden for Failed/Partial. Saving the log with it ticked also saves the attempt's settings as the recipe, like today's "Save as recipe" on an attempt (keeps `from_attempt`).
3. **Recipe editor: Fill from sliced file.** The editor gets a button that opens the same sliced-file choice as Log a print (model's files, Choose file, drop). It fills only **empty** fields of the whole-model settings, and marks them "from slicer" like the log form does.

## Non-goals

- Updating an existing recipe automatically from later prints. "Save as recipe" on the newest success stays the way to replace one.
- Per-part settings from a sliced file (a plate isn't a part).
- Slicer presets as a source.
- New slicers beyond Bambu Studio and OrcaSlicer (prefill's reader is reused as is).

## Anti-goals

- Overwriting anything the user typed, or an existing recipe, without them pressing something.
- Extra file reads during scans or while scrolling the grid: the sliced file is read only when a model page with an empty recipe opens, and cached the way Log a print already caches it.

## Approaches

- **A. Reuse the prefill reader in the app (chosen, Claude's call).** `Engine::sliced_sources` + `read_sliced` already list and read a model's sliced files with a cache. The recipe card and editor call them; the log form's "save as recipe" is one more engine call after `log_attempt`. No migration, no new reader.
- B. Store a "suggested recipe" per model in the database at scan time. Rejected: reads every sliced file on scans (the NAS cost prefill approach A avoided), and adds sync/sidecar state for something that isn't user data until accepted.
- C. Engine-side "auto recipe" rule that saves on every successful log. Rejected: Max wants a visible choice, so the tick lives in the form.

## Details (Claude's calls)

- "No recipe yet" means the recipe's whole-model settings are empty. Notes, required fields, part overrides and filament already on a recipe are kept; only settings are filled.
- Use as recipe / the tick write through `set_recipe` with the existing recipe merged, so sync and sidecars work as they do today. Undo is the existing recipe editor (and Clear).
- Mapping from sliced settings to recipe settings is the one Log a print uses (layer, nozzle, temps, infill, walls, supports, adhesion, printer, material, filament text).
- The log form's tick: when the model has a recipe already, it isn't shown. Saving the log with the tick also sets `recipe.filament` when the attempt used exactly one drawer spool.
- Strings: "Use as recipe", "Save as recipe" (tick), "Fill from sliced file", "From { $file }".

## Testing

- Engine: saving a log with the tick sets the recipe only when it had no settings; keeps existing notes.
- App: log form tick default per outcome and recipe state; editor fill leaves typed fields alone; card preview from a fixture `.gcode.3mf`.
- Screenshots of the card preview, the tick and the editor button for the PR.
