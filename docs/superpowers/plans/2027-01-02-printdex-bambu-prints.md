# Prints from Bambu printers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Printdex listens to a connected Bambu printer on the local network, counts each finished print's hours at once, and offers it as a one-click print log entry.

**Architecture:** `printdex-core/src/bambu/` reads the printer (a tiny MQTT client, a status reader, a job tracker) and writes *seen prints*. `seen.rs` + `db/seen.rs` own seen prints without knowing about Bambu; `maintenance_api::build` adds them to usage. The app gets a connect panel, a live line and a waiting list on the Printers page.

**Tech Stack:** Rust, tokio, tokio-rustls 0.26 (already in `Cargo.lock`), rustls, serde_json, sqlx/SQLite, sha2, suppaftp, iced, Fluent.

**Spec:** `docs/superpowers/specs/2027-01-02-printdex-bambu-prints-design.md`

## Before starting

**Stop here until Max's `bambu_check.py` output is in the thread** (spec §11).
- Status readable with LAN Only Mode off: do every task.
- Only readable with LAN Only Mode on: ask Max again before Task 1.
- File share sign-in refused: skip Task 8 and say so in the PR.
- `gcode_start_time` missing: Task 3 uses the clock fallback for every job; tell Max.

## Global Constraints

- No `unsafe`. GPL-compatible dependencies only. The only new direct dependency is `tokio-rustls` 0.26, without default features beyond what the tree already builds.
- Printdex may publish exactly one message to a printer: `{"pushing":{"sequence_id":"0","command":"pushall","version":1,"push_target":1}}`.
- Connection: port 8883, TLS, user `bblp`, password the access code, topics `device/<serial>/report` and `device/<serial>/request`.
- The access code lives only in `Engine::secrets`. Serial, IP address, fingerprint stay in `printer_links`, never synced. Logs never contain the access code, serial, IP address or job names.
- Nothing reaches the print log without a click. Usage counts each real print once.
- Off until a printer is connected: no task, socket or timer runs without a `printer_links` row.
- No OS notifications. One toast per print that finishes while Printdex runs, none for prints found at startup.
- Every user-visible string goes through Fluent. Theme tokens only. Light and dark.
- Migration: next free number (0028 when this was written). When queries change: `DATABASE_URL=sqlite://$PWD/target/dev.db`, then `cargo sqlx prepare --workspace`.
- The repository is public: fixtures contain no real serial, IP address, account or file name.
- Two PRs into `dev`: Tasks 1–8 (engine), Tasks 9–11 (app).

## Review Focus

1. The computer sleeps mid-print: on waking, the job continues and its minutes come from the printer's start and end, not from time spent awake. Test in Task 3.
2. The same file printed twice in a row gives two seen prints. Test in Task 3.
3. The computer's clock and the printer's differ: an end before the start is clamped to 0 minutes and marked estimated, never negative. Test in Task 3.
4. A printer is renamed or archived while connected: its seen prints stay with it, and an archived printer isn't listened to. Test in Task 5.
5. An older Printdex syncing the same space ignores the new row kind and doesn't delete it. Test in Task 4.

---

### Task 1: The read-only client

**Files:**
- Create: `crates/printdex-core/src/bambu/mod.rs`, `bambu/mqtt.rs`, `bambu/tls.rs`
- Modify: root and core `Cargo.toml`, `src/lib.rs`
- Test: `crates/printdex-core/tests/it/bambu.rs` with a simulated printer in `tests/it/bambu_sim.rs`

**Interfaces:**
- Produces:
  - `struct PrinterAddr { host: String, port: u16 }` (port 8883 unless a test sets it)
  - `struct Found { serial: String, fingerprint: String }`
  - `async fn probe(addr: &PrinterAddr) -> Result<Found, LinkError>`: TLS handshake only, sends no access code
  - `struct Listener`, `Listener::connect(addr, serial: &str, code: &str, fingerprint: &str) -> Result<Listener, LinkError>`, `Listener::next(&mut self) -> Result<serde_json::Value, LinkError>` (the `print` object of the next report), `Listener::request_status(&mut self) -> Result<(), LinkError>`
  - `enum LinkError { Unreachable, CertificateChanged { now: String }, CodeRefused, Dropped, NotAPrinter }` (`thiserror`; no secret or address in any message)

