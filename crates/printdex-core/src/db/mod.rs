//! SQLite store: one writer connection, a small pool of readers, WAL mode.

mod advice;
pub(crate) mod backup;
pub(crate) mod filament;
pub mod file_ops;
mod files;
mod fit;
mod libraries;
pub mod maintenance;
mod measure;
mod missing;
mod models;
pub(crate) mod numbers;
pub(crate) mod organize;
pub mod places;
pub mod presets;
mod prints;
pub(crate) mod queue;
mod search;
mod sidecars;
mod skips;
pub(crate) mod sliced;
mod sliced_merge;
pub(crate) mod sync;
mod thumbs;

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous,
};

use crate::error::{CoreError, Result};

/// A stored file size as `u64`. Rows we wrote never hold a negative size; a
/// damaged one reads as 0 instead of wrapping to a huge value.
pub(crate) fn size_from_db(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

/// A file size as the `i64` SQLite stores, saturating at `i64::MAX`.
pub(crate) fn size_to_db(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// A row position as the `i64` SQLite stores, saturating at `i64::MAX`.
pub(crate) fn index_to_db(v: usize) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

pub use files::KnownFile;
pub(crate) use files::KnownModel;
pub use libraries::{ChangeMode, Library, LibraryKind};
pub(crate) use measure::MeasureCursor;
pub use missing::{MISSING_GRACE_MS, Purged};
pub use models::{AssetInfo, ModelDetail, PartInfo};
pub use numbers::{NumberQuery, format_number, parse_number_query};
pub use organize::Organize;
pub use prints::MAX_PHOTOS;
pub use search::{
    FolderCount, Grouping, ModelHit, ModelRef, RecipeFacts, Scope, SearchFilter, SearchRefs,
    Section, Smart, SmartCounts, SortOrder, Stats, WEEK_MS, to_fts_query,
};
pub use sidecars::{SidecarState, SidecarTarget};
pub use skips::SkippedFile;
pub(crate) use sliced_merge::is_fake_sliced_path;
pub use sliced_merge::{MergeReport, RemovedFake};
pub use sync::{DeviceRow, EditEntry, FieldRow, SpaceKind, SpaceRow};
pub use thumbs::{
    IMAGE_EXTENSIONS, ImageSource, ModelSources, PartSource, ramp as preview_ramp, render_material,
};

/// Handle to the Printdex database. Cheap to clone.
#[derive(Clone, Debug)]
pub struct Db {
    writer: SqlitePool,
    reader: SqlitePool,
    /// Where attempt photos live: `photos/` next to the database.
    photo_dir: PathBuf,
    /// The database file, which a full-disk error names.
    path: PathBuf,
    /// Write transactions begun so far (tests).
    #[cfg(any(test, feature = "test-support"))]
    write_txs: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Statements the scan's write path ran so far (tests).
    #[cfg(any(test, feature = "test-support"))]
    write_stmts: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Rows scans loaded so far (tests).
    #[cfg(any(test, feature = "test-support"))]
    scan_rows: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Times `apply_scan` was entered (tests).
    #[cfg(any(test, feature = "test-support"))]
    scan_applies: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Db {
    /// Opens (creating if needed) the database at `path` and runs migrations.
    ///
    /// An existing database is checked first through a read-only
    /// connection, which never checkpoints or deletes the `-wal`: one from
    /// a newer Printdex, or one SQLite can't read, is reported without a
    /// byte of it or its `-wal` changing. That connection stays open until
    /// the pools are closed again on failure, so their closing can't
    /// checkpoint either (only the last connection to close does).
    pub async fn open(path: &Path) -> Result<Db> {
        Db::open_with(path, SqliteJournalMode::Wal).await
    }

    /// Like [`Db::open`], with the journal `mode` chosen by the caller (see
    /// [`journal_mode_for`]). Switching a WAL database to another mode
    /// needs every other connection closed, so the pre-check connection is
    /// released first when `mode` isn't WAL (the pre-check has passed by
    /// then, and the switch itself runs on the writer connection).
    pub async fn open_with(path: &Path, mode: SqliteJournalMode) -> Result<Db> {
        let mut guard = if path.exists() {
            Some(check_existing(path).await?)
        } else {
            None
        };
        if mode != SqliteJournalMode::Wal
            && let Some(g) = guard.take()
        {
            use sqlx::Connection;
            let _ = g.close().await;
        }
        let opened = Db::open_pools(path, mode).await;
        if let Some(guard) = guard {
            use sqlx::Connection;
            let _ = guard.close().await;
        }
        opened
    }

    async fn open_pools(path: &Path, mode: SqliteJournalMode) -> Result<Db> {
        let base = SqliteConnectOptions::from_str("sqlite://")?
            .filename(path)
            .journal_mode(mode)
            // NORMAL is safe only with WAL; in rollback-journal mode (a
            // share) a commit cut off at the wrong moment can corrupt.
            .synchronous(if mode == SqliteJournalMode::Wal {
                SqliteSynchronous::Normal
            } else {
                SqliteSynchronous::Full
            })
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5))
            // Folder sections sort "Part 2" before "Part 10".
            .collation("NATURAL_ORDER", crate::sections::natural_cmp);

        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(base.clone().create_if_missing(true))
            .await?;
        if let Err(e) = sqlx::migrate!("./migrations").run(&writer).await {
            writer.close().await;
            return Err(e.into());
        }
        let reader = match SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(base.read_only(true))
            .await
        {
            Ok(reader) => reader,
            Err(e) => {
                writer.close().await;
                return Err(e.into());
            }
        };
        let photo_dir = path
            .parent()
            .map_or_else(|| PathBuf::from("photos"), |p| p.join("photos"));
        let db = Db {
            writer,
            reader,
            photo_dir,
            path: path.to_path_buf(),
            #[cfg(any(test, feature = "test-support"))]
            write_txs: std::sync::Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            write_stmts: std::sync::Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            scan_rows: std::sync::Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            scan_applies: std::sync::Arc::default(),
        };
        let ready = async {
            // Parts from before path materials were stored (migration 0009).
            db.fill_path_materials().await?;
            // The first write: fails here rather than in the engine.
            db.install_id().await?;
            Ok(())
        };
        if let Err(e) = ready.await {
            db.reader.close().await;
            db.writer.close().await;
            return Err(e);
        }
        Ok(db)
    }

    /// The single writer pool. Every write goes through it.
    pub(crate) fn writer(&self) -> &SqlitePool {
        &self.writer
    }

    /// Begins a transaction on the writer. Every write transaction starts
    /// here.
    pub(crate) async fn begin_write(
        &self,
    ) -> std::result::Result<sqlx::Transaction<'static, sqlx::Sqlite>, sqlx::Error> {
        #[cfg(any(test, feature = "test-support"))]
        self.write_txs
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.writer.begin().await
    }

    /// Write transactions begun on this database so far (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_transactions(&self) -> u64 {
        self.write_txs.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Notes `n` statements run by the scan's write path (counted in tests).
    #[inline]
    pub(crate) fn note_statements(&self, n: u64) {
        #[cfg(any(test, feature = "test-support"))]
        self.write_stmts
            .fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = n;
    }

    /// Statements the scan's write path ran on this database so far (tests).
    /// Counted: `apply_scan`'s row writes, `fill_path_materials` and
    /// `assign_numbers`; nothing else (not sidecar imports or skips).
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_statements(&self) -> u64 {
        self.write_stmts.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Notes `n` rows a scan loaded (counted in tests).
    #[inline]
    pub(crate) fn note_rows(&self, n: usize) {
        #[cfg(any(test, feature = "test-support"))]
        self.scan_rows
            .fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(any(test, feature = "test-support")))]
        let _ = n;
    }

    /// Rows scans loaded from the database so far (tests). Counted: the
    /// stored parts and assets, the models `apply_scan` loads and the
    /// rows of the unchanged-rescan checks.
    #[cfg(any(test, feature = "test-support"))]
    pub fn rows_loaded(&self) -> u64 {
        self.scan_rows.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Notes that `apply_scan` was entered (counted in tests).
    #[inline]
    pub(crate) fn note_apply(&self) {
        #[cfg(any(test, feature = "test-support"))]
        self.scan_applies
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Times `apply_scan` was entered so far (tests).
    #[cfg(any(test, feature = "test-support"))]
    pub fn scan_applies(&self) -> u64 {
        self.scan_applies.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The folder attempt photos are stored in.
    pub fn photo_dir(&self) -> &Path {
        &self.photo_dir
    }

    /// The database file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `e` as [`classify_query_error`] sees it for this database: a full
    /// disk becomes [`CoreError::DiskFull`] with the database file.
    pub(crate) fn classify(&self, e: CoreError) -> CoreError {
        classify_query_error(e, &self.path)
    }

    /// The reader pool, so searches never wait behind a scan's writes.
    pub(crate) fn reader(&self) -> &SqlitePool {
        &self.reader
    }
}

/// The journal mode for a data folder on `kind` of storage. WAL needs
/// shared memory that SMB and NFS don't provide, so a network share gets
/// the rollback journal; everything else keeps WAL.
pub fn journal_mode_for(kind: LibraryKind) -> SqliteJournalMode {
    match kind {
        LibraryKind::Network => SqliteJournalMode::Delete,
        LibraryKind::Local | LibraryKind::Removable => SqliteJournalMode::Wal,
    }
}

/// Reads an existing database through a read-only connection: its schema
/// (so SQLite checks the header and page 1, with the `-wal` applied) and
/// its applied migrations, failing with `VersionMissing` for one this
/// build doesn't know. Returns the connection, still open.
async fn check_existing(path: &Path) -> Result<SqliteConnection> {
    use sqlx::{ConnectOptions, Connection};
    let mut conn = SqliteConnectOptions::from_str("sqlite://")?
        .filename(path)
        .read_only(true)
        .connect()
        .await?;
    match check_schema(&mut conn).await {
        Ok(()) => Ok(conn),
        Err(e) => {
            let _ = conn.close().await;
            Err(e)
        }
    }
}

async fn check_schema(conn: &mut SqliteConnection) -> Result<()> {
    let tables: Vec<(String,)> =
        sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'table'")
            .fetch_all(&mut *conn)
            .await?;
    if !tables.iter().any(|(t,)| t == "_sqlx_migrations") {
        return Ok(());
    }
    let applied: Vec<(i64,)> = sqlx::query_as("SELECT version FROM _sqlx_migrations")
        .fetch_all(&mut *conn)
        .await?;
    let known: std::collections::HashSet<i64> = sqlx::migrate!("./migrations")
        .iter()
        .map(|m| m.version)
        .collect();
    match applied.into_iter().find(|(v,)| !known.contains(v)) {
        Some((v,)) => Err(sqlx::migrate::MigrateError::VersionMissing(v).into()),
        None => Ok(()),
    }
}

/// What a failed [`Db::open`] (or a first query right after it) means for
/// the user, when it is one of the failures they can act on: a database
/// from a newer Printdex, a damaged file, a folder that can't be written,
/// a full disk. Anything else is returned unchanged. `db` is the database
/// file, carried by the new error.
pub(crate) fn classify_open_error(e: CoreError, db: &Path) -> CoreError {
    use sqlx::migrate::MigrateError;
    let kind: Option<fn(PathBuf) -> CoreError> = match &e {
        CoreError::Migrate(MigrateError::VersionMissing(_) | MigrateError::VersionTooNew(..)) => {
            Some(CoreError::DataTooNew)
        }
        CoreError::Migrate(MigrateError::Execute(s) | MigrateError::ExecuteMigration(s, _))
        | CoreError::Db(s) => sqlx_failure(s, db),
        CoreError::Io { source, .. } => io_failure(source),
        _ => None,
    };
    match kind {
        Some(f) => f(db.to_path_buf()),
        None => e,
    }
}

fn sqlx_failure(e: &sqlx::Error, db: &Path) -> Option<fn(PathBuf) -> CoreError> {
    match e {
        sqlx::Error::Io(io) => io_failure(io),
        sqlx::Error::Database(d) => {
            // sqlx reports the extended result code; the low byte is the
            // primary one.
            let code = d.code()?.parse::<i32>().ok()? & 0xff;
            match code {
                SQLITE_CORRUPT | SQLITE_NOTADB => Some(CoreError::DataCorrupt),
                SQLITE_READONLY => Some(CoreError::DataReadOnly),
                SQLITE_CANTOPEN if !writable(db) => Some(CoreError::DataReadOnly),
                SQLITE_FULL => Some(CoreError::DiskFull),
                _ => None,
            }
        }
        _ => None,
    }
}

fn io_failure(e: &std::io::Error) -> Option<fn(PathBuf) -> CoreError> {
    match e.kind() {
        std::io::ErrorKind::StorageFull => Some(CoreError::DiskFull),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
            Some(CoreError::DataReadOnly)
        }
        _ => None,
    }
}

/// What a failed query means for the user when the disk is full
/// (`SQLITE_FULL`, or an I/O error of kind `StorageFull`):
/// [`CoreError::DiskFull`] with `db`, the database file. Anything else is
/// returned unchanged.
pub(crate) fn classify_query_error(e: CoreError, db: &Path) -> CoreError {
    let full = match &e {
        CoreError::Db(sqlx::Error::Io(io)) => crate::fsx::is_storage_full(io),
        CoreError::Db(sqlx::Error::Database(d)) => d
            .code()
            .and_then(|c| c.parse::<i32>().ok())
            .is_some_and(|c| c & 0xff == SQLITE_FULL),
        _ => false,
    };
    if full {
        CoreError::DiskFull(db.to_path_buf())
    } else {
        e
    }
}

// SQLite primary result codes (https://www.sqlite.org/rescode.html).
const SQLITE_READONLY: i32 = 8;
const SQLITE_CORRUPT: i32 = 11;
const SQLITE_FULL: i32 = 13;
const SQLITE_CANTOPEN: i32 = 14;
const SQLITE_NOTADB: i32 = 26;

/// Whether this process can write the database file (when it exists) and
/// its folder, where SQLite keeps the `-wal` and `-shm` files.
fn writable(db: &Path) -> bool {
    let dir = db.parent().unwrap_or(Path::new("."));
    (!db.exists() || can_write(db)) && can_write(dir)
}

#[cfg(unix)]
fn can_write(path: &Path) -> bool {
    rustix::fs::access(path, rustix::fs::Access::WRITE_OK).is_ok()
}

#[cfg(not(unix))]
fn can_write(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| !m.permissions().readonly())
}

