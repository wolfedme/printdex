# Prints from Bambu printers: design

Status: approved by Max 2027-01-02 (PR #350). Issue #349. Plan: `docs/superpowers/plans/2027-01-02-printdex-bambu-prints.md`.

## 1. Intent

Max asked: "is there any way to tap the information from bambu studio or the printer directly?" The print log and the printer's hours depend on remembering to log every print. A Bambu printer already announces when a print starts, how far it is and when it ends. Printdex listens, counts the hours, and prepares the log entry.

Reading only. Printdex never starts, stops or changes anything on a printer. This replaces the "no reading from the printer" non-goal in the printer maintenance design and the matching anti-goal in the slicer prefill design. Control stays out of scope for good.

## 2. Decided by Max (2027-01-02, decision cards)

- **Sources:** the local network plus Bambu Cloud.
- **Order, after learning that Bambu blocks unofficial apps:** local first. Cloud follows only if Bambu lets Printdex in under its own name (§10).
- **When a print finishes:** hours count at once. The print waits in a short list, already filled in, and one click logs it.

Everything marked *(my call)* below is Claude's proposal, not Max's decision.

## 3. Goals, non-goals, anti-goals

**Goals**
- A print seen by Printdex counts toward the printer's hours without any click.
- Logging a seen print takes one click when the model is clear.
- One real print counts once, however many ways Printdex learns about it.
- Nothing changes for anyone who doesn't connect a printer.

**Non-goals**
- Cloud history (§10), camera pictures, temperature charts, alerts for printer errors.
- Listening while Printdex is closed. Max passed on a background helper.
- Other brands. The seen-prints part (§5) doesn't depend on Bambu, so others can be added later.

**Anti-goals**
- Any command that changes the printer, or a setting that could allow one.
- Passing Printdex off as Bambu Studio or another Bambu app.
- An entry in the print log that Max didn't confirm.
- Asking people to give up cloud mode or turn on Developer Mode without saying what they lose.

## 4. Approaches

| | How it works | Trade-off |
|---|---|---|
| **Listen on the local network, confirm in a list (picked)** | Printdex connects to the printer and turns finished prints into waiting entries | No account. Misses prints that start and finish while Printdex is closed, except possibly the last one (§6) |
| Listen and log by itself | Same link, entries written directly | Fewer clicks, but the printer can't know whether a print came out well, and a name can match the wrong model |
| Cloud history | Sign in to Bambu and fetch finished prints | Catches everything, but needs an account, and other tools get in by posing as Bambu's apps |

## 5. Seen prints

A **seen print** is one job the printer reported: printer, job name, plate, start, end, minutes, how it ended, filament grams when known, and its state.

| State | In the waiting list | Counts hours |
|---|---|---|
| Waiting | yes | yes, from the seen print |
| Logged (linked to a print log entry) | no | yes, from the log entry |
| Not for the log | no | yes, from the seen print |
| Removed (a mistake) | no | no |

- **Counted once.** Usage adds log entries and the seen prints without a linked entry. Linking moves the count over; it never adds to it.
- **Deleting a linked log entry** moves the seen print to *Not for the log*. The printer still ran. It can be put back in the waiting list from the printer's history.
- **Same print on two computers.** Its id is derived from the printer and the job's start time, so both computers write the same row. The log entry made from it gets an id derived the same way, so confirming on both while offline still gives one entry. Seen prints sync install-wide, like printers and the filament drawer. If the printer gives no start time, the computer's clock is used, and a print that overlaps another seen print on the same printer with the same name is treated as the same one.
- **Already logged by hand.** When a print ends, Printdex links it to an unlinked log entry by itself only if the entry is for the same printer and the same clearly matched model, dated between the print's start and 12 hours after its end. If several fit, none is linked. Otherwise the waiting entry offers "Already logged…" to pick one.
- **Logging by hand while one waits.** Log a print on the matched model starts from the waiting print and says so, with a way to start empty instead.

**Hours and the counter.** A counter reading stays the truth at its moment, as today. If a reading was typed during a print, only the part after the reading is added. Log entries linked to a seen print use its start time for this too.

## 6. Reading the printer

- **Connection:** MQTT over TLS, port 8883, user `bblp`, password the printer's access code, topic `device/<serial>/report`. After connecting, Printdex asks once for a full status (`pushall`).
- **Read-only by construction** *(my call)*: a small client of our own that can only connect, subscribe, keep the connection alive and send that one status request. It has no function that publishes anything else. It also avoids `rumqttc` 0.25.1, which brings a second, older `rustls-webpki` (0.102). Messages have a size limit, and malformed ones are skipped.
- **Following a job:** it starts when `gcode_state` becomes `RUNNING` (or `PREPARE`) and ends at `FINISH` or `FAILED`. Identity is the printer plus `gcode_start_time`; `task_id` can be 0 for local prints, so it isn't used.
- **Minutes:** end minus start, less any pause Printdex saw. The slicer's estimate is never used when both ends are known.
- **Progress is saved** when a job starts and every few minutes, so a crash or restart doesn't lose it.
- **Finished while Printdex was closed:** if the printer still reports that job as finished at the next start, the print is added with an estimated length: from the last remaining time seen, else the sliced file's time, else the printer's typical print. It shows "≈", like other estimates. Jobs in between are not seen and can be logged by hand.
- **How it ended:** `FINISH` suggests success. `FAILED` suggests failed, or cancelled when the code says so. An unknown ending suggests nothing.
- **Reconnecting** waits longer after each failure, up to 5 minutes. A printer that is switched off is normal: it shows "Offline" with no toast. A refused access code stops the retries and asks for a new one.

Field names come from other projects' documentation, and the checks on Max's printer (§11) decide the details.

## 7. Matching a print to a model

The job name is compared with the library, first rule that gives a result wins:

1. a sliced file of a model with that name;
2. a part or single-file model with that name;
3. the slicer prefill rule: the longest name the job name starts with;
4. a model whose name is the job name.

Case, extensions and slicer suffixes are ignored. If a rule gives several models, one that is in the print queue wins; if that doesn't settle it, the row lists them to pick from. With no match, the row offers "Choose model" and "Not for the log". Printdex remembers nothing about a wrong guess beyond the corrected row *(my call)*.

**What gets filled in:** printer, date (the end time), minutes, plate, and settings from the model's sliced file as Log a print does today. Filament type and colour come from the slots the printer used, which picks the spool from the drawer. A logged print takes one off the queue as usual.

**Grams.** The printer's status doesn't include them. They come from the model's own sliced file. If that isn't there, Printdex reads the sliced file's summary from the printer's file share, if the printer offers it. H2-series printers need "Store sent files on external storage" and a USB drive for that. For a print that stopped early, grams are scaled by the progress reached and marked as an estimate. Without a source, grams stay empty. Spools change only when the print is logged.

## 8. What you see

**Printer page**, in the right column with the hours:

```
Bambu link                              Edit
● Printing  Benchy, plate 1 · 42 % · 1 h 10 m left
```

**Waiting prints**, at the top of the Printers page and on the printer's own page:

```
Finished prints                                       2 to log
[img] Benchy          X2D · today 14:05 · 1 h 12 m · 14 g PLA
      How did it come out?   [Good] [Partly] [Failed]      ⋯
[ ? ] bracket_v3      X2D · yesterday 22:40 · 3 h 05 m
      No matching model      [Choose model]                ⋯
```

- *Good*, *Partly* and *Failed* each log it in one click, with an Undo toast. The printer's own suggestion is marked. ⋯ holds *Edit before logging* (opens Log a print filled in), *Already logged…*, *Change model*, *Not for the log* and *Remove*.
- One toast per finished print: "Benchy finished on X2D", with *Log it*, which opens the list. None for prints found at startup; the list shows those. No OS notifications, as decided for maintenance.
- The sidebar's Printers row keeps its maintenance count. Waiting prints show beside it as a separate, neutral count *(my call)*.
- "412 h" on the printer page includes waiting prints, and the breakdown says how many.

**Connecting:** *Connect to printer* on a Bambu printer's page asks for the IP address and access code, and says where the printer shows them. Printdex connects, reads the serial number from the certificate, and shows what it found before saving. If the printer accepts the code but sends nothing, the page explains LAN Only Mode and what turning it on costs (the phone app and cloud printing stop working).

## 9. Security and storage

- **Access code:** in the OS credential store, like backup passwords; only in memory when there is none. Never in the database, logs or a backup.
- **Certificate:** printers don't use publicly trusted certificates. Printdex remembers the certificate's fingerprint at the first connection and afterwards sends the access code only to that printer. If it changes, Printdex stops and asks. The first connection is taken on trust, and the form says so.
- **Kept on this computer only:** IP address, serial number, fingerprint. They aren't synced, so each computer connects by itself. They are in the data backup, which covers the whole database.
- **Synced and backed up:** seen prints. Their derived id uses a hash, so the serial number isn't in synced data.
- **Logs and bug reports** leave out the serial number, IP address and job names.
- New migration, next free number: `printer_links` (local) and `seen_prints` (synced, with tombstones like the drawer).
- PRODUCT.md: printer *control* stays under "Never"; reading a printer you connect is added as allowed and off by default. "Accounts: never" stays as it is for now.

## 10. Bambu Cloud, later

Not part of this build. It needs all of these first:

1. Bambu's servers answer requests, including sign-in, from a client that calls itself Printdex.
2. Bambu's terms don't rule it out. Bambu [says](https://forum.bambulab.com/t/setting-the-record-straight-on-cloud-access-and-community/252164) posing as its apps isn't allowed, and has [blocked](https://github.com/greghesp/ha-bambulab/pull/2238) a popular Home Assistant add-on's requests since 2026-11-10. It hasn't said what an openly named app may do.
3. Max approves a short design for it, including the change to "accounts: never".

If it comes, cloud prints become seen prints too. A cloud print on the same printer that overlaps a seen one is the same print, and the local times win.

## 11. Build order and checks

**Before building:** Max runs `bambu_check.py` (attached in the thread) with the X2D in normal cloud mode. It decides:
- status readable in cloud mode: build as described;
- only readable in LAN Only Mode: Max chooses again, since that costs the phone app and cloud printing;
- file share refused: grams come only from sliced files in the library.

**Then, as two pull requests:**
1. Engine: the client, following jobs, seen prints, matching, hours, sync. A command-line view of a printer's status for testing.
2. App: connecting, live line, waiting list, toast, Log a print changes. Includes mockups for Max to pick from before the list is built.

**Tests:** a simulated printer covers start, pause, finish, cancel, a dropped connection, a restart mid-print, a wrong code, a changed certificate and oversized or broken messages. One test asserts that nothing but the status request is ever published. Engine tests cover each way a print could count twice: two computers, logged by hand before and after, a reading typed mid-print, a deleted entry. Max's own printer is the only real one available, so a recorded, anonymised set of its reports becomes a test fixture if Max agrees.

## 12. Left to the builder

Retry timings, message size limit, exact copy and icons within DESIGN.md, and how often progress is saved.
