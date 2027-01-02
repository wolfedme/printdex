//! The operation in flight on a repository: its cancel token and how far
//! it really is.
//!
//! rustic counts the bytes it *reads*, and reads several packs (32 MB and
//! more each) ahead of the upload. On a slow connection that counter is
//! full while nearly everything still has to be sent. A [`Transfer`]
//! matches the two: when a pack starts uploading, everything read so far
//! is in that pack or an earlier one, so the counter moves to that point as
//! the pack's bytes go out. Reading pauses once it is [`AHEAD`] of the pack
//! being uploaded, which keeps that match close (and memory use low).

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

use super::ftps::UploadWatch;
use super::repo::ProgressFn;

/// How many source bytes may be read while a pack uploads: about one more
/// pack, so the next one is ready when this one is done.
const AHEAD: u64 = 32 * 1024 * 1024;
/// While nothing uploads, how many of the last bytes read count as maybe
/// still waiting to be packed.
const UNPACKED: u64 = 64 * 1024 * 1024;
/// Shortest time between two progress reports.
const REPORT_EVERY: Duration = Duration::from_millis(100);

/// A data pack being uploaded.
#[derive(Clone, Copy)]
struct Pack {
    /// What the counter showed when it started, and shows once it is sent.
    from: u64,
    to: u64,
    len: u64,
}

#[derive(Default)]
struct State {
    cancel: CancellationToken,
    sink: Option<ProgressFn>,
    /// Count what was uploaded (a backup), not what rustic reports.
    uploads: bool,
    read: u64,
    total: u64,
    shown: u64,
    pack: Option<Pack>,
    reported: Option<Instant>,
}

impl State {
    fn report(&mut self, now: bool) {
        let due = self.reported.is_none_or(|t| t.elapsed() >= REPORT_EVERY);
        if !(now || due) {
            return;
        }
        if let Some(sink) = &self.sink {
            self.reported = Some(Instant::now());
            let done = if self.total > 0 {
                self.shown.min(self.total)
            } else {
                self.shown
            };
            sink(done, self.total);
        }
    }
}

/// See the module docs. Shared by the repository, its backend and rustic's
/// progress bar.
#[derive(Default)]
pub(crate) struct Transfer {
    state: Mutex<State>,
    /// Signalled when reading may go on.
    resume: Condvar,
}

impl std::fmt::Debug for Transfer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Transfer")
    }
}

impl Transfer {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts an operation. `uploads` when its progress is what reaches
    /// the target.
    pub fn begin(&self, cancel: &CancellationToken, sink: Option<ProgressFn>, uploads: bool) {
        *self.lock() = State {
            cancel: cancel.clone(),
            sink,
            uploads,
            ..State::default()
        };
        self.resume.notify_all();
    }

    /// The operation is over: nothing is reported or cancelled any more.
    pub fn end(&self) {
        self.begin(&CancellationToken::new(), None, false);
    }

    pub fn token(&self) -> CancellationToken {
        self.lock().cancel.clone()
    }

    pub fn cancelled(&self) -> bool {
        self.lock().cancel.is_cancelled()
    }

    pub fn set_total(&self, total: u64) {
        let mut s = self.lock();
        s.total = total;
        s.report(true);
    }

