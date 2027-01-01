# Backup & sync places — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One "place" holds an address, login and passphrase, and backup and sync are switches on it.

**Architecture:** A `places` table owns the address. `backup_targets` and `sync_spaces` rows point at a place and mean "backup/sync is set up here". Secrets are filed per place. Sync files move behind a small random key that the passphrase locks, so a passphrase can change. The existing backup and sync functions stay and work on top of places.

**Tech Stack:** Rust, sqlx/SQLite (runtime-checked queries, like `db/sync.rs`), rustic_core, chacha20poly1305, iced.

**Spec:** `docs/superpowers/specs/2027-01-01-printdex-backup-sync-places-design.md`

## Global Constraints

- No `unsafe`. MSRV 1.94. Pull requests go into `dev`.
- Nothing here deletes files from a place.
- An existing backup must open without entering anything or uploading again.
- Secrets never reach the database, settings, logs or a backup.
- Interface word: **place**. Interface work starts after the FTPS fixes are in `dev`.

## Deviation from the spec

§5 says sync data from earlier versions has to start fresh to change its passphrase. It doesn't have to. Its `space.toml` can be rewritten in the new form around the key it already uses, and unencrypted files written before stay readable. So there is one path for all sync data, and no "start fresh" step for a passphrase.

## Review Focus

- The passphrase is changed on computer A while B has it stored: B keeps its data and asks once, instead of failing forever (Task 2).
- The same server is set up for backup and sync with different passphrases: both keep working as two places (Task 3).
- Changing the passphrase fails halfway: both jobs still open with the old one (Task 5).
- Backup moves to a new, empty place: the scheduler backs up now, and doesn't count the old place's last backup (Task 4).
- Prune and check run with a `sync` folder inside the backup folder: sync files survive (Task 4).

---

### Task 1: Places table and secrets per place

**Files:** create `migrations/0027_places.sql`, `src/db/places.rs`, `src/places/mod.rs`, `src/places/secrets.rs`; modify `src/backup/config.rs`, `src/sync/{api,run}.rs`, `src/db/sync.rs`, `src/backup/restore.rs`; test `tests/it/places.rs`.

**Produces:**
- `places(id, kind 'target'|'library', target JSON, library_id, encrypted, created_at)`; `backup_targets.place_id`; `sync_spaces.place_id`, `sync_spaces.folder TEXT DEFAULT ''`, `sync_spaces.active DEFAULT 1`. The migration makes one place per existing row, and turns spaces inactive if the main Sync switch was off.
- `Db::{places, place, insert_place, update_place, delete_place, set_target_place}`, `PlaceRow`.
- `Engine::{place_secret, set_place_secret, forget_place_secrets}(place, PlaceSecret::{Login, Passphrase})`, key `{install}/place-{id}/{secret|passphrase}`, falling back to `{install}/target-{id}/…` and `sync-{id}-…`. An old entry is copied, then deleted once the copy reads back.

- [ ] Test `old_backup_secret_is_found_and_refiled`: write a secret under the old key, open, `target_secrets_known` is true, the store holds only the new key.
- [ ] Test `old_secret_stays_when_it_cannot_be_copied`: a store whose `set` fails still answers, and keeps the old entry.
- [ ] Migration test: a 0026 database with one target and one space gets two places, linked.
- [ ] Implement, run `places`, `backup_config`, `sync`, `backup_restore` tests, commit.

### Task 2: A sync key the passphrase only locks

**Files:** `src/sync/{crypto,run,api}.rs`; test in `tests/it/sync.rs`, `crypto.rs`.

**Produces:** `SPACE_FORMAT = 2`; `SpaceFile` gains `key: Option<String>` (sealed data key, hex), `passphrase: bool`, `mixed: bool`. `SpaceFile::locked(&self) -> bool`. `crypto::{random_key, wrap, unwrap}`. `relock(file, old, new) -> SpaceFile`. Batch format stays 1.

- [ ] Tests: wrap and unwrap round trip, wrong passphrase refused; `passphrase_change_keeps_data` (A changes, B asks once, unlocks, syncs both ways); `plain_v1_space_gains_passphrase` and `encrypted_v1_space_changes_passphrase` from a hand-written v1 `space.toml`, photos included.
- [ ] A stored passphrase that no longer fits marks the space locked until it is unlocked.
- [ ] Implement, run sync tests, commit.

### Task 3: Carrying over and listing places

**Files:** `src/places/{mod,api}.rs`; test `tests/it/places.rs`.

**Produces:** `Engine::carry_over_places()` (idempotent; merges two places at the same location when logins match, and neither is encrypted or both passphrases are known and equal), `Engine::places() -> Vec<PlaceInfo>`, `same_location(&Target, &Target) -> bool`.

- [ ] Tests: equal passphrases merge, different stay two, unknown stay two, both unencrypted merge, a second run changes nothing.
- [ ] Implement, commit.

### Task 4: Switches

**Produces:** `test_place`, `add_place`, `remove_place`, `set_place_backup(place, on)`, `set_place_sync(place, on)`. New sync data goes in `sync/` (`PrefixStore`), existing data at the top is joined where it is.

- [ ] Tests: `one_place_does_both` (backup, prune and check, and sync in one folder; restore works), `second_computer_finds_both`, `moving_backup_backs_up_again`, `sync_off_and_on_continues`, `library_place_refuses_backup`.
- [ ] Implement, commit.

### Task 5: Edit and passphrase

**Produces:** `edit_place(place, target, login, remember, start_fresh)`, `change_place_passphrase(place, new, remember)`, `unlock_place(place, login, passphrase, remember)`. `CoreError::Place(PlaceError)` covers `AlreadyAdded`, `NothingThere`, `BackupInLibrary`, `NotFound`.

- [ ] Tests: a changed password is enough; an address without the data is refused unless starting fresh; passphrase added, changed and removed with both jobs on; a failed backup step puts sync back; both open with the old passphrase.
- [ ] Implement, full test suite, clippy, fmt, engine pull request.

### Task 6: The page (second pull request)

**Files:** create `printdex-app/src/places_ui.rs`, `view/places.rs`; modify `backup_ui.rs`, `sync_ui.rs`, `restore_ui.rs`, `view/{backup,sync,restore,sidebar,settings}.rs`, `app.rs`, `locales/en/main.ftl`.

- [ ] Form rules with tests, then cards, add and edit forms, moving backups, passphrase form (from the FTPS thread), one sidebar line, saved places in the restore wizard, the main Sync switch removed.
- [ ] Screenshots in dark and light, full checks, pull request.