MQTT 3.1.1 subset: CONNECT (clean session, keep-alive 60 s), CONNACK, SUBSCRIBE QoS 0, SUBACK, PUBLISH in, PINGREQ/PINGRESP. `mqtt.rs` exposes no general publish. Limits: 4 MiB per packet (over: `Dropped`), 10 s for connect and sign-in. `tls.rs` accepts only the pinned fingerprint (`backup::ftps::fingerprint` format) and still checks handshake signatures. The serial is the certificate's subject common name.

- [ ] **Step 1:** Simulated printer: TLS with a self-signed certificate (`CN=TESTSERIAL01`), records every packet it gets, plays scripted reports. Generate the test certificate once and commit it under `tests/it/fixtures/bambu/`.
- [ ] **Step 2:** Failing tests:
  - `probe_reads_serial_and_sends_nothing`: serial is `TESTSERIAL01`, no MQTT packet recorded
  - `listens_and_asks_for_status`: the scripted report arrives; the recorded PUBLISH packets equal exactly the one `pushall` payload
  - `wrong_code_is_refused` → `CodeRefused`
  - `changed_certificate_never_gets_the_code` → `CertificateChanged`, and no packet recorded
  - `report_split_over_many_reads_arrives_whole`; `broken_json_is_skipped`; `oversized_packet_drops`
- [ ] **Step 3:** Run `cargo test -p printdex-core --test it bambu`. Expected: fails to compile.
- [ ] **Step 4:** Implement. Run again. Expected: pass.
- [ ] **Step 5:** `cargo deny check`. Expected: no new advisory or licence finding. Commit.

### Task 2: Reading a report

**Files:** Create `bambu/report.rs`; fixtures in `tests/it/fixtures/bambu/*.json`

**Interfaces:**
- Produces:
  - `struct Status { state: Option<JobState>, started_at: Option<i64>, job: String, file: String, plate: Option<u32>, percent: u8, remaining_min: Option<u32>, error: u32, slots: Vec<Slot>, used_slots: Vec<usize> }` (times unix ms)
  - `enum JobState { Idle, Preparing, Running, Paused, Finished, Failed }`
  - `struct Slot { material: Option<Material>, color: Option<[u8; 3]> }` (match the type `filament::parse_color` returns)
  - `Status::merge(&mut self, report: &serde_json::Value)`: reports are partial, so only the fields present change

State names: `IDLE`, `PREPARE`/`SLICING`, `RUNNING`, `PAUSE`, `FINISH`, `FAILED`; anything else leaves the state as it was. `file` is `gcode_file`'s last path segment; `plate` is the number in `plate_<n>`. Wrong-typed fields are ignored.

- [ ] **Step 1:** Failing unit tests: full report, partial report keeps older fields, unknown state, numbers sent as strings (`"gcode_start_time": "1767000000"`), every field wrong-typed → equals `Status::default()`.
- [ ] **Step 2:** Implement until `cargo test -p printdex-core --lib bambu::report` passes. Commit.

### Task 3: Following a job

**Files:** Create `bambu/track.rs` (pure, no clock or I/O)

**Interfaces:**
- Consumes: `Status`
- Produces:
  - `struct Running { job: String, file: String, plate: Option<u32>, started_at: i64, paused_ms: i64, paused_since: Option<i64>, percent: u8, expected_end: Option<i64>, slots: Vec<Slot>, clock_start: bool }` (serde, saved in `printer_links.running`)
  - `struct Ended { run: Running, ended_at: i64, minutes: u32, estimated: bool, outcome: Option<Outcome>, live: bool }`
  - `enum Outcome { Finished, Failed, Cancelled }`
  - `struct Tracker`, `Tracker::resume(Option<Running>) -> Tracker`, `Tracker::update(&mut self, s: &Status, now: i64) -> Option<Ended>`, `Tracker::running(&self) -> Option<&Running>`

