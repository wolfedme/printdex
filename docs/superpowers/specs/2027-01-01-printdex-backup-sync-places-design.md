# Backup & sync in one page — design

Issue: #331 · Thread: "Merge backup and sync into one feature" · 2027-01-01
Mockups: [A: one card per place](../../design/backup-sync/a-card-per-place.png) (picked), [B: one section per job](../../design/backup-sync/b-section-per-job.png), [adding a place](../../design/backup-sync/add-a-place.png)

## 1. Intent

Backup and Sync are two settings pages that look alike. Each asks for a server, login and passphrase, even when it is the same server. Max: "i have to reconfigure the same place in two features, thats inintuitive. we should merge them both and backup/sync should be merged to one coherent feature."

The two jobs stay different. Backup keeps older copies, and sync makes computers match. What they share is **where** they store things, so that becomes the thing you set up.

## 2. Approaches

| | What you see | Trade-off |
|---|---|---|
| **A: one card per place (Max's pick, 2027-01-01)** | Each place is a card with a Backup and a Sync switch | Everything about a server is together. Backup details sit in a pane below the cards |
| B: one section per job | A list of places, then Backup and Sync sections that each pick one from a menu | Keeps job settings together, but the place is still chosen twice |
| Only add "use my backup server" to Sync | Two pages as now, with a shortcut | Cheapest, but still two features, which is what Max objected to |

Underneath, the backup and sync engines stay separate. Backup stays in the restic format, so other restic tools can still read it.

## 3. Goals, non-goals, anti-goals

**Goals**
- Address, login, certificate and passphrase are entered once per place.
- An existing backup or sync setup carries over with nothing to re-enter or upload again.
- A second computer adds the same place, and Printdex finds what is already there.

**Non-goals**
- Backing up to several places at once. As today, one place holds the backup.
- Syncing model files.
- Changing what is backed up, kept or merged.

**Anti-goals**
- Losing or orphaning an existing backup. Nothing in this change deletes files from a place.
- Making sync look like a backup. Each switch says what it does in one line.

## 4. What you see

**Settings › Backup & sync** replaces both pages.

- **Place card.** Name, kind, folder, whether it is encrypted, space used, and *Edit*. Below that:
  - **Backup:** switch, last backup or progress with Cancel, *Back up now*.
  - **Sync:** switch, last sync, the other computers, *Sync now*. Opening the row shows libraries, devices and models that aren't on this computer, as the space card does today.
  - A problem shows on the row it belongs to. A missing passphrase or password shows once, at the top of the card.
- **Add a place** and **Restore from a backup** sit under the cards.
- **What gets backed up**, the schedule, the upload limit and the history follow while a place has backup on. The upload limit covers sync too, as it already does.
- **This computer's name** shows while a place has sync on.
- With no place yet, the page explains both jobs in a line each and offers *Add a place* and *Restore from a backup*.

**Adding a place.** Pick the kind: folder, S3, WebDAV, SFTP (not on Windows), FTPS, or *Inside a library*. Enter the address and login, switch on backup, sync or both, and choose a passphrase. Backup starts on and sync off. Encryption starts on for servers and off for folders. The connection is tested before saving and the result says what is there:
- nothing from Printdex yet;
- a backup, which new snapshots join;
- sync data from other computers, which switches Sync on in the form.

If the place is encrypted, the form asks for its existing passphrase instead of a new one.

**Inside a library** is a sync-only place. Its Backup switch is off and says why: the copy would be lost with the library. "Sync this library…" in the sidebar menu opens the form with this kind and library filled in.

**Switching backup on** at a second place asks "Move backups to …?" first. The old backup stays where it is and its place card stays, with Backup off. The model upload size is still confirmed before the first upload.

**Switching sync on** in a place nobody syncs through yet adds every library that isn't synced elsewhere. If other computers are already there, libraries holding the same models are matched, and the existing link dialog asks about the rest.

**Switching off** keeps the files in the place. Switching on again continues from them.

**Edit** changes the address, login, trusted certificate or passphrase. A new password therefore no longer means setting the backup up again. If the new address doesn't hold this place's backup or sync data, Printdex says so and asks before starting fresh there. *Remove place* forgets it on this computer and leaves its files.

**Sidebar.** One line replaces two. It shows the most urgent state: a problem, then running, then "Backed up 16:29 · synced 2 min ago". Its popover lists each place with both states and the "now" buttons.

**Pausing all sync.** Today's main Sync switch goes away, since each place has its own. If it was off, every place starts with Sync off.

## 5. Passphrase

There is one passphrase per place, for backup and sync.

- **Backup** already supports adding, changing or removing it without uploading again (`Engine::change_passphrase`). The form from the FTPS fixes moves onto the card.
- **Sync** derives its key straight from the passphrase today, so it can't be changed. New sync data instead uses a random key, which `space.toml` stores locked with the passphrase (an empty one when the place isn't encrypted). Changing the passphrase rewrites only that small file.
- Other computers then ask for the new passphrase once, on the card.
- If one of the two can't be changed, the other is put back, so a place never ends up with two passphrases.
- Changing the passphrase doesn't protect against someone who already copied the old key file. The form says so in one line, and recommends a fresh place in that case. Restic has the same limit.
- Sync data made by earlier versions keeps working, but can't change its passphrase. For those, the form offers to start the sync data fresh. Local data stays, and the other computers join again once.

