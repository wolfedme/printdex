//! A full disk met by a background writer (sidecars, the thumbnail cache):
//! [`EngineEvent::DiskFull`], at most once per [`NOTICE_EVERY`] per folder.
//!
//! Foreground actions return [`crate::CoreError::DiskFull`] instead and send
//! no event.
//!
//! The throttle is keyed by the folder the writer writes to (a library's
//! root, the thumbnail cache), not by the mount point of its volume:
//! finding the mount means listing every disk, and `sysinfo` asks each of
//! them for its size, which can hang on a share that dropped. That is too
//! much for an error path. So two libraries on one full disk can each send
//! the event once (the app shows a single toast and keeps the newest path);
//! one folder never sends it more than once per ten minutes. Each engine
//! has its own throttle.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::broadcast;
use tokio::time::Instant;

use crate::events::EngineEvent;

/// Shortest time between two `DiskFull` events for one folder.
pub const NOTICE_EVERY: Duration = Duration::from_secs(10 * 60);

/// Sends [`EngineEvent::DiskFull`], throttled per folder.
#[derive(Debug)]
pub(crate) struct DiskFullNotice {
    events: broadcast::Sender<EngineEvent>,
    last: Mutex<HashMap<PathBuf, Instant>>,
}

impl DiskFullNotice {
    pub(crate) fn new(events: broadcast::Sender<EngineEvent>) -> DiskFullNotice {
        DiskFullNotice {
            events,
            last: Mutex::new(HashMap::new()),
        }
    }

    /// The disk holding `folder` is full. Sends the event unless one for
    /// `folder` went out less than [`NOTICE_EVERY`] ago; returns whether it
    /// did.
    pub(crate) fn report(&self, folder: &Path) -> bool {
        let now = Instant::now();
        {
            let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
            if last
                .get(folder)
                .is_some_and(|t| now.duration_since(*t) < NOTICE_EVERY)
            {
                return false;
            }
            last.insert(folder.to_path_buf(), now);
        }
        tracing::warn!(folder = %folder.display(), "the disk is full; keeping the work until there is space");
        let _ = self.events.send(EngineEvent::DiskFull {
            path: folder.to_path_buf(),
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn once_per_ten_minutes_per_folder() {
        let (tx, mut rx) = broadcast::channel(8);
        let n = DiskFullNotice::new(tx);
        let (a, b) = (Path::new("/lib/a"), Path::new("/lib/b"));
        assert!(n.report(a));
        assert!(!n.report(a));
        assert!(n.report(b), "another folder has its own throttle");
        tokio::time::advance(NOTICE_EVERY - Duration::from_secs(1)).await;
        assert!(!n.report(a));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(n.report(a));
        let mut sent = Vec::new();
        while let Ok(EngineEvent::DiskFull { path }) = rx.try_recv() {
            sent.push(path);
        }
        assert_eq!(sent, [a, b, a]);
    }
}
