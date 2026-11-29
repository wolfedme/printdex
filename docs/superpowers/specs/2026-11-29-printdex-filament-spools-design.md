# Printdex filament spools: design

Status: draft for Max's review (thread "Design filament spool tracking", 2026-11-26 to 2026-11-29).

## 1. Intent

Max wants Printdex to keep an honest picture of the filament drawer, in the spirit of Spoolman: **which spools are on hand, roughly how much is left on each, and when it is time to reorder.** It should cost nothing day to day: logging a print already happens in Printdex, so that is where usage comes from, and a quick weigh-in fixes any drift.

## 2. Decided by Max

- **How "remaining" stays correct (2026-11-26):** both. Logged prints count a spool down; a weigh-in resets it to the real number.
- **Last dried (2026-11-26):** each spool has a "last dried" date.
- **Reorder (2026-11-26):** a **stock rule per filament product** (not per spool), with a **threshold the user sets**. The whole warning is **opt-in**: no rule, no warning.
- **Approach (2026-11-29):** built into Printdex (approach 1, §4).
- **Later idea, not in this design:** reorder links, possibly affiliate.
- Inherited: local-first, no server, GPL-compatible deps, no `unsafe`, async engine, model files never modified, printer control is never in scope.

## 3. Goals, non-goals, anti-goals

**Goals**
- See every spool on hand with material, brand, colour, grams left, last dried, in one place.
- Pick the spool(s) when logging a print; grams come off automatically, prefilled from the 3MF when it says.
- Weigh a spool in a few seconds and have the estimate snap to the truth.
- Opt-in stock rules that say clearly which filaments to reorder.
- Works offline, syncs and backs up with everything else.

**Non-goals (this design)**
- Usage from the printer (Klipper/Moonraker, OctoPrint, Bambu MQTT, AMS RFID). Close to printer control, which Max ruled out.
- Reorder links / affiliate, prices, cost per print.
- Printable labels or QR codes, a community filament product database.
- Importing from Spoolman (a follow-up issue, §12).
- Tracking metres, or diameters other than as a plain field.

**Anti-goals (failure even if it works)**
- Making "Log a print" slower or demanding a spool: it stays optional.
- Nagging: any warning without a rule the user turned on; OS notifications.
- A "remaining" number that can only be fixed by editing history.
- Needing a server or account.

## 4. Approaches

| Approach | Trade-offs | Verdict |
|---|---|---|
| **1. Built into Printdex.** Filaments, spools and a short event history in the local SQLite DB; spool picker in Log a print; new Filament page. | Most to build. Local, offline, one app, rides existing sync and backup. | **Chosen by Max.** |
| 2. Same, plus a one-time Spoolman import. | Only useful if users already run Spoolman. | Later issue. |
| 3. Printdex as a front-end to a Spoolman server. | Less to build, but needs a server (the Manyfold problem) and pulls toward printer integration. | Dropped. |

## 5. Concepts

