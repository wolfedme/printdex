# Printdex print queue — design

Issue: #220. Thread: "Add a print queue for what's next" (2026-12-03 to 2026-12-04).
Mockups Max reviewed: https://claude.ai/artifact/Gj3ehZAdsz7nx1tXMYS9Gm

## 1. Intent

Max wants a backlog that answers **"what's to be printed next?"**: models he has decided to print, kept in one place, so he doesn't hunt through the library or remember them in his head. It sits beside the print log (what was printed), recipes (how to print it) and the filament drawer (what he can print it with).

## 2. Decided by Max

- **Adding is universal** (2026-12-04): quick buttons on model cards on hover, and on the model page with more options.
- **Card buttons: variant A, corner buttons** (2026-12-04): a star (favourite) and a "Queue" button float over the top right of the preview while the card is hovered or has the keyboard cursor. Card text never changes.
- **Both ways of picking the next print** (2026-12-04): a strict order the user sets, and a view grouped by material and print time. Selectable. When adding from the model page, the user can choose where in the order it goes.
- **Amount is optional, default one** (2026-12-04).
- **The queue is its own page** in the sidebar, with the In order / By material switch (board 3A/3B, Max: "very good").
- **Model page "Add to queue" with options** (board 2) approved as mocked.
- Max called the side-drawer layout (board 3C) "also super nice", and chose (2026-12-04) to build it **after the queue page ships**; see §12.

## 3. Goals, non-goals, anti-goals

Goals
- Add a model to the queue in one click or one key from anywhere a model is shown.
- See the next print at a glance and log it from there.
- Reorder by hand; or look at the queue by material with what the drawer holds and how long each print takes.
- The queue empties itself as prints succeed.
- Favourites, because Max asked for a star next to Queue and Printdex has none yet.

Non-goals
- Printer control, sending jobs, slicing (never in scope).
- Scheduling with dates, multiple printers or per-printer queues.
- Sharing a queue between people.

Anti-goals (a failure even if it works)
- Queueing taking more steps than browsing to the file by hand.
- The queue going stale: printed things lingering until removed by hand.
- Card hover buttons that shift the card layout or slow the grid.

## 4. Approaches

Where the queue lives (Max picked the first):
1. **Own page in the sidebar** with an In order / By material switch. Room for the "Up next" card, stock and time info. Picked.
2. **Side drawer over the library.** Always in view while browsing, but too cramped for material groups, stock and notes. Follow-up (§12).
3. **A special collection** ("To print"). Reuses existing code, but collections can't count prints down, carry an amount or parts, or show stock; it would never clear itself. Rejected.

Card buttons: **A corner buttons** (picked) vs B an action strip replacing the meta line on hover (rejected: hides the folder and last print while hovering).

## 5. Concepts

