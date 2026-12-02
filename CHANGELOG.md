# Changelog

All notable changes to Printdex. Versions follow [Semantic Versioning](https://semver.org).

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

