//! Opening a data folder whose database is newer, damaged or unwritable.

use std::fs;
use std::path::Path;
use std::str::FromStr;

use printdex_core::{CoreError, Engine};
use sqlx::Connection;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};

fn hash(path: &Path) -> u64 {
    xxhash_rust::xxh3::xxh3_64(&fs::read(path).unwrap())
}

/// Opens and closes an engine so `data/printdex.db` exists with nothing
/// left in its `-wal`.
async fn created(data: &Path) {
    let engine = Engine::open(data).await.unwrap();
    engine.close().await;
}

#[tokio::test]
async fn newer_schema_is_refused_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    created(&data).await;
    let db = data.join("printdex.db");
    {
        let opts = SqliteConnectOptions::from_str("sqlite://")
            .unwrap()
            .filename(&db);
        let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
        sqlx::query(
            "INSERT INTO _sqlx_migrations \
             (version, description, success, checksum, execution_time) \
             VALUES (9999, 'from the future', 1, x'00', 0)",
        )
        .execute(&mut conn)
        .await
        .unwrap();
        sqlx::query("PRAGMA wal_checkpoint(TRUNCATE)")
            .execute(&mut conn)
            .await
            .unwrap();
        conn.close().await.unwrap();
    }
    let before = hash(&db);
    let r = Engine::open(&data).await;
    assert!(
        matches!(&r, Err(CoreError::DataTooNew(p)) if p == &db),
        "{:?}",
        r.err()
    );
    assert_eq!(hash(&db), before, "the newer database is left as it was");
}

#[tokio::test]
async fn corrupt_db_is_reported_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let db = data.join("printdex.db");
    fs::write(&db, [0xAB; 4096]).unwrap();
    let r = Engine::open(&data).await;
    assert!(
        matches!(&r, Err(CoreError::DataCorrupt(p)) if p == &db),
        "{:?}",
        r.err()
    );
    assert_eq!(fs::read(&db).unwrap(), [0xAB; 4096]);
}

/// A database damaged past its header: page 1 reads, but the pages after
/// it are garbage, which SQLite reports as `CORRUPT` while opening.
#[tokio::test]
async fn damaged_pages_are_reported() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    created(&data).await;
    let db = data.join("printdex.db");
    let mut bytes = fs::read(&db).unwrap();
    // Page 1 holds the header and the schema root; ruin everything after.
    for b in &mut bytes[4096..] {
        *b = 0xAB;
    }
    fs::write(&db, &bytes).unwrap();
    let r = Engine::open(&data).await;
    assert!(
        matches!(&r, Err(CoreError::DataCorrupt(p)) if p == &db),
        "{:?}",
        r.err()
    );
    assert_eq!(fs::read(&db).unwrap(), bytes);
}

#[cfg(unix)]
#[tokio::test]
async fn read_only_data_folder_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        // Root writes through any permission bits.
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    created(&data).await;
    let db = data.join("printdex.db");
    fs::set_permissions(&db, fs::Permissions::from_mode(0o444)).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o555)).unwrap();
    let r = Engine::open(&data).await;
    // Writable again, so the temporary folder can be removed.
    fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        matches!(&r, Err(CoreError::DataReadOnly(p)) if p == &db),
        "{:?}",
        r.err()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn fresh_read_only_data_folder_is_reported() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o555)).unwrap();
    let r = Engine::open(&data).await;
    fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        matches!(&r, Err(CoreError::DataReadOnly(p)) if p == &data.join("printdex.db")),
        "{:?}",
        r.err()
    );
}