/// [`classify_open_error`], and when that leaves a plain SQLite error,
/// whether `PRAGMA quick_check(1)` finds the file damaged. Runs only after
/// opening failed: the check reads every page, too slow for every start.
pub(crate) async fn diagnose_open_error(e: CoreError, db: &Path) -> CoreError {
    let e = classify_open_error(e, db);
    let plain_sqlite = matches!(
        &e,
        CoreError::Db(sqlx::Error::Database(_))
            | CoreError::Migrate(sqlx::migrate::MigrateError::Execute(sqlx::Error::Database(
                _
            )))
            | CoreError::Migrate(sqlx::migrate::MigrateError::ExecuteMigration(
                sqlx::Error::Database(_),
                _
            ))
    );
    if plain_sqlite && quick_check_fails(db).await {
        return CoreError::DataCorrupt(db.to_path_buf());
    }
    e
}

/// Runs `PRAGMA quick_check(1)` on a read-only connection: true when it
/// reports a problem or can't run because the file is damaged.
async fn quick_check_fails(db: &Path) -> bool {
    use sqlx::{ConnectOptions, Connection};
    let Ok(opts) = SqliteConnectOptions::from_str("sqlite://") else {
        return false;
    };
    let check = async {
        let mut conn = opts.filename(db).read_only(true).connect().await?;
        let row = sqlx::query_as::<_, (String,)>("PRAGMA quick_check(1)")
            .fetch_one(&mut conn)
            .await;
        // Close on every path: an open handle blocks moving the file aside
        // on Windows.
        let _ = conn.close().await;
        Ok::<_, sqlx::Error>(row?.0)
    };
    match check.await {
        Ok(result) => result != "ok",
        Err(e) => matches!(
            classify_open_error(CoreError::Db(e), db),
            CoreError::DataCorrupt(_)
        ),
    }
}