Rules (spec §6): a job starts at `Running` or `Preparing`; identity is `started_at`, or the clock when the printer gives none. Minutes = end − start − pauses, clamped at 0. The end is `now` when the change to finished was seen in this connection. Otherwise (found finished at startup or after a gap) the end is `expected_end` capped at `now`, `estimated = true`, `live = false`. Cancel codes: `0x0300400C`, `0x0500400E`. `Idle` straight after running gives `outcome: None`. A new start time while a job is open ends the old one as an estimate first.

- [ ] **Step 1:** Failing unit tests, one each: normal finish (10:00–11:12 → 72 min, not estimated); pause of 20 min subtracted; failed; cancelled by each code; finished while disconnected (estimated, `live == false`); sleep for 3 h mid-print then finish (minutes from start and end); same file twice; end before start → 0 and estimated; finished job reported again after a restart → `None`; a finished job never seen running, with an empty tracker → one `Ended`, estimated.
- [ ] **Step 2:** Implement until `cargo test -p printdex-core --lib bambu::track` passes. Commit.

### Task 4: Seen prints in the database and sync

**Files:**
- Create: `migrations/0028_seen_prints.sql`, `src/seen.rs`, `src/db/seen.rs`
- Modify: `ids.rs` (`SeenId`), `sync/log.rs`, `sync/printers.rs`, `sync/sanitize.rs`, `db/maintenance.rs`
- Test: `tests/it/seen.rs`, `tests/it/sync.rs`

**Interfaces:**
- Produces:
  - `struct SeenPrint { id: SeenId, printer: PrinterId, name: String, file: String, plate: Option<u32>, started_at: i64, ended_at: i64, minutes: Option<u32>, estimated: bool, outcome: Option<Outcome>, percent: u8, grams: Option<u32>, slots: Vec<Slot>, state: SeenState, attempt: Option<AttemptId>, model: Option<ModelId>, updated_at: i64 }`
  - `enum SeenState { Waiting, Logged, NotForLog, Removed }`
  - `fn seen_id(serial: &str, started_at: i64) -> SeenId` and `fn attempt_id(seen: SeenId) -> AttemptId`: first 16 bytes of SHA-256 over `"printdex-seen\0" + serial + "\0" + started_at in seconds` and `"printdex-seen-attempt\0" + id`, as UUID v8 (`uuid::Builder::from_custom_bytes`)
  - `DeviceKind::Seen`; `MaintenanceData.seen: Vec<SeenPrint>`

Move `Outcome` to `seen.rs` and re-export it in `bambu`, so `seen.rs` doesn't depend on Bambu. Tables: `seen_prints` with the tombstone triggers of `printer_readings`; `printer_links(printer_id PRIMARY KEY, host, serial, fingerprint, running, created_at)`, both cascading from `printers`. `attempt_id` has no foreign key, because the log entry can arrive by sync after the seen print. `model` is local and not synced. `Removed` rows stay, so a print the printer still reports isn't added again.

- [ ] **Step 1:** Failing tests: ids are stable and differ per serial and per start; rows round-trip; `printer_links` never appears in sync records; two installs seeing the same print converge to one row; states changed on both sides converge to the newest; a record with an unknown device kind is skipped without losing the rest of its batch.
- [ ] **Step 2:** The reader already skips unknown records (`sync/log.rs`, "skipping an unknown sync record"). Also assert that an install that skipped one doesn't publish it as deleted.
- [ ] **Step 3:** Implement; `cargo sqlx prepare --workspace`; `cargo test -p printdex-core --test it seen sync` in two runs. Commit.

### Task 5: Counting usage once

**Files:** Modify `src/maintenance.rs`, `src/maintenance_api.rs`, `src/user_data.rs`; test `tests/it/seen.rs`

**Interfaces:**
- Produces: `PrintUse` gains `started_at: Option<i64>`; `PrinterView.waiting: u32` (waiting prints counted in the total)

Rules (spec §5): usage = log entries + seen prints in `Waiting` or `NotForLog`, plus `Logged` ones whose entry doesn't exist here yet. A log entry linked to a seen print takes its start time. With a known start before a counter reading and an end after it, only the minutes after the reading count. Deleting a linked entry sets the seen print to `NotForLog`.