Older Printdex versions show their existing "made by a newer version" message for new sync data. Existing sync data stays readable for them.

## 6. Engine

- **`places` table** (new migration): id, kind (`target` or `library`), target JSON or library id, encrypted, created at. `backup_targets` and `sync_spaces` each get a `place_id`.
- **Carrying over:** every backup target and sync space becomes a place. When a backup and a sync space have the same address and folder, they become one place if neither is encrypted, or if both passphrases are known and equal. Otherwise they stay two places, and both keep working. A step that fails leaves the old rows untouched.
- **Secrets** are filed per place. Until an old entry has been copied to its new name, it is still read under the old one, and it is deleted only after the copy is confirmed. A computer without a credential store asks again, as today.
- **Folders:** backup stays at the top of the place. New sync data goes into a `sync` folder next to it, which restic readers ignore. Sync data already at the top is recognised and stays there.
- **Commands:** `places`, `test_place` (reports backup and sync data found), `add_place`, `edit_place`, `remove_place`, `set_place_backup`, `set_place_sync`, `change_place_passphrase`. They wrap the existing backup and sync functions.
- **Restore** adds the place it restored from, with Backup on. The wizard offers saved places first, so the address isn't typed again there either.
- The CLI keeps its commands and options.

## 7. Errors

- A place that can't be reached shows one message on its card, not one per job. Each job keeps its own retry rules.
- Backup and sync may use the place at the same time. They use separate folders and never lock each other.
- Editing, removing or changing the passphrase waits for a running job, or offers to cancel it.
- A failed test never saves the place.

## 8. Tests

- Carrying over: backup only, sync only, both at one address (same, different and unknown passphrases), a library space, a missing credential store, and an interrupted run. The existing repository must open with no new uploads.
- Backup and sync together in one folder place, including restore, prune and check with the `sync` folder present.
- Two computers: the second finds both, joins, and syncs.
- Passphrase: add, change and remove with both jobs on, and a failure halfway.
- The FTPS tests (ignored by default) cover one place doing both jobs.
- The page itself: form rules, moving backups, the sidebar line, and screenshots in dark and light.

## 9. Order of work

1. The thread fixing FTPS backup progress, Cancel and the passphrase form merges its pull requests first. Both change the same screen.
2. Engine: places, carrying over, secrets, sync key. One pull request.
3. Page, sidebar and restore wizard, with screenshots. A second pull request, released together with the first.

## 10. Calls made here, not by Max

- Backup in one place at a time, as today.
- Syncing every library by default when sync is switched on.
- Removing the main Sync switch.
- The word **place** in the interface, instead of target, space or location.