#[cfg(test)]
mod open_error_tests {
    use super::*;

    fn db() -> PathBuf {
        PathBuf::from("/data/printdex.db")
    }

    #[test]
    fn classify_maps_lock_setup_io_errors() {
        use std::io::ErrorKind::{PermissionDenied, ReadOnlyFilesystem, StorageFull};
        for (kind, full) in [
            (PermissionDenied, false),
            (ReadOnlyFilesystem, false),
            (StorageFull, true),
        ] {
            let e = CoreError::Io {
                path: PathBuf::from("/data/locks"),
                source: std::io::Error::from(kind),
            };
            match classify_open_error(e, &db()) {
                CoreError::DiskFull(p) if full => assert_eq!(p, db()),
                CoreError::DataReadOnly(p) if !full => assert_eq!(p, db()),
                other => panic!("{kind:?} became {other:?}"),
            }
        }
    }

    #[test]
    fn classify_maps_disk_full() {
        let e = CoreError::Io {
            path: PathBuf::from("/data"),
            source: std::io::Error::from(std::io::ErrorKind::StorageFull),
        };
        assert!(matches!(classify_open_error(e, &db()), CoreError::DiskFull(p) if p == db()));
        let e = CoreError::Db(sqlx::Error::Io(std::io::Error::from(
            std::io::ErrorKind::StorageFull,
        )));
        assert!(matches!(
            classify_open_error(e, &db()),
            CoreError::DiskFull(_)
        ));
    }