- **Queue entry**: one model planned for printing. Fields: model, place in the order, **amount** (prints still wanted, ≥ 1, default 1), **parts** (file names; empty = whole model), optional **note**, added time, done time.
- **One active entry per model.** Adding a model that is already queued opens its entry (Q on a card, the model page button) rather than making a second one. *(Claude's call: one row per model keeps the badge "#2" and count-down unambiguous.)*
- **Done**: an entry whose amount reached zero, or that the user marked done. Done entries are hidden under "Show done" and can be queued again. *(Claude's call)* Done entries older than 90 days are dropped.
- **Favourite**: a flag on a model.
- The queue is **per install**, across all libraries, like the filament drawer.

## 6. Counting down

- Saving a **successful** attempt for a model with an active entry takes one off its amount. Partial and failed attempts don't. At zero the entry becomes done.
- Log a print shows a line when the model is queued, "Takes one off the queue (2 of 4 left)", with a switch that is on for Success and off otherwise, so a user printing a spare can opt out. *(Claude's call)*
- **Parts.** A successful attempt counts when it printed every part the entry lists (an empty parts list on either side means the whole model). An attempt that printed only some of them starts with the switch off; the user can turn it on. Parts don't count down one by one. Grams and time for the entry are worked out for its queued parts. *(Claude's call)*
- **Left is derived, not stored.** An entry stores the **wanted** amount and the set of attempts it counted; prints left = wanted − counted. Two installs that each print once offline both count, because the counted-attempt links merge as a set. *(Claude's call, so sync never loses a print)*
- The entry remembers which attempts it counted. Deleting a counted attempt, or changing its result away from Success, gives the print back (a done entry comes back to the queue).
- Logging a print does not add a model to the queue.

## 7. UI

All in the existing Frosted print language (DESIGN.md): tokens only, light and dark, solid twins, Material Owns the Hue, One Signal.

### 7.1 Model cards (grid) — board 1, variant A
- While hovered or under the keyboard cursor: two buttons over the preview, top right: a star (favourite toggle, secondary style) and "Queue" (primary fill, list-plus icon). They fade in (160 ms) and never change the card's size.
- At rest: a queued model shows a small pill bottom left of the preview, "In queue · #2" (list icon, mono number; in By material order it still shows the In order number). A favourite shows a filled star top right, in `accent` (the star is a selection-like state the user set).
- Clicking Queue on an unqueued card adds one print at the end, with a toast "Added to queue · #6" and Undo. On a queued card the button reads "In queue" and opens the entry popover (§7.3).
- List view rows get the same two actions in their hover/cursor state and the badge as a column or icon. *(builder: exact placement)*
- Keyboard: **Q** queues (or opens the popover when queued), **Shift+Q** opens the options popover, **F** toggles favourite. Status bar hints updated.
- Multi-select bulk bar gains **Add N to queue** (one each, at the end; already queued models are left alone and the toast says so) and **Favourite**.

### 7.2 Model page — board 2
- Header: a star button after the catalogue number; a split button **Add to queue | ▾** before Log a print (secondary style; Log a print stays the one primary). Click adds one at the end; ▾ opens the options popover. When queued, the main part reads "In queue · #2" in the pressed style and opens the popover.
- Options popover ("Add to print queue"): **How many** stepper (1–99), **Place in queue** segmented Next up / At the end / After… (After… lists queued models to pick), **Parts** checkboxes (only when the model has more than one part; all on by default), **Note** (optional, one line). Confirm button "Add N to queue" / "Save"; on a queued model also **Remove from queue**.
- Side column: when queued, a small "In the queue" pane (place, amount, parts, note, Edit). *(Claude's call, shown on board 2)*

### 7.3 Entry popover
The same popover as 7.2 opened from a card, the queue page, or Q. It edits amount, place, parts, note, and removes.

### 7.4 Queue page — boards 3A and 3B
Sidebar row **Print queue** above Filament, list icon, count of active entries. Page header: title, summary "5 models · 9 prints · about 11 h", sort switch **In order | By material** (remembered in settings, default In order).

**In order (3A)**
- **Up next** pane: the first entry, large material-coloured preview, name and №, recipe chips, "2 of 2 left · 15 m each · note", buttons **Open in slicer** (the existing Open/Open with), **Log a print** (primary; opens the model with the log form open; Save returns to the queue *(Claude's call)*), **Skip for now** (moves it to second place).
- A table of all entries: drag handle, place, thumbnail, name + № + folder/parts/note line, material swatch + word, prints left, time, row actions Move up / Move down / Remove. Drag to reorder; **Alt+↑/↓** moves the cursor row; **Del** removes (with Undo toast); **Enter** opens the model; **L** logs a print.
- Under the table: "3 printed from the queue this week · Show done".

**By material (3B)**
- Groups by material (recipe material, else inferred, else "No material set"), two columns of groups. Each group: swatch, material word, "2 models · 5 prints · 8 h 50 m", and a stock line from the filament drawer: total remaining grams of that material's spools that aren't used up ("2 spools in the drawer · 1.4 kg"). When the grams the group needs are known and exceed it: "Low: 180 g in the drawer, about 420 g needed" in the partial orange with its icon. *(Claude's call: needed grams come from sliced 3MF usage, as Log a print already reads, × prints left; unknown grams don't count.)*
- Inside a group, model panes in In order order, each with its "#n" pill.
- **Time I have** filter: Any / Under 1 h / 2 h / 4 h / 8 h. Entries whose per-print time is known and longer are dimmed, not hidden. Unknown time is never dimmed.
- Per-print time: duration of the latest successful attempt, else of the latest attempt with a duration, else the 3MF slicer estimate if the file has one *(builder: only if cheap)*, else unknown "–".
- Reordering is only in In order; By material is a view.

**States**: empty queue (short copy pointing at Q and the card button), missing model (entry stays, card shows the missing state), offline library (entry stays, actions that need files disabled), long queues (virtualized table, hundreds of entries stay smooth).

### 7.5 Favourites
- Star on cards and the model header; F key; bulk action.
- Smart filter **Favourites** in the sidebar with a count.

## 8. Storage, sync, backup, sidecars

- New migration: `queue_entries` (id UUID v7, model_id → models ON DELETE CASCADE, position for ordering, amount, parts JSON, note, added_at, done_at, timestamps) and a link of counted attempts (entry, attempt → attempts ON DELETE CASCADE). `models.favourite` (or a favourites table) for the star.
- Forgetting a model removes its entry; a missing model keeps it.
- **Sync**: queue entries and favourites sync with the existing field-level last-writer-wins sync. *(Claude's calls:)*
  - An entry is keyed by its model (one entry per model; done is a state of that entry, and queueing a done model again reopens it with its counted prints cleared), so two installs queueing the same model offline end up with one entry; amount, place, parts and note merge field by field, last writer wins.
  - Counted attempts are a set (add/remove per attempt), so prints left stays right after offline prints on two machines.
  - An entry is written to every sync space that holds its model's library (unlike the drawer, it names a model, and a space can only name models of its libraries). Position is a global sort key, so each space's subset keeps the same relative order; ties resolve by id. No sync format change beyond the new entity kinds.
- **Backup**: covered by the existing data backup.
- **Sidecars**: favourites are written to the model sidecar (it is something the user says about the model, like tags). The queue is not (it is a plan, not knowledge about the model). *(Claude's call)*

## 9. Engine shape

- `printdex-core`: queue CRUD (`queue_add(model, QueueOptions)`, `queue_update`, `queue_move`, `queue_remove`, `queue_mark_done`, `queue()` returning entries with model, material, time, grams), stock per material from the drawer, count-down inside the attempt create/update/delete transactions, `set_favourite`, `Smart::Favourites`.
- `EngineEvent` for queue changes so the sidebar count, badges and page refresh.
- CLI: `printdex queue list` and `printdex queue add <model>` *(Claude's call, cheap, useful in tests)*.

## 10. Testing

- Engine: add/merge into the active entry, ordering (next up, end, after, move, skip), count-down on success only, give-back on attempt delete or result change, done and re-queue, forget vs missing model, favourites filter, migration on an existing DB, sync e2e with two installs reordering and printing offline.
- App: screenshots attached to the PR: card hover (dark/light), model page popover, queue page In order and By material (dark/light), Log a print with the queue line, empty state.

## 11. Delivery

Likely two PRs into `dev`, as earlier features: engine (+ CLI, sync) then app. Issues under a new epic replacing #220's single issue.

## 12. Follow-ups (not in this build)

- Side drawer on the library (board 3C): Max chose to build it after the page ships (issue #224).
- Drag a card from the grid into the queue.

## 13. Left to the builder

Exact table columns and indexes; how position is encoded; the list-view placement of the actions; empty-state copy and illustration; the sidebar shortcut for the page; whether the 3MF time estimate is read; animation details within DESIGN.md's motion rules; issue breakdown.
