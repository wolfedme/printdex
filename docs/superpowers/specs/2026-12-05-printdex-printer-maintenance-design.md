# Printdex printer maintenance: design

Status: draft for Max's review (thread "Add printer maintenance reminders", 2026-12-05).

## 1. Intent

Max asked for maintenance reminders, plus recommended jobs with set intervals for each printer model. He named three problems:

1. **Forgetting** jobs, such as lubing the rods.
2. **Losing track** of when a job was last done.
3. **Not knowing what's due**, especially as more printing gets done.

Printdex already knows how much each printer has printed, because every logged print names a printer. So it can say which jobs a printer needs and when they come due, mostly from what you print, with no extra bookkeeping. Everything lives on a new **Printers** page, an overview of your devices.

Reminders and tracking only. Printdex never talks to a printer (printer control is never in scope).

## 2. Decided by Max

- **Pains (2026-12-05):** forgetting, losing track, and general guidance on what to do and when, **especially based on how much printing has been done**.
- **Where (2026-12-05):** a device overview page (the Printers page).
- **Counting usage (2026-12-05, approach A, §4):** print hours come from the print log. Gaps are filled from the slicer's time estimate or the model's last print, then from the printer's typical print length. You can correct the total from the printer's own hour counter.
- **Due rules and presets (2026-12-05, Claude's recommendations, which Max accepted):** a job is due by print hours, by days, or whichever comes first. Printdex ships editable starting lists for common printer models.
- **Questions (2026-12-05):** Max wants every question as a choice he can pick.
- **Filament-used trigger** (pending, recommended yes): a job can also be due after N kg of filament (§6).
- **How it speaks up** (pending, recommended "badge plus a toast"): see §9.
- Inherited: local-first, no server, GPL-compatible deps, no `unsafe`, async engine, model files never modified.

## 3. Goals, non-goals, anti-goals

**Goals**
- One page that shows every printer, how much it has printed, and what's due, coming due soon, or fine.
- Ticking a job off takes one click (with an optional note and date). The history says when each job was last done.
- A new printer starts with a sensible list of jobs for its model, which you can then edit.
- Usage counts itself from Log a print. Durations get prefilled so the count stays honest.
- Works offline, and syncs and backs up with everything else.

**Non-goals**
- Reading hours or state from the printer (Moonraker, OctoPrint, Bambu MQTT, PrusaLink). That is too close to printer control.
- Spare-parts inventory and ordering (nozzles, belts).
- Tracking AMS/MMU units or enclosures as separate devices (a follow-up issue, §13).
- A community or online preset database. Presets ship inside the app.

**Anti-goals (a failure even if it works)**
- Nagging: repeated popups, OS notifications, or reminders for jobs the user removed.
- Making Log a print slower or forcing a printer choice. Both stay optional.
- An hours figure that looks exact when it is estimated.
- Presets that claim maker authority without a source.

## 4. Approaches (usage counting)

| Approach | Trade-offs | Verdict |
|---|---|---|
| **A. Print-log hours, gaps filled, counter correction.** Durations prefilled from the slicer estimate or the model's last print. Missing durations count as the printer's typical print. An optional reading from the printer's hour counter resets the total. | Automatic, and stays accurate with an occasional correction. Needs duration prefill work in Log a print. | **Chosen by Max.** |
| B. Printer hour counter only. | Exact, but relies on remembering to read the counter, which is the pain itself. Not every printer shows hours. | Dropped. |
| C. Count prints, not hours. | No durations needed, but a 20-minute and a 30-hour print weigh the same. | Dropped. |

## 5. Concepts

- **Printer**: a device you own. Fields: name (as typed in Log a print, e.g. "MK4"), model (preset key such as `prusa-mk4`, or none/generic), notes, added date, archived.
  - **Matching prints to printers** *(Claude's call)*: an attempt belongs to the printer whose name matches its `settings.printer` text, trimmed and case-insensitive. No new attempt column is needed, sidecars and sync keep working unchanged, and old prints count at once. Renaming a printer offers to rewrite the name in past prints too (default yes); that edit goes through the normal attempt update path, so sidecars are rewritten (marked pending) and sync carries it. Printer names must be unique, ignoring case.
  - **Printers seen in the log but not added** are listed at the top of the page ("3 prints on 'Ender' — add it?"). This is the main way into the feature.
- **Job** (maintenance task): belongs to one printer. Fields: title ("Lubricate X rail"), how-to text (short, plain), source link (maker guide URL), triggers (§6), kind `scheduled | as_needed`, position, preset key (for "reset to maker's list"), archived.
  - `as_needed` jobs ("Oil idler pulleys if they squeak") have no schedule. They appear in a quiet "When needed" list with their last-done date, and are never due.
- **Done record**: job, `at` (physical time, defaults to now, editable), optional note.
- **Counter reading**: printer, `at`, hours shown on the printer. Optional.

## 6. Usage and due rules

**Printer usage at time t** (derived, never stored as truth):
- **Hours**: the latest counter reading at or before t (else 0 at the added date), plus the hours of every attempt on this printer whose `printed_at` is after that reading and at or before t. This is the same "reading plus events after it" rule as spool weigh-ins (filament design §5).
- **Attempt hours** = `duration_min / 60` when set. Otherwise it's an **estimate**: the median duration of this printer's attempts that have one, or 2 h if none do *(Claude's call)*. A total that includes estimated attempts is shown with "≈" and a count ("≈ 412 h, 6 prints estimated").
- **Filament used** (if Max picks the filament trigger): the sum of spool `used` events for the attempt, else the model's sliced 3MF grams (already parsed for the drawer), else nothing (counted as unknown, shown the same way).
- Failed prints count too. The printer still moved. A failed attempt with a duration uses it.

**A job is due** when any trigger set on it is reached since its last done record (or since the printer's added date when never done):
- `every_hours`: usage hours since then ≥ N.
- `every_days`: calendar days since then ≥ N.
- `every_grams`: filament since then ≥ N (if picked).

**Progress** = the largest fraction over the job's triggers. States *(Claude's call)*:
- **Due**: ≥ 100 %.
- **Soon**: ≥ 85 %, or under 3 days left on a days trigger.
- **OK**: everything else.
- Sorted by progress. The "left" line names the nearest trigger ("in ~18 print hours", "in 4 days").

**When adding a printer**, its jobs start counting from the added date (as if freshly maintained) *(Claude's call)*. The add form has "Last maintained: today / I don't know (count all logged prints)". The second choice backdates every job's start to the printer's first logged print.

## 7. Logging a print (duration prefill)

The duration field in Log a print is prefilled when it is empty, in this order:
1. The **slicer's time estimate** from the model's files: a Bambu/Orca 3MF's `Metadata/slice_info.config` plate `prediction` (seconds, summed across plates), or a `.gcode`/`.bgcode`'s `estimated printing time` comment/metadata (PrusaSlicer, Orca, Cura `;TIME:`). It is parsed with the existing readers, buffered reads only, and cached the same way as 3MF grams.
2. The **last attempt of this model** that had a duration.
3. Otherwise left empty.

A prefilled value is shown as such ("from slicer estimate") and stays editable. The printer field picks from the added printers first, then names seen in the log, and free text still works.

## 8. Presets

- Shipped as data files in the core crate (`presets/maintenance/<key>.toml`), compiled in with `include_str!`. Each file has the model name, maker, aliases for matching, and jobs (title, how-to, triggers, kind, source URL). Every job has a **source URL** to the maker's maintenance guide. Where the maker gives no interval, the job is `as_needed` or the interval is marked as Printdex's suggestion.
- **Initial set** *(Claude's call, the builder researches each from the maker's own pages)*: Prusa MK4/MK4S, MK3.5/MK3S+, Core One, Mini+; Bambu Lab X1/X1C, P1P/P1S, A1, A1 mini; Creality Ender-3 V3 (KE/SE), K1/K1C; Voron 2.4 / Trident; a **Generic FDM** list (clean bed, clean nozzle, check belts, lube motion, tighten frame screws, check wiring).
  - Sources: [Prusa Core One](https://help.prusa3d.com/article/regular-printer-maintenance-core-one_829710) (most checks every 200 print hours, linear rail lube every 3–6 months, connectors every 600–800 h); [Bambu X1](https://wiki.bambulab.com/x1/maintenance/basic-maintenance) and [P1](https://wiki.bambulab.com/en/p1/maintenance/p1p-maintenance) (monthly and quarterly jobs, cutter every 3–5 rolls, fans weekly); [Creality K1C](https://wiki.creality.com/en/k1-flagship-series/k1c/maintenance-tips).
- Adding a printer **copies** the model's jobs into the user's own list. After that they are plain user data: edit, remove, add, reorder. "Reset to maker's list" re-adds missing jobs and restores edited intervals (it asks first). An app update with new preset content never changes existing printers silently. It shows a quiet "maker's list updated — review" note on that printer.
- The model picker searches by name and alias. "Other / generic" uses the Generic list. "None" starts empty.

## 9. UI

- **Sidebar**: a "Printers" entry next to Filament, with a count badge of due jobs (none when 0).
- **Printers page**: one card per printer, showing the name, model, usage ("412 h · 3.1 kg since added", "≈" when estimated), the due and soon jobs with a progress bar and a **Done** button, and a "N jobs OK" line. Unadded printer names from the log sit at the top. An empty state explains the feature and offers "Add printer".
- **Printer detail**: all jobs grouped Due / Soon / OK / When needed. Each job shows its how-to, source link, last done, and Done (date + note) and Edit. It also has the history of done records and counter readings (removable, with undo), "Enter hour counter", printer settings (rename, model, archive), and "Reset to maker's list".
- **Done** marks the job done now, and a toast offers Undo. Shift-click (or the menu) opens date + note.
- **Speaking up** (pending, recommended badge plus a toast): the sidebar badge, plus one toast per job when it **becomes** due, either after Log a print pushes it over or at launch. It is never repeated for the same due period. No OS notifications. "Already announced" is a per-job `notified_for` marker (the done record or start time it was announced against), stored locally and not synced, so each machine announces once.
- **Layout**: 2–3 mockups (Frosted print, current theme system) go to Max to pick before the page is built, as with the filament drawer.
- Keyboard: the page is reachable from the command list and sidebar, Done works on focused rows, and Esc closes popovers.

## 10. Storage, sync, backup

- A new migration (next free number; the print queue PR #223 takes 0015) adds `printers`, `maintenance_jobs`, `maintenance_done` and `printer_counter_readings`. Ids are UUID v7 BLOBs, times are unix ms, and a tombstone table plus triggers work the same way as `drawer_tombstones`. These are install-wide, not per library.
- **Sync**: all four tables sync as install-wide data, like the drawer (`sync/state.rs`), last writer wins per field. Done records and counter readings are append-style rows, so two machines ticking off the same job offline just give two history rows. Due state is derived, so it converges.
- **Backup**: covered by the existing data backup (`VACUUM INTO`).
- Sidecars: no new fields. Printers are not per model.
- Archived printers keep their history and stay matched to their prints, but are hidden from the page, the badge and the Log a print picker.

## 11. Engine shape

- A `printdex-core::maintenance` module holds pure types and the due computation (`usage_at`, `job_status`), and is unit-tested without a DB.
- A `printdex-core::maintenance_api` module on `Engine` provides `printers()`, `add_printer`, `update_printer`, `rename_printer(rewrite_attempts)`, `archive_printer`, `jobs(printer)`, `add_job`, `update_job`, `remove_job`, `mark_done`, `undo_done`, `add_counter_reading`, `remove_counter_reading`, `reset_to_preset`, `unadded_printer_names()`, `due_summary()` (for the badge and toasts) and `duration_estimate(model)` (for Log a print).
- `presets` holds the parsed `include_str!` TOML, validated in a unit test (every job has a title, at least one trigger or `as_needed`, and a source URL).
- CLI *(Claude's call)*: `printdex printers` lists printers and due jobs, which helps scripting and tests.

## 12. Testing

- Unit: usage with counter readings and attempts before and after, estimate fallback and the "≈" flag, every trigger kind and the any-of rule, Soon thresholds, name matching (case, whitespace), all preset files parse.
- Integration (`tests/it/`): add a printer from a log name, log prints and see a job become due, mark done and undo, rename with attempt rewrite, sync two installs (done on both offline, then merged), and duration prefill from a Bambu 3MF and from G-code.
- App: screenshots for the PR (page dark and light, printer detail, toast, Log a print prefill).

## 13. Follow-up issues (not in this build)

- AMS/MMU, enclosures and dryers as their own devices with jobs.
- Spare-parts stock (nozzles, belts) tied to jobs.
- Import of preset lists shared by others (file-based).

## 14. Left to the builder

- The exact job lists and intervals per preset, from the maker sources (§8), each with a source link.
- G-code/bgcode time-estimate parsing details per slicer.
- Exact copy, icons and motion (within DESIGN.md), and the layout after Max picks a mockup.