#[tokio::test]
async fn set_aside_keeps_old_file() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let db = data.join("printdex.db");
    fs::write(&db, [0xAB; 4096]).unwrap();
    assert!(matches!(
        Engine::open(&data).await,
        Err(CoreError::DataCorrupt(_))
    ));
    // Written after the failed open, which may tidy away a `-wal` it
    // can't use.
    fs::write(data.join("printdex.db-wal"), b"old wal").unwrap();

    let aside = Engine::set_aside_database(&data).unwrap();
    assert_eq!(aside.parent(), Some(data.as_path()));
    let name = aside.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("printdex.db.broken-"), "{name}");
    assert_eq!(fs::read(&aside).unwrap(), [0xAB; 4096]);
    assert!(!db.exists());
    let wal = data.join(format!("{name}-wal"));
    assert_eq!(fs::read(wal).unwrap(), b"old wal");
    assert!(!data.join("printdex.db-wal").exists());

    let engine = Engine::open(&data).await.unwrap();
    assert!(engine.libraries().await.unwrap().is_empty());
    assert!(engine.library_counts().await.unwrap().is_empty());
}

#[tokio::test]
async fn set_aside_without_database_fails() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Engine::set_aside_database(dir.path()).is_err());
}

/// Gives connections a failed open dropped time to finish closing (a
/// close is when SQLite would checkpoint the `-wal` into the main file).
async fn settle() {
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
}

/// A data folder as a crash leaves it: `sql` committed only in the
/// `-wal`, never checkpointed into `printdex.db`. Returns the folder.
async fn crash_snapshot(root: &Path, sql: &'static str) -> std::path::PathBuf {
    let live = root.join("live");
    created(&live).await;
    let opts = SqliteConnectOptions::from_str("sqlite://")
        .unwrap()
        .filename(live.join("printdex.db"));
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    sqlx::query("PRAGMA wal_autocheckpoint = 0")
        .execute(&mut conn)
        .await
        .unwrap();
    sqlx::query(sql).execute(&mut conn).await.unwrap();
    // Copied while the writer is still open: the "power cut" state.
    let snap = root.join("data");
    fs::create_dir_all(&snap).unwrap();
    for name in ["printdex.db", "printdex.db-wal"] {
        fs::copy(live.join(name), snap.join(name)).unwrap();
    }
    conn.close().await.unwrap();
    assert!(
        fs::metadata(snap.join("printdex.db-wal")).unwrap().len() > 0,
        "the row is only in the -wal"
    );
    snap
}

#[tokio::test]
async fn corrupt_db_with_wal_is_untouched() {
    // A garbage header, then a good page 1 with garbage after it.
    for keep in [0, 4096] {
        let dir = tempfile::tempdir().unwrap();
        let data = crash_snapshot(
            dir.path(),
            "INSERT INTO meta (key, value) VALUES ('probe', 'only in the wal')",
        )
        .await;
        let db = data.join("printdex.db");
        let wal = data.join("printdex.db-wal");
        let mut bytes = fs::read(&db).unwrap();
        bytes.resize(bytes.len().max(4096), 0);
        for b in &mut bytes[keep..] {
            *b = 0xAB;
        }
        fs::write(&db, &bytes).unwrap();
        let (db_hash, wal_hash) = (hash(&db), hash(&wal));

        let r = Engine::open(&data).await;
        assert!(
            matches!(&r, Err(CoreError::DataCorrupt(p)) if p == &db),
            "keep {keep}: {:?}",
            r.err()
        );
        settle().await;
        assert_eq!(hash(&db), db_hash, "keep {keep}: main file unchanged");
        assert!(wal.exists(), "keep {keep}: -wal kept");
        assert_eq!(hash(&wal), wal_hash, "keep {keep}: -wal unchanged");

        let aside = Engine::set_aside_database(&data).unwrap();
        assert_eq!(hash(&aside), db_hash);
        let mut aside_wal = aside.clone().into_os_string();
        aside_wal.push("-wal");
        assert_eq!(hash(Path::new(&aside_wal)), wal_hash, "-wal set aside too");
        assert!(!wal.exists());
    }
}