    #[test]
    fn classify_maps_newer_migrations() {
        let e = CoreError::Migrate(sqlx::migrate::MigrateError::VersionMissing(9999));
        assert!(matches!(classify_open_error(e, &db()), CoreError::DataTooNew(p) if p == db()));
    }

    /// An SQLite error the classification doesn't know (`SQLITE_ERROR`).
    #[derive(Debug)]
    struct Plain;

    impl std::fmt::Display for Plain {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("(code: 1) something went wrong")
        }
    }

    impl std::error::Error for Plain {}

    impl sqlx::error::DatabaseError for Plain {
        fn message(&self) -> &str {
            "something went wrong"
        }
        fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
            Some("1".into())
        }
        fn as_error(&self) -> &(dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn as_error_mut(&mut self) -> &mut (dyn std::error::Error + Send + Sync + 'static) {
            self
        }
        fn into_error(self: Box<Self>) -> Box<dyn std::error::Error + Send + Sync + 'static> {
            self
        }
        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
    }

    fn plain() -> CoreError {
        CoreError::Db(sqlx::Error::Database(Box::new(Plain)))
    }

    async fn created(dir: &Path) -> PathBuf {
        let path = dir.join("printdex.db");
        Db::open(&path).await.unwrap().close().await;
        path
    }

    /// An unclassified SQLite error on a file whose pages after the first
    /// are garbage: `quick_check` finds the damage.
    #[tokio::test]
    async fn diagnose_runs_quick_check_on_plain_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = created(dir.path()).await;
        let mut bytes = std::fs::read(&path).unwrap();
        assert!(bytes.len() > 4096, "more than one page");
        for b in &mut bytes[4096..] {
            *b = 0xAB;
        }
        std::fs::write(&path, &bytes).unwrap();
        let e = diagnose_open_error(plain(), &path).await;
        assert!(matches!(e, CoreError::DataCorrupt(p) if p == path));
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "the check only reads");
    }

    #[tokio::test]
    async fn diagnose_leaves_plain_errors_on_healthy_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = created(dir.path()).await;
        let e = diagnose_open_error(plain(), &path).await;
        assert!(
            matches!(e, CoreError::Db(sqlx::Error::Database(_))),
            "{e:?}"
        );
    }

    /// A real `SQLITE_FULL` from an insert (not from opening): the
    /// database may not grow past two pages, like a disk with no room.
    #[tokio::test]
    async fn db_write_full_is_disk_full() {
        use sqlx::{ConnectOptions, Connection};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("printdex.db");
        let mut conn = SqliteConnectOptions::from_str("sqlite://")
            .unwrap()
            .filename(&path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        sqlx::query("CREATE TABLE t (b BLOB)")
            .execute(&mut conn)
            .await
            .unwrap();
        sqlx::query("PRAGMA max_page_count = 2")
            .execute(&mut conn)
            .await
            .unwrap();
        let err = sqlx::query("INSERT INTO t VALUES (zeroblob(100000))")
            .execute(&mut conn)
            .await
            .unwrap_err();
        let _ = conn.close().await;
        let e = classify_query_error(CoreError::from(err), &path);
        assert!(matches!(&e, CoreError::DiskFull(p) if *p == path), "{e:?}");
        // Other query errors are left alone.
        assert!(matches!(
            classify_query_error(plain(), &path),
            CoreError::Db(sqlx::Error::Database(_))
        ));
        let io = CoreError::Db(sqlx::Error::Io(std::io::ErrorKind::StorageFull.into()));
        assert!(matches!(
            classify_query_error(io, &path),
            CoreError::DiskFull(_)
        ));
    }

    #[test]
    fn classify_leaves_other_errors() {
        let e = classify_open_error(CoreError::Cancelled, &db());
        assert!(matches!(e, CoreError::Cancelled));
        let e = CoreError::Io {
            path: db(),
            source: std::io::Error::from(std::io::ErrorKind::NotFound),
        };
        assert!(matches!(
            classify_open_error(e, &db()),
            CoreError::Io { .. }
        ));
    }
}