    /// `n` more source bytes were read (or, in a restore, written). Blocks
    /// while the upload is too far behind.
    pub fn read(&self, n: u64) {
        let mut s = self.lock();
        s.read += n;
        if !s.uploads {
            s.shown = s.read;
        } else if s.pack.is_none() {
            s.shown = s.shown.max(s.read.saturating_sub(UNPACKED));
        }
        s.report(false);
        while let Some(p) = s.pack
            && s.uploads
            && s.read.saturating_sub(p.to) > AHEAD
            && !s.cancel.is_cancelled()
        {
            // Wakes now and then to notice a cancel.
            s = self
                .resume
                .wait_timeout(s, REPORT_EVERY)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// A data pack of `len` bytes starts uploading.
    pub fn pack_started(&self, len: u64) {
        let mut s = self.lock();
        s.pack = Some(Pack {
            from: s.shown,
            to: s.read.max(s.shown),
            len: len.max(1),
        });
    }

    /// The pack is stored, or failed.
    pub fn pack_ended(&self, stored: bool) {
        let mut s = self.lock();
        if let Some(p) = s.pack.take()
            && stored
            && s.uploads
        {
            s.shown = s.shown.max(p.to);
            s.report(true);
        }
        self.resume.notify_all();
    }

    /// The snapshot is stored.
    pub fn finished(&self) {
        let mut s = self.lock();
        s.shown = s.total;
        s.report(true);
    }
}

impl UploadWatch for Transfer {
    fn stopped(&self) -> bool {
        self.cancelled()
    }

    fn sent(&self, bytes: u64) {
        let mut s = self.lock();
        if let Some(p) = s.pack
            && s.uploads
        {
            let part = u128::from(p.to - p.from) * u128::from(bytes.min(p.len)) / u128::from(p.len);
            // A retried upload starts over: the counter waits for it.
            s.shown = s
                .shown
                .max(p.from + u64::try_from(part).unwrap_or(u64::MAX));
            s.report(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    const MB: u64 = 1024 * 1024;

    fn backup() -> (Arc<Transfer>, CancellationToken) {
        let t = Arc::new(Transfer::default());
        let cancel = CancellationToken::new();
        t.begin(&cancel, None, true);
        t.set_total(200 * MB);
        (t, cancel)
    }

    fn shown(t: &Transfer) -> u64 {
        t.lock().shown
    }

    #[test]
    fn counts_what_was_uploaded() {
        let (t, _) = backup();
        t.read(40 * MB);
        assert_eq!(shown(&t), 0, "read, but nothing was sent yet");
        // 40 MB of files compressed to a 30 MB pack.
        t.pack_started(30 * MB);
        t.read(20 * MB);
        t.sent(15 * MB);
        assert_eq!(shown(&t), 20 * MB);
        // The connection broke and the pack starts over.
        t.sent(MB);
        assert_eq!(shown(&t), 20 * MB);
        t.pack_ended(true);
        assert_eq!(shown(&t), 40 * MB);
        // A failed pack doesn't count.
        t.pack_started(30 * MB);
        t.pack_ended(false);
        assert_eq!(shown(&t), 40 * MB);
    }

    #[test]
    fn unchanged_files_still_move_the_counter() {
        let (t, _) = backup();
        t.read(150 * MB);
        assert_eq!(shown(&t), 86 * MB);
        t.read(50 * MB);
        t.finished();
        assert_eq!(shown(&t), 200 * MB);
    }

    #[test]
    fn a_restore_counts_every_byte() {
        let t = Transfer::default();
        t.begin(&CancellationToken::new(), None, false);
        t.read(MB);
        assert_eq!(shown(&t), MB);
    }

    #[test]
    fn reading_waits_for_a_slow_upload() {
        for end in ["stored", "failed", "cancelled"] {
            let (t, cancel) = backup();
            t.read(32 * MB);
            t.pack_started(32 * MB);
            t.read(AHEAD); // one pack ahead is fine
            let reader = {
                let t = t.clone();
                std::thread::spawn(move || t.read(1))
            };
            std::thread::sleep(Duration::from_millis(250));
            assert!(!reader.is_finished(), "{end}: still uploading");
            match end {
                "stored" => t.pack_ended(true),
                "failed" => t.pack_ended(false),
                _ => cancel.cancel(),
            }
            reader.join().unwrap();
        }
    }

    #[test]
    fn reports_are_not_a_flood() {
        let t = Transfer::default();
        let n = Arc::new(Mutex::new(0));
        let count = n.clone();
        t.begin(
            &CancellationToken::new(),
            Some(Arc::new(move |_, _| *count.lock().unwrap() += 1)),
            true,
        );
        t.set_total(200 * MB);
        for _ in 0..10_000 {
            t.read(1);
        }
        assert!(*n.lock().unwrap() < 100);
    }
}