#[tokio::test]
async fn newer_schema_with_wal_is_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let data = crash_snapshot(
        dir.path(),
        "INSERT INTO _sqlx_migrations \
         (version, description, success, checksum, execution_time) \
         VALUES (9999, 'from the future', 1, x'00', 0)",
    )
    .await;
    let db = data.join("printdex.db");
    let wal = data.join("printdex.db-wal");
    let (db_hash, wal_hash) = (hash(&db), hash(&wal));

    let r = Engine::open(&data).await;
    assert!(
        matches!(&r, Err(CoreError::DataTooNew(p)) if p == &db),
        "{:?}",
        r.err()
    );
    settle().await;
    assert_eq!(hash(&db), db_hash, "main file unchanged");
    assert!(wal.exists(), "-wal kept");
    assert_eq!(hash(&wal), wal_hash, "-wal unchanged");
}

#[tokio::test]
async fn second_engine_on_same_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let first = Engine::open(&data).await.unwrap();
    let second = Engine::open(&data).await;
    assert!(
        matches!(&second, Err(CoreError::AlreadyRunning(p)) if p == &data),
        "{:?}",
        second.err()
    );
    assert!(first.libraries().await.unwrap().is_empty());
    first.close().await;
}

#[tokio::test]
async fn lock_is_released_on_close() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let first = Engine::open(&data).await.unwrap();
    first.close().await;
    drop(first);
    let again = Engine::open(&data).await.unwrap();
    again.close().await;
}

#[tokio::test]
async fn set_aside_works_while_lock_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let first = Engine::open(&data).await.unwrap();
    first.close().await;
    assert!(Engine::set_aside_database(&data).is_ok());
    first.close().await;
}

async fn journal_mode(db: &Path) -> String {
    let opts = SqliteConnectOptions::from_str("sqlite://")
        .unwrap()
        .filename(db)
        .read_only(true);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    let mode: String = sqlx::query_scalar("PRAGMA journal_mode")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    conn.close().await.unwrap();
    mode
}

fn on_share() -> printdex_core::engine::OpenOptions {
    printdex_core::engine::OpenOptions {
        force_data_kind: Some(printdex_core::LibraryKind::Network),
    }
}

#[tokio::test]
async fn forced_share_opens_without_wal() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let lib = dir.path().join("lib");
    fs::create_dir_all(&lib).unwrap();
    let engine = Engine::open_with_options(
        &data,
        &data.join("cache"),
        std::sync::Arc::new(printdex_core::fs::RealFs),
        on_share(),
    )
    .await
    .unwrap();
    assert!(engine.data_on_share());
    // A write followed by a read works.
    engine.add_library(&lib, None).await.unwrap();
    assert_eq!(engine.libraries().await.unwrap().len(), 1);
    assert!(!data.join("printdex.db-wal").exists());
    engine.close().await;
    assert!(!data.join("printdex.db-wal").exists());
    assert_eq!(journal_mode(&data.join("printdex.db")).await, "delete");
}

#[tokio::test]
async fn local_folder_is_not_on_share() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let engine = Engine::open(&data).await.unwrap();
    assert!(!engine.data_on_share());
    engine.close().await;
}

#[tokio::test]
async fn wal_database_moved_to_share_still_opens() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let lib = dir.path().join("lib");
    fs::create_dir_all(&lib).unwrap();
    let engine = Engine::open(&data).await.unwrap();
    engine.add_library(&lib, None).await.unwrap();
    engine.close().await;
    assert_eq!(journal_mode(&data.join("printdex.db")).await, "wal");

    let engine = Engine::open_with_options(
        &data,
        &data.join("cache"),
        std::sync::Arc::new(printdex_core::fs::RealFs),
        on_share(),
    )
    .await
    .unwrap();
    assert_eq!(engine.libraries().await.unwrap().len(), 1);
    engine.close().await;
    assert_eq!(journal_mode(&data.join("printdex.db")).await, "delete");
    assert!(!data.join("printdex.db-wal").exists());
}