#[cfg(test)]
mod migration_tests {
    /// Setups from before places (0027) get one each, and a backup target
    /// shares its id with its place.
    #[tokio::test]
    async fn older_setups_become_places() {
        use sqlx::Connection;
        let tmp = tempfile::tempdir().expect("tempdir");
        let path = tmp.path().join("old.db");
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);
        let mut conn = sqlx::SqliteConnection::connect_with(&opts)
            .await
            .expect("connect");
        let mut old = sqlx::migrate!("./migrations");
        let all = old.migrations.to_vec();
        old.migrations = all.into_iter().filter(|m| m.version < 27).collect();
        old.run(&mut conn).await.expect("older migrations");
        sqlx::raw_sql(
            r#"INSERT INTO backup_targets (id, kind, settings, encrypted, created_at)
                 VALUES (4, 'folder', '{"kind":"folder","path":"/b"}', 1, 10);
               INSERT INTO sync_spaces (id, kind, target, name, space_id, created_at)
                 VALUES (1, 'target', '{"kind":"folder","path":"/s"}', 's', x'00', 20);"#,
        )
        .execute(&mut conn)
        .await
        .expect("old rows");
        sqlx::migrate!("./migrations")
            .run(&mut conn)
            .await
            .expect("places migration");
        let places: Vec<(i64, String, bool)> =
            sqlx::query_as("SELECT id, target, encrypted FROM places ORDER BY id")
                .fetch_all(&mut conn)
                .await
                .expect("places");
        assert_eq!(places.len(), 2);
        assert_eq!((places[0].0, places[0].2), (4, true));
        assert!(places[1].1.contains("/s"));
        let space: (i64, String, bool) =
            sqlx::query_as("SELECT place_id, folder, active FROM sync_spaces")
                .fetch_one(&mut conn)
                .await
                .expect("space");
        assert_eq!(space, (places[1].0, String::new(), true));
    }

    /// Two branches merged migrations with the same number once (0008),
    /// which made every fresh database fail to open.
    #[test]
    fn migration_versions_are_unique() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
        let mut seen = std::collections::HashMap::new();
        for e in std::fs::read_dir(&dir).expect("migrations folder") {
            let name = e.expect("entry").file_name().to_string_lossy().into_owned();
            let version = name.split('_').next().unwrap_or_default().to_owned();
            if let Some(other) = seen.insert(version.clone(), name.clone()) {
                panic!("migrations {other} and {name} share version {version}");
            }
        }
    }
}