- [ ] **Step 1:** Failing tests: waiting print adds its minutes; logging it leaves the total unchanged; deleting the entry leaves it unchanged; `Removed` adds nothing; a reading typed halfway through a 100-minute print adds 50; `Logged` without its entry still counts; a renamed printer keeps its seen prints; `newly_due` reacts to a seen print.
- [ ] **Step 2:** Implement; run `cargo test -p printdex-core --test it seen maintenance` in two runs. Commit.

### Task 6: Matching and logging

**Files:** Create `src/seen_api.rs`; modify `src/user_data.rs`, `src/db/prints.rs`; test `tests/it/seen.rs`

**Interfaces:**
- Consumes: `grouping::{stem, sliced_stem, stem_prefix_of}`, `Engine::{sliced_sources, read_sliced, usage_prefill}`
- Produces on `Engine`:
  - `waiting_prints() -> Result<Vec<WaitingPrint>>` with `WaitingPrint { seen: SeenPrint, printer: String, matched: Match }`
  - `enum Match { One(ModelId), Several(Vec<ModelId>), None }`
  - `seen_draft(SeenId, ModelId) -> Result<NewAttempt>`; `log_seen(SeenId, ModelId, AttemptResult) -> Result<AttemptId>`; `log_seen_as(SeenId, ModelId, &NewAttempt) -> Result<AttemptId>` (after *Edit before logging*)
  - `undo_log_seen(SeenId)`, `link_seen(SeenId, AttemptId)`, `link_candidates(SeenId) -> Result<Vec<Attempt>>`, `set_seen_model(SeenId, ModelId)`, `set_seen_state(SeenId, SeenState)`, `waiting_for(ModelId) -> Result<Option<SeenPrint>>`

Matching is spec §7's four rules in order, ignoring case; among several, a model in the print queue wins. Automatic linking is spec §5: same printer, same single matched model, entry not linked, dated from the print's start to 12 h after its end, exactly one candidate. It runs when a print ends and when an entry is logged. `log_seen` uses `seen::attempt_id`, and returns the existing entry when that id is already there. Undo deletes the entry and returns the print to `Waiting`. Grams come from the sliced file's plate; for an outcome other than finished they are scaled by `percent`.

- [ ] **Step 1:** Failing tests: each matching rule; two matches, one queued; no match; one-click log fills printer, end date, minutes, plate, settings and spool; logging takes one off the queue; logging twice gives one entry; undo restores the spool, the queue and `Waiting`; hand-logged entry before the print ends, and after, both link; 13 h later doesn't; two candidates don't; cancelled at 40 % of 50 g → 20 g.
- [ ] **Step 2:** Implement; `cargo test -p printdex-core --test it seen`. Commit.

### Task 7: The listening task and connecting

**Files:** Create `src/bambu/link.rs`, `src/bambu_api.rs`; modify `supervise.rs` (`TaskName::PrinterLink(PrinterId)`), `events.rs`, `diagnostics.rs`; test `tests/it/bambu.rs`

**Interfaces:**
- Produces on `Engine`:
  - `probe_printer(host: &str) -> Result<Found>`; `connect_printer(PrinterId, host, code, &Found, remember: bool) -> Result<()>`; `disconnect_printer(PrinterId) -> Result<()>` (forgets the link and the code, keeps seen prints)
  - `start_printer_links() -> PrinterLinks` (stops on drop, like `PresetWatch`); `printer_live(PrinterId) -> Option<Live>`
  - `struct Live { link: LinkState, job: Option<LiveJob> }`, `enum LinkState { Connecting, Online, Silent, Offline, CodeRefused, NeedsCode, CertificateChanged }`, `LiveJob { name, plate, percent, remaining_min, paused }`
  - Events `PrinterLive(PrinterId)` (at most once a second) and `PrintSeen { seen: SeenId, live: bool }`

Retries: 5 s, doubling to 5 min, reset after a report. `CodeRefused` and `CertificateChanged` don't retry. `Silent`: signed in, but no report within 20 s. `running` is saved when a job starts, when it pauses or resumes, and every 5 minutes. Library paths and hosts go through the existing `Redactor`; add serials and printer addresses to it.