- **Filament**: a product you can buy again, e.g. "Prusament PETG Galaxy Black". Fields: brand, name (colour name), material (the existing `Material` enum incl. `Other`), colour hex (optional, for the swatch), diameter (default 1.75 mm), default net grams per spool (default 1000), default empty-spool weight (tare, optional), notes, stock rule (§7), archived.
- **Spool**: one physical spool of a filament. Fields: short **spool number** (#12, per install, never reused, to write on the spool; *Claude's call*), net grams when new (copied from filament, editable), tare (copied, editable), location (free text such as "drawer", "dry box", optional; *Claude's call*), added date, opened (yes/no, set by first use or by hand), last dried, used up (archived) date.
- **Spool event**: what happened to a spool, in time order:
  - `weigh_in { remaining_g }` (entered either as gross scale weight, minus tare, or as remaining directly),
  - `used { grams, attempt_id }` from a logged print,
  - `adjust { grams, note }` (manual "I used ~50 g without logging"),
  - `dried`.
- **Remaining** is derived, never stored as truth: latest `weigh_in` (or net grams when new if none) minus all `used`/`adjust` after it, floored at 0. Because it is derived, a weigh-in fixes drift without rewriting history, and two machines weighing offline converge (the later weigh-in wins by time).
- **Event time** *(Claude's call)*: every event has a physical time `at`, and "after" means later `at`, never when it was logged or synced.
  - `used`: `at` = the attempt's `printed_at`. A print logged late whose `printed_at` is before a weigh-in is already in the scale reading and is not subtracted again. Changing the attempt's `printed_at` moves the event.
  - `weigh_in`, `adjust`, `dried`: `at` defaults to now and can be set in the popover (e.g. "weighed yesterday").
  - Ties (same `at`): a weigh-in counts as after a use at the same instant.
- **Identity of `used` events** *(Claude's call)*: one row per (attempt, spool), id derived from both. Editing grams updates that row in place (field-level last-writer-wins in sync like other fields); removing the row or deleting the attempt tombstones it. `weigh_in`/`adjust`/`dried` are create + tombstone, with editable `at` and value as fields.

## 6. Logging a print

- The Log a print form gets a **Filament** section: zero or more rows of (spool, grams). Zero rows is fine and is today's behaviour.
- **Prefill**: when the printed part is a 3MF with sliced plate info (Bambu/Orca `Metadata/slice_info.config` has `used_g` per filament), Printdex offers one row per filament used with its grams, and pre-picks a spool whose filament matches material + colour hex (else the spool used last with that material, else empty). Prusa/Cura or STL: grams are typed. *(Claude's call: the 3MF reader gains a function returning per-filament `{type, color, used_g}` for the first plate, or the sum over plates when the user logged the whole model.)*
- If the model's recipe names a filament (§9), that filament's most-recent open spool is pre-picked.
- **Failed prints**: grams still come off (filament was used); the form keeps the prefill so a half-way failure can be edited down.
- **Heads-up before printing**: if a picked spool's remaining is less than the grams, the row shows "needs 180 g, about 120 g left" in the warning colour. Not blocking. *(Claude's call: this is the "don't run out mid-print" help, shown regardless of stock rules because it's about this print, not reordering.)*
- Editing an attempt's rows updates its `used` events; deleting the attempt removes them.
- The existing free-text `settings.filament` stays; when a spool row is picked it fills with the filament's display name so sidecars and search keep working without spool ids.

## 7. Stock rules (reorder)

- Per filament, off by default. Two kinds (*Claude's call*, covering "under X grams" and "keep one spare"):
  - **Grams**: warn when total remaining across its non-archived spools is under N g.
  - **Spare spools**: warn when fewer than N unopened spools are on hand.
- A filament that breaks its rule is **Low**. Low filaments show:
  - a count on the sidebar entry ("Filament · 2"),
  - a "Low stock" section at the top of the Filament page, each with "+ Add spool" for when the order arrives.
- No OS notifications, no toasts at startup.

## 8. UI

New `Screen::Filament`, entered from a sidebar entry above Settings (icon: spool).

```
Filament                                        [+ Filament] [+ Spool]
Low stock
  PLA  Bambu Basic White      180 g left · rule: under 300 g   [+ Add spool]

PETG  Prusament Galaxy Black ● 2 spools · 1,640 g
   #12  ████████░░  640 g   dried 3 d ago   drawer    [Weigh] [Dried] [⋯]
   #15  ██████████ 1000 g   unopened                    [Weigh] [Dried] [⋯]
PLA   Bambu Basic White      ●  1 spool · 180 g    ⚠ low
   #9   ██░░░░░░░░  180 g   dried 41 d ago  AMS 2    [Weigh] [Dried] [⋯]
                                       Show used-up spools (6)
```

- Grouped by filament, sorted by material then brand; filter by material chip and a search box (brand/name/number).
- **Weigh**: small popover with one number field, toggle "scale weight / remaining", shows the result live ("1,182 g on scale − 182 g spool = 1,000 g").
- **Dried**: one click sets today; ⋯ menu offers a date.
- ⋯ menu: Edit, Adjust, History (event list with linked prints), Mark used up / Restore, Delete (only if no prints reference it; otherwise Mark used up).
- A spool reaching 0 g by estimate is not auto-archived; it shows "empty?" with a one-click Mark used up.
- Model view print log rows show the spool(s) used ("#12 Galaxy Black · 84 g").
- Uses the existing frosted design language, material ramps and colour swatch from the colour hex. Light and dark.

## 9. Recipes

A recipe can optionally name a **filament** (product) besides today's material. *(Claude's call: links the "which PETG do I use for this" knowledge to the drawer, and drives the spool prefill in §6.)* Free-text recipe filament stays for sidecars.

## 10. Storage, sync, backup

- New migration with tables `filaments`, `spools`, `spool_events`, plus `spool_number_seq` alongside the existing catalogue-number counter style. UUID v7 ids. Data is **per install, not per library**.
- **Backup**: already covered (data backup is a `VACUUM INTO` of the whole DB). Restore brings the drawer back.
- **Sync**: add entities Filament (each field), Spool (each field), Spool event (each field: `at`, value, note; tombstone on delete; `used` keyed by attempt + spool, §5), Recipe filament link. Field-level last-writer-wins as in the sync design. *(Claude's call)* Drawer records are written to **every** sync space the install uses (target spaces and library spaces); merging is idempotent, so the same record arriving twice is harmless, and two machines sharing only a NAS library still share one drawer. Spool numbers: each install allocates from its own counter; on a clash after sync the later-created spool is renumbered and the user sees the new number (rare: one person, few machines).
- **Sidecars**: unchanged in format; drawer data is not written to model sidecars.

## 11. Engine shape

- `printdex-core/src/filament/` (or `db/filament.rs` + `filament.rs`): CRUD for filaments/spools, `weigh_in`, `mark_dried`, `adjust`, `remaining(spool)`, `low_stock()`, and attempt usage rows integrated into the existing attempt create/update/delete transactions.
- Events emitted via `EngineEvent` so the app refreshes the Filament page and sidebar count.
- `printdex-mesh::threemf`: per-filament usage reader (§6).
- CLI: `printdex filament list` (and `--low`) for scripting and tests. *(Claude's call, cheap.)*

## 12. Follow-up issues (not in this build)

- Import from Spoolman (its JSON/CSV export).
- Reorder links per filament (Max's affiliate idea).
- Price per spool and cost per print.
- Spool labels / QR.

## 13. Testing

- Engine: remaining computation (weigh-in after uses, uses before weigh-in ignored, floor at 0, offline weigh-ins converge), stock rules both kinds, attempt edit/delete updating usage, delete-vs-archive rule, migration on an existing DB.
- 3MF usage reader on Bambu/Orca fixtures (single and multi filament, multi plate), Prusa/STL returning none.
- Sync e2e: two installs, spool created on one, weighed on both offline, used by a print on the other; both converge.
- App: screenshots of the Filament page (dark/light, narrow), Weigh popover, Log a print with prefilled rows and the "needs more than left" warning, attached to the PR.

## 14. Left to the builder

Exact table columns and indexes, event encoding, colour matching tolerance for prefill, empty-state copy and illustration, icon, keyboard shortcuts, whether the Filament page is one PR or engine/app split (likely two PRs like earlier milestones), and the issue breakdown under a new epic.
