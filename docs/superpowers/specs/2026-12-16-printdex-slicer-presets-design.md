# Slicer presets: never lose them — design

Issue: #279 · Thread: "Organise and back up slicer profiles" · 2026-12-16

## 1. Intent

Max asked for a feature to "organise & back up print profiles / presets from e.g. Bambu Studio". When asked what it should mainly solve, he picked **never losing them**, over tidying them, linking them to prints, or moving them between slicers.

Slicer presets (printer, filament and process) hold hours of tuning, and people lose them all the time:

- macOS asks whether to delete the slicer's config folder on uninstall, and that folder holds every user preset.
- OrcaSlicer 2.4 moved from Bambu Cloud to OrcaCloud. Presets stayed behind in the old account folder and looked gone ([Orca wiki](https://www.orcaslicer.com/wiki/user_profiles/user_profiles)).
- Bambu Studio and OrcaSlicer cloud syncs sometimes delete each other's presets ([forum](https://forum.bambulab.com/t/orca-filament-presets-deleted-by-studio-sync/181271)), and updates have made presets disappear ([forum](https://forum.bambulab.com/t/why-do-my-presets-keep-disappearing-on-updates/215680)).
- Switching cloud accounts switches the folder the slicer reads from.

Printdex is local-first and already watches folders and makes backups, so it is well placed to keep a safety net under the slicer.

## 2. Decided by Max

- Main goal: **never lose presets** (2026-12-16, card).
- Approach **B**: Printdex keeps a **local history of every version of every preset**, and the existing **data backup carries that history** offsite (2026-12-16, card). The alternatives he turned down: presets only in data backups (A), and a separate preset backup job (C).
- Slicers: **Bambu Studio and OrcaSlicer** for now. This matches the slicer scope of #272, and both use the same preset format.
- Standing rules: no `unsafe`, feature PRs into `dev`, screenshots on PRs, questions to Max as option cards.

## 3. Goals, non-goals, anti-goals

**Goals**
- Every user preset that a supported slicer has on this computer is captured within seconds of a change, without any setup.
- Any captured version of any preset can be brought back into the slicer: one preset, or every preset deleted in one go.
- Mass deletion (a sync wipe or an account switch) is noticed and offered for restore right away.
- The history is part of Printdex's data, so a data backup and a full restore on a new computer bring it back.
- A simple **Presets** page lists the presets so you can find the one to restore. Organising stays light.

**Non-goals (this build)**
- Editing presets, or copying them between Bambu Studio and OrcaSlicer or between printers.
- Linking presets to recipes or the print log (a possible follow-up).
- Tags, folders, duplicate finding, or a full settings diff browser.
- System (vendor) presets and settings embedded in project 3MFs.
- PrusaSlicer, Cura and other slicers.
- Syncing preset history through two-way sync. Each computer keeps its own history. A full data restore moves it.

**Anti-goals (failure even if it works)**
- Printdex damaging or rewriting presets on its own. It only **reads** the slicer folders, except when the user clicks Restore.
- A restore that the slicer silently overwrites or that its cloud sync deletes again.
- Noticeable cost: no CPU or disk churn while idle, and no slower app start.
- Nagging: one toast per mass-deletion event, never per file.

## 4. Approaches

| | How | Trade-off |
|---|---|---|
| A | Add the slicer preset folders to the data snapshot | Least code, but needs a backup target, and only sees what existed at the last backup, so a wipe between daily backups loses the newest work. |
| **B (chosen)** | Watch the preset folders and store every version in Printdex's data folder. Data backups carry it. | Catches wipes the moment they happen and works without a backup target. Costs a watcher and a small store, and the history takes a few MB. |
| C | A separate preset backup job with its own schedule and snapshots | Flexible, but adds another schedule to manage and has A's gap between runs. |

## 5. Where presets live

Each slicer has a config folder. User presets are under `user/<account>/` in that folder:

| OS | Bambu Studio | OrcaSlicer |
|---|---|---|
| Linux | `~/.config/BambuStudio` | `~/.config/OrcaSlicer` |
| Linux Flatpak | `~/.var/app/com.bambulab.BambuStudio/config/BambuStudio` | `~/.var/app/com.orcaslicer.OrcaSlicer/config/OrcaSlicer` (also the older `io.github.softfever.OrcaSlicer`) |
| macOS | `~/Library/Application Support/BambuStudio` | `~/Library/Application Support/OrcaSlicer` |
| Windows | `%APPDATA%\BambuStudio` | `%APPDATA%\OrcaSlicer` |

- `<account>` is `default` when the user is not signed in, a numeric Bambu Cloud user id, or (Orca 2.4 and later) an OrcaCloud UUID. **Every account folder is captured**, including stale ones. That is exactly where "lost" presets hide.
- Inside each account folder: `machine/`, `filament/` and `process/`, each holding `<name>.json` (the preset) and usually `<name>.info` (sync bookkeeping: setting id, base id, user id, sync state, update time). Bambu Studio may have subfolders such as `filament/base/`. The capture walks each type folder recursively and keeps relative paths.
- The preset JSON gives `name`, `inherits` (the system preset it is based on, if any), `from` and the changed keys. Printdex reads `name`, `inherits` and the type for display. Everything else is stored as opaque bytes.
- Users can add **extra config folders** in Settings (portable installs, other locations). A folder counts as a slicer config folder if it has a `user/` subfolder.

*Left to the builder:* confirm the Flatpak ids and the folder names on all three OSes against current releases, and check whether Bambu Studio has other user preset subfolders.

## 6. Capture

- **Store**: content-addressed blobs in `<data dir>/presets/blobs/<xxh3-128 hex>` (plain files, written to a temp name and renamed). Identical content is stored once.
- **Database** (one new migration, the next free number at build time; other open PRs take 0019 and maybe 0020):
  - `preset_roots`: `id`, `slicer` (`bambu_studio` | `orca_slicer`), `path`, `added_by` (`detected` | `user`), `enabled`.
  - `presets`: `id` (UUID v7), `root`, `account` (folder name), `kind` (`machine` | `filament` | `process`), `rel_path` (inside the kind folder, without the extension), `name`, `inherits`, `first_seen`, `last_seen`, `deleted_at` (null while present).
  - `preset_versions`: `preset`, `seen_at`, `json_hash`, `info_hash` (nullable), `json_size`, `source` (`capture` | `restore`).
  - A preset is identified by (root, account, kind, rel_path). A rename in the slicer shows up as one deleted preset and one new one. That is fine for restore. *(Claude's call: matching renames by content isn't worth the complexity.)*
- **When**: a full pass at engine start and every 15 minutes, plus a `notify` watcher on each enabled `user/` folder with 2 s debounce. Each pass hashes only files whose size or mtime changed since the last pass. A new version is recorded only when the JSON or `.info` bytes changed. A file missing in a pass marks the preset deleted (`deleted_at`), and the history stays.
- **A root that disappears** *(Claude's call)*: if a whole config folder or its `user/` folder is gone, its presets are **not** marked deleted. The root gets a "folder gone" state instead. For a detected root (most likely an uninstall, or macOS deleting the folder) the app shows one attention toast, "Bambu Studio's presets folder is gone · Restore", and the Presets page shows the root's presets as restorable. For a user-added root (often an unplugged drive) it shows a quiet "offline" label and no toast. The watcher drops the root and the 15-minute pass checks again. When the folder comes back, files that are still missing are then marked deleted as usual.
- **Partial writes**: a JSON file that doesn't parse is skipped for this pass and retried on the next. Slicers write in place. This keeps half-written files out of the history.
- **Limits**: preset files over 4 MB are skipped with a log line (real presets are a few KB). The walk follows no symlinks.
- **Retention** *(Claude's call)*: keep everything, since presets are tiny. If one preset passes 200 versions, keep its first version, the newest 50, and one per day before that. Blobs no version points to are removed after each thinning.
- **Where it runs**: a `printdex-core::presets` module with a pure part (paths, parsing, diff, retention, mass-deletion rule, unit-tested without disk) and a `presets_api` on `Engine`. It runs on the blocking pool, like scans. The app starts it at boot, like the monitor.

## 7. Spotting mass deletion

- When one pass (or one debounce window) marks **3 or more presets** of one root and account as deleted, the engine raises a `PresetsDeleted { root, account, count }` event. *(Claude's call: 3 avoids toasts for normal single deletes.)*
- When a slicer starts using a **new account folder** while an older one still has presets that the new one lacks, the engine raises `PresetsLeftBehind { root, from_account, to_account, count }`. This catches the Orca 2.4 and sign-in or sign-out cases. The "active" account is the one whose folder changed most recently.
- The app shows one toast per event, such as "12 Bambu Studio presets were deleted · Restore". Restore opens the Presets page filtered to them. No OS notifications.
- **Unhandled events** *(Claude's call)*: events are stored in a small `preset_alerts` table (kind, root, accounts, preset ids, raised_at, closed_at) in the same migration, so they survive a restart. The sidebar dot shows while any alert is open. An alert closes when all of its presets have been restored or reappear, or when the user clicks "Dismiss" on the alert banner at the top of the Presets page. Dismissing the toast alone does not close it.

## 8. Restoring

- **Restore a version** of one preset: it writes that version's JSON (and `.info`, see below) back to its original path in its account folder. If the file exists, its current content is captured first, so a restore can always be undone through the history.
- **Restore deleted**: restores the newest version of every selected deleted preset (the mass-deletion toast preselects that batch).
- **Into another account**: for "left behind" presets, the user can restore into the currently active account folder instead of the original one. *(Claude's call)*: the same `.info` rules apply, with the user id of the target account taken from that account's existing `.info` files. If the target account has none, or the rules can't be made reliable, it uses the no-`.info` fallback below. The manual test covers one signed-in account per slicer, not every pair.
- **The slicer must be closed.** Both slicers keep presets in memory and write them back, so a restore while they run may be overwritten. Printdex checks the process list (`sysinfo`, already a dependency) for the slicer's process names. If the slicer is running, Restore is disabled with "Close Bambu Studio to restore". *(Left to the builder: the process names per OS.)*
- **Cloud sync**: a restored preset must survive the slicer's next cloud sync, and not be deleted again because the cloud says it was deleted. The `.info` file controls this. The builder must find out from the Bambu Studio and OrcaSlicer source (`PresetBundle` / `PresetCollection` sync code) how the `.info` of a restored preset must look to count as a **new local preset to upload**. Most likely: keep the JSON, and write an `.info` with the cloud setting id cleared and the sync state set to "create". This must be **tested by hand** against a real signed-in slicer before release. If it can't be made reliable, the fallback is to restore under a new name, such as "<name> (restored)", with no `.info`.
- After a restore, a toast confirms and offers **Undo**. Undo puts back the version captured just before. For a preset that didn't exist before the restore, Undo moves the file Printdex wrote to the **OS trash** (the `trash` crate that file actions already use), and only if its content is still what Printdex wrote.
- All writes are temp-file plus rename in the same folder. Printdex never deletes a preset it didn't write. The only removal is that Undo, and it goes through the trash.

## 9. Backup and data restore

- The `presets/` folder joins the data snapshot (`backup/data.rs` `stage_files`, like `photos/`), and the tables travel in the database copy. No new backup settings.
- A full data restore on a new computer brings the history back. The Presets page then shows presets that aren't in the slicer folder as deleted, and "Restore deleted" puts them all back. This is the "new computer" story.
- **Matching old history to new folders** *(Claude's call)*: a root has a stable id and is matched by **slicer** as well as by path. When Printdex starts and a root's path doesn't exist on this computer, but a detected root of the same slicer does (another home folder or OS, native instead of Flatpak), the old root is **re-pointed** to the detected one. Its history moves over, and its presets show as deleted, ready for "Restore deleted". Account folders are matched by name. A preset whose account folder doesn't exist here is restored into the slicer's **active account** (see §7), with the cross-account `.info` rules in §8. If more than one detected root of the slicer could match, Settings › Presets asks which one to use, and nothing is re-pointed until the user answers.
- Privacy note for the doc and Settings copy: machine presets can hold printer host API keys (`printhost_apikey`). They go into backups like everything else. The Settings copy suggests turning on backup encryption.

## 10. UI

- **Sidebar**: a "Presets" entry in the group with Printers and Filament. A small attention dot appears while a mass-deletion event is unhandled.
- **Presets page**: a list grouped by slicer, then account (labelled "Not signed in", "Bambu Cloud account", "OrcaCloud account", or the folder name), then type. Each row shows the name, "based on <inherits>" in muted text, when it last changed, and the number of versions. Filters: slicer, type, **Present / Deleted**, and a search box over names. The empty state explains what is watched and links to Settings.
- **Preset detail** (a side panel): a version timeline (time, source capture or restore). Each version shows a short **change list against the previous version** (keys added, removed or changed, with old and new values, capped at 20 lines) so you can tell versions apart. Buttons: Restore this version, Reveal in folder.
- **Settings › Presets**: an on/off switch (on by default), the detected config folders with their slicer and preset count, "Add folder…", "History uses N MB", and the API key and encryption note.
- **Layout**: 2–3 mockups (Frosted print, current theme system) go to Max to pick before the page is built, as with the filament drawer and printers.
- Keyboard: the page is reachable from the command list, arrows move through rows, Enter opens detail, and Esc closes it.

## 11. Testing

- Unit: path detection per OS (with a fake home), preset JSON parsing (name, inherits, broken JSON), the change list, retention thinning, the mass-deletion and left-behind rules.
- Integration (`tests/it/presets.rs`) with temp folders laid out like both slicers: first capture, an edit makes a version, an identical rewrite doesn't, a delete keeps history, mass delete raises the event, an account switch raises left-behind, restore a version (current content captured first), restore deleted, restore blocked while a fake "slicer running" probe says yes, data backup and full restore bring the history back.
- Manual before release: a signed-in Bambu Studio and OrcaSlicer on Linux. Delete presets, restore them, restart the slicer, wait for a cloud sync, and check the presets stay.
- App: screenshots for the PR (page dark and light, detail with change list, mass-deletion toast, Settings).

## 12. Follow-ups (not in this build)

- Link a recipe to the preset it used. This fits with slicer prefill (#272), which reads the preset names from sliced files.
- Copy a preset between Bambu Studio and OrcaSlicer.
- PrusaSlicer (`.ini` bundles) and Cura.
- Import and export of Bambu `.bbscfg` / `.bbsflmt` bundles.

## 13. Left to the builder

- The `.info` rules for a restored preset to survive cloud sync (§8), checked against the slicer source and by hand.
- Slicer process names per OS. Flatpak ids and other paths (§5).
- Exact copy, icons and motion (within DESIGN.md), and the layout after Max picks a mockup.