- [ ] **Step 1:** Failing tests with the simulated printer and paused time: a whole print ends up as one waiting print with a `PrintSeen { live: true }`; restart mid-print; finished while closed → `live: false`; no link means no task; archived printer isn't contacted; wrong code stops retrying; after disconnect the secret store no longer holds the code; a captured log of a whole session contains none of code, serial, host, job name.
- [ ] **Step 2:** Implement. Add `printdex printers watch <name>` to the CLI, printing live state, for checking against Max's printer. Run `cargo test -p printdex-core --test it bambu`. Commit.

### Task 8: Grams from the printer's file share

Only if Max's check says "sign-in accepted".

**Files:** Create `src/bambu/files.rs`; modify `seen_api.rs`; test `tests/it/bambu.rs`

**Interfaces:** `async fn slice_summary(link: &LinkRow, code: &str, file: &str) -> Result<Option<SlicedSettings>, LinkError>`

Implicit FTPS on port 990 with the same pinned certificate, through `backup::ftps::Ftps` (`size`, `read_range`). Look for the job's file in `/`, then `/cache`. Read only the ZIP directory and the `Metadata/slice_info.config` and `Metadata/project_settings.config` entries, within the 3MF reader's limits; never the whole file. Runs once when a print ends and no library sliced file matched; failure leaves grams empty and logs at debug.

- [ ] **Step 1:** Failing tests against the FTPS test server in `tests/it/ftps.rs`: grams found; file missing → `None`; share refused → print still saved; no write, rename or delete command is ever sent.
- [ ] **Step 2:** Implement, run, commit. Then the whole suite once: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --lib --bins --tests`. Open PR 1.

### Task 9: Mockups for Max

- [ ] **Step 1:** Two layouts of the waiting list and the link line on the Printers page and a printer's page, dark and light, with the app's real theme colours, as a private page.
- [ ] **Step 2:** Decision card with the two layouts. **Wait for Max's pick before Task 10.**

### Task 10: Connecting and the live line

**Files:** Create `crates/printdex-app/src/bambu_ui.rs`, `src/view/bambu.rs`; modify `printers_ui.rs` (`Panel::Connect`), `view/printers.rs`, `app.rs`, the Fluent file, `PRODUCT.md`

- [ ] **Step 1:** Failing state tests: *Connect to printer* shows only for printers whose preset key starts with `bambu-`; the form asks for IP address and access code, shows the serial found, then saves; each `LinkState` has its own line; `Silent` explains LAN Only Mode and that the phone app and cloud printing stop working with it; `CertificateChanged` offers *Trust the new certificate*; `NeedsCode` asks for the code again.
- [ ] **Step 2:** Implement. In `PRODUCT.md`, "Never" keeps *printer control*, and Capabilities gains "Reads the status of Bambu printers you connect, over the local network; off until set up". "Accounts" stays under "Never".
- [ ] **Step 3:** `cargo test -p printdex-app --bins bambu`. Commit.

### Task 11: The waiting list

**Files:** Create `crates/printdex-app/src/waiting.rs`, `src/view/waiting.rs`; modify `view/printers.rs`, `view/sidebar.rs`, `log_form.rs`, `app.rs`, the Fluent file

- [ ] **Step 1:** Failing state tests: *Good*, *Partly* and *Failed* each log once, also on a double click; the Undo toast restores the row; a row without a match offers *Choose model*; each ⋯ action calls its engine function; one toast per live print, none for `live: false`; the sidebar's maintenance count doesn't include waiting prints; Log a print on a matched model starts from the waiting print, and *Start empty* clears it; the hours breakdown names waiting prints.
- [ ] **Step 2:** Implement with the layout Max picked. Keyboard: rows focusable, `Enter` opens *Edit before logging*.
- [ ] **Step 3:** Run the app against the simulated printer. Screenshots for the PR: connect panel, printing, waiting list (match, several, none), toast; dark and light; a narrow window. Save them under `docs/screenshots/bambu-prints/`.
- [ ] **Step 4:** Whole suite once, as in Task 8. Open PR 2. Before a release, Max tries one real print on the X2D.

## Later, not in this plan

Bambu Cloud (spec §10), finding printers on the network by themselves, other printer brands.