#[cfg(test)]
mod size_tests {
    use super::*;

    #[test]
    fn negative_stored_size_reads_as_zero() {
        assert_eq!(size_from_db(-1), 0);
        assert_eq!(size_from_db(i64::MIN), 0);
        assert_eq!(size_from_db(42), 42);
    }

    #[test]
    fn oversized_values_saturate() {
        assert_eq!(size_to_db(u64::MAX), i64::MAX);
        assert_eq!(size_to_db(7), 7);
        assert_eq!(index_to_db(3), 3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_kind_uses_rollback_journal() {
        assert_eq!(
            journal_mode_for(LibraryKind::Network),
            SqliteJournalMode::Delete
        );
        assert_eq!(journal_mode_for(LibraryKind::Local), SqliteJournalMode::Wal);
        assert_eq!(
            journal_mode_for(LibraryKind::Removable),
            SqliteJournalMode::Wal
        );
    }

    /// `synchronous = NORMAL` is safe only with WAL: in rollback-journal
    /// mode (a share) a commit cut off at the wrong moment can corrupt
    /// the database, so it is FULL there, on writer and readers alike.
    #[tokio::test]
    async fn rollback_journal_syncs_fully() {
        let dir = tempfile::tempdir().unwrap();
        for (kind, want) in [(LibraryKind::Network, 2), (LibraryKind::Local, 1)] {
            let path = dir.path().join(format!("{kind:?}.db"));
            let db = Db::open_with(&path, journal_mode_for(kind)).await.unwrap();
            for pool in [&db.writer, &db.reader] {
                let sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
                    .fetch_one(pool)
                    .await
                    .unwrap();
                assert_eq!(sync, want, "{kind:?}");
            }
            db.reader.close().await;
            db.writer.close().await;
        }
    }
}
