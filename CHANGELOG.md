# Changelog

All notable changes to Printdex. Versions follow [Semantic Versioning](https://semver.org).

## 0.3.2 (2027-01-01)

### Fixes

- **deps:** Update zbus to 5.19.3 (RUSTSEC-2026-0752) (#320)

## 0.3.1 (2027-01-01)

### Fixes

- **core:** Slicer preset edits right after a capture are no longer missed

## 0.3.0 (2026-12-22)

### Features

- **backup:** FTPS (FTP over TLS) targets for backups and sync
- **printers:** Autofill the printer model and add newer Bambu Lab presets
- **printers:** Add H2C, A2L, H3C and P3C presets; check X2D/P2S against Bambu's wiki
- **mesh:** Read Bambu/Orca sliced G-code and 3MF settings (#272)
- **core:** Sliced files attach to models, never become models (#272)
- **core:** Hand fake .gcode models' data to the real model (#272)
- **core:** Sliced sources, cached reads, printer match, attempt sliced_from (#272)
- **app:** Log a print fills from the sliced file (#272)
- **app:** Sliced files on the model page (#272)
- **engine:** Keep the folder model beside a 3MF project file (#219)
- **app:** Split-stage model detail layout (#297)
- **mesh:** Per-object fit size for 3MF
- **core:** Store part fit sizes, fit rule
- **ai:** AI print advice: suggested settings, failure advice and Model check (#310)

### Fixes

- **sync:** Keep photos removed by sync for 30 days before deleting
- **core:** Keep the fake's queue note and re-point its sync id (#272)
- **core:** Re-point a merged fake's id without beating newer edits (#272)
- **core:** Keep real models' data on the sliced upgrade, never cut merged notes
- **app:** Drop a reopened draft's sliced pick whose file is gone
- **core:** Keep the sliced merge pending while a folder with models is unreadable
- **app:** Notes and files under the preview, review fixes (#297)
- **core:** Fit size of reduced STL uses exact bounds

### Backup

- Keep deleted models and replaced data restorable longer (#153)

### Engine

- First successful print becomes an empty recipe (#295)

### Polish

- Fix blank Log a print form, unify page bars and empty states (#266)

## 0.2.0 (2026-12-08)

### Features

- **engine:** One running copy per data folder
- **db:** Rollback journal when the data folder is on a share
- **scan:** Show skipped files and keep watching around them
- Read-only libraries and library-root edge cases
- **app:** What's new after an update (#185)
- **app:** Own title bar, with a setting to use the system one (#193)
- 3MF project files are models; one part in several formats is one part (#190, #194)
- **app:** Opt in to pre-release updates in Settings › Updates
- **core:** Print queue types and migration
- **core:** Print queue and favourites API
- **core:** Successful prints count the queue down
- **sync:** Sync the print queue and favourites
- **app:** Queue and favourite from cards
- **app:** Queue options on the model page and in Log a print
- **app:** Print queue page

### Fixes

- **engine:** Classify instance-lock setup errors; shared lock helper
- **app:** Refresh skipped files after watcher rescans
- **sync:** Compare paths NFC-normalized across installs
- Full disk is reported once and leaves nothing half-written
- Full disk review fixes (owed sidecars, one toast, all user writes)
- **file_ops:** A sidecar a dropped share left apart rejoins its model
- **file_ops:** Settling interrupted actions never waits on a hung share
- Write probe is invisible to the watcher and only permission errors flag read-only
- **monitor:** Ignore the temporary files of durable writes, probe and sidecar alike
- Clock jumps, missing keyring and missing trash
- Future change stamps and trash error mapping
- A vanished item is not a missing trash
- A file action on a hung share no longer holds the sidecar gate
- Detect the data folder's storage on its canonical path
- Name a missing Recycle Bin on Windows as no trash
- A share that drops while settling leaves the file action Planned
- Sync fully when the database is not in WAL mode
- Open and scan without the file lock where the file system can't lock
- Backup, sync and filament writes report a full disk as DiskFull
- Say that a rescan re-checks a read-only library
- **app:** 0.1.0 feedback quick fixes
- **app:** Clear window background under glass so KDE shows translucency (#192)
- **mesh:** Bound mesh memory by the shared budget and count 3MF component expansion
- **mesh:** Share one byte budget across 3MF model files and count vertices
- **mesh:** Count the flattened 3MF mesh and buffer capacity against the byte budget
- **thumbs:** Image decodes take memory budget by pixel count
- **thumbs:** Test image call sites hold budget; read image after acquiring, capped
- **photos:** Refuse pixel bombs and show bounded display copies
- **photos:** Gate display-copy decodes and retry failed photos
- **thumbs:** Don't remember a file that changed while it was read
- **thumbs:** Guard 3MF embedded thumbnail extraction against files that changed
- **sidecar:** Validate imported values
- **mesh:** Bound OBJ lines and faces by the byte budget
- **thumbs:** Weigh OBJ at twice its size on disk
- **thumbs:** Count render and decimation memory in the permit
- **thumbs, photos:** Let the CPU job own its budget permit
- **photos:** Make display copies inside diagnostics::recovering
- **photos:** Refuse at import a photo whose decode is over the limit
- **sidecar:** Clip custom settings and recipe notes to the database limits
- **sidecar:** Derive a non-UUID attempt id deterministically
- **sidecar:** Keep attempts printed up to a year ahead
- **sidecar:** Scope derived attempt ids by the importing model
- **sync:** Queue ties order the same on every install
- **app:** Queue page scroll, Open in slicer and Back target
- **sync:** An unset favourite never beats a real star
- **queue:** Undo puts back exactly what was there
- **queue:** "printed from the queue this week" counts prints
- **app:** A queue row drag never outlives its mouse button
- **app:** A failed bulk star reads the stars again
- **app:** Screen fades finish on slow renderers; card pills never wrap
- **app:** No time filter on an empty queue; queue screenshots
- **app:** Queue popover and toasts read the way a user means them
- Bulk Add to queue can be undone; list badges sit after the name
- **app:** Queue Remove reads its name without indexing; popover progress screenshot
- **deps:** Serde_json 1.0.157; run cargo-deny on every dev merge

### Performance

- **queue:** Read 3MF grams once, not on every queue change

### Restore

- No orphan photos, finish cut-short moves; bundle quota test (#251)

### App

- Coalesce model-change bursts and refresh everything after lost events
- Debounce search typing and keep the selection's state off view()

### Bench

- Generate project-shaped 3MFs and count models with the engine's grouping
- Wait for every watched library's scan before measuring idle CPU
- Budgets for pass 5

### Core

- Bulk material and tag edits in batches of 1,000 per transaction
- Name index for blank search; broad prefixes listed by name
- First scan writes rows in bulk, sets path materials on insert, numbers in one go
- First-scan test checks rows against the engine's grouping, not a digest
- Unchanged rescans skip grouping and writing; scans load stored rows once
- Unchanged rescans check stored models against the grouping
- Subtree rescans scoped to the model folder
- No surprise rescan when the watcher starts
- A scan's own overflow never chains rescans; timer libraries catch up at start
- Wider walk pool for shares; filter chips read stored part columns
- Bound the overflow streak; path rescans continue it
- O(1) part-column triggers; local walks use every core
- Edits lost past the overflow streak get a full rescan; chip counts read the table
- Case-insensitive scoped rescans, Windows late modify events, robust in-flight test
- Monitor tests explain their failures; drop the late-modify filter
- Ignore Windows folder-modified echoes in the monitor
- The instance lock also waits out a briefly busy lock
- Special files, mount listing off the runtime, bounded close (#246)

## 0.1.0 (2026-12-02)

### Features

- **core:** Model detail, library management, filters (#38)
- **app:** All colour themes, glass and solid sets
- **app:** Settings file and screen routing
- **app:** Model view
- **app:** List mode
- **app:** Filter chips and sort
- **app:** Settings screen
- **app:** Offline library state
- **app:** Motion
- **mesh:** STL, 3MF and OBJ parsers
- **render:** CPU thumbnail renderer
- **core:** Thumbnail queue and cache
- **app:** Real previews in grid, list and model view
- **render:** GPU thumbnails with CPU fallback
- **viewer:** Interactive 3D preview with GPU drawing and CPU fallback
- **app:** Print-in, storage settings, viewer polish
- **core:** User data schema, tags, collections, recipes, attempts and scoped search
- **core:** Sidecars, photos, engine commands and material-coloured previews
- **app:** Tags, collections, notes and source
- Catalogue numbers per library (№ 0412)
- **app:** Recipe card, print log and Log a print
- **core:** Fs abstraction, chaos wrapper, scanner hardening (#25)
- **core:** Keep model identity across moves and renames
- **core:** Missing grace period and Missing filter
- **core:** Library monitor with watching, timers and offline detection
- **app:** Change detection setting and Missing model view
- **core:** Rename, move and trash with undo journal
- **app:** File actions with undo, multi-select and Open with
- **app:** Auto-updater with consent and signature check
- **core:** Rustic repository wrapper for backups
- **core:** Backup config, secret store and events
- **core:** Printdex data snapshots
- **core:** Model file snapshots per library
- **core:** Backup scheduler, retention and health
- **app:** Backup settings, status and prompts
- **core:** Restore data, libraries and single models
- **app:** Restore flows
- **app:** Edit per-part recipe settings; sqlx 0.9.1 with patched SQLite
- **app:** Delight pass: milestone toasts, scan summary, kinder empty states (#120)
- **render:** Smoother, better-lit thumbnails and 3D preview (#124)
- **sync:** Space storage, hybrid clock, change records and sealed batches
- **sync:** Sync tables, change capture, merge, matching and sync job
- **app:** Settings › Sync, sync status, edited elsewhere and device notes
- Read 3MF slicer material and match inferred material in filter chips (#139)
- **core:** Log file, crash records and diagnostics bundle
- **app:** Log to a file and show a notice after a crash
- **app:** Report a bug opens a prefilled issue or saves diagnostics
- **ui:** Keyboard focus, split selection looks, quicker Log a print; fix duplicate migration 0008 (#148)
- **core:** Durable writes, no-replace rename and verified copies
- **diagnostics:** Record recovered panics apart from crashes
- **engine:** Restart background tasks after a panic
- Clear messages for a damaged, newer or unwritable data folder
- **ui:** Material trays, natural unknown material, orange Partial (#159)
- **ui:** Material trays, natural unknown material, orange Partial
- **core:** Filament drawer engine and spool usage on prints
- Prefill spool usage from sliced 3MF files
- **sync:** Sync the filament drawer; CLI filament list
- **app:** Filament page, spool rows in Log a print, recipe filament

### Fixes

- Use as_chunks for fixed-size chunks (clippy 1.100)
- **app:** Refine layout rhythm, gutters and part tiles
- **db:** Renumber the part-material migration to 0009
- **core:** Diagnostics tests avoid globals; redact trailing dots and doubled separators
- **core:** Fsx review fixes: case-only renames, exact temp names, safer copy cleanup
- **core:** Park case-only renames under a name the sweep never matches
- Every user-data write is durable and atomic
- Set broken settings and sidecars aside instead of overwriting
- Keep broken configs when set-aside fails; treat non-UTF-8 as broken
- **file actions:** Never overwrite, verify copies, refuse links across drives
- **file actions:** Journal copies first, reconcile only provable copies, keep the whole copy
- **restore:** Finish an interrupted swap instead of discarding it
- **sidecars:** Never recreate a sidecar at a path its model left
- **file actions:** Trash a single file's sidecar before the file
- **scan:** A moved file's sidecar follows it instead of being deleted
- **backup:** Thinning keeps the newest snapshot that holds files
- **restore:** A model restore never trashes a file before its copy is ready
- **file actions:** After a crash, a sidecar joins its model
- **restore:** Put restored settings back atomically, then never save over them
- **fsx:** Windows moves of read-only files and on NAS shares fall back
- **diagnostics:** Same-ms crashes keep both files; CLI crashes don't raise the app notice
- **restore:** Keep the restored copy when the old file is already in the trash
- **restore:** Close the database before the restored one is swapped in
- **diagnostics:** Keep run_cpu panics as crashes, make recovered tests race-proof
- Never change a damaged or newer database while opening it
- Degenerate meshes and vanished selections never panic
- Tiny normals saturate instead of flipping sign
- Recovered thumbnail CPU panics are not crashes; minor hardening
- **app:** Filament review fixes and screenshots

### Performance

- Bench budgets, baseline check and scoped folder rescans
- Draw scroll damage as one region in the software renderer

### Build and releases

- Release pipeline, app icon, versioning and changelog (#49)
- Allow webpki-roots' CA data licence in cargo-deny
- MacOS release job on macos-latest (macos-14 runners are gone)
- **deps:** Bump url to 2.5.9 (RUSTSEC-2026-0592)

### App

- Fixes from the design critique (small windows, material colour, model view, cards)

### I18n

- Own sections for bug reports and config files; zip filter label

### Theme

- Brighter light-mode main action for Graphite signal (#115)

### Vendor

- Copy iced_tiny_skia 0.14.1 unchanged from crates.io

