//! FTPS targets against a real server. Ignored by default (CI has none):
//!
//! ```text
//! PRINTDEX_TEST_FTPS='user:password@host:port' \
//! PRINTDEX_TEST_FTPS_IMPLICIT='host:port' \
//! cargo test -p printdex-core --test it ftps -- --ignored
//! ```
//!
//! The server must use a certificate the system doesn't trust (a
//! self-signed one), so the tests can check trusting it by fingerprint.

use printdex_core::backup::ftps::{Ftps, FtpsConfig, FtpsError};
use std::sync::Arc;

use printdex_core::backup::secrets::Store;
use printdex_core::backup::{
    BackupConfig, BackupJob, BackupScope, Globs, Repo, RepoOptions, SnapshotFilter, Target,
    TargetConfig, TargetSecrets,
};
use printdex_core::sync::open_store;
use printdex_core::{BackupError, CoreError, Engine};
use tokio_util::sync::CancellationToken;

struct Server {
    user: String,
    password: String,
    host: String,
    port: u16,
}

fn server() -> Server {
    let spec = std::env::var("PRINTDEX_TEST_FTPS").expect("set PRINTDEX_TEST_FTPS");
    let (cred, addr) = spec.rsplit_once('@').expect("user:password@host:port");
    let (user, password) = cred.split_once(':').expect("user:password");
    let (host, port) = addr.rsplit_once(':').expect("host:port");
    Server {
        user: user.into(),
        password: password.into(),
        host: host.into(),
        port: port.parse().unwrap(),
    }
}

fn folder() -> String {
    format!("printdex-it-{:08x}", fastrand::u32(..))
}

fn config(s: &Server, root: &str, implicit: bool, trusted: Option<String>) -> FtpsConfig {
    FtpsConfig {
        host: s.host.clone(),
        port: s.port,
        user: s.user.clone(),
        password: s.password.clone(),
        root: root.into(),
        implicit,
        trusted_cert: trusted,
    }
}

/// The server's fingerprint, learnt from the refusal.
fn fingerprint(s: &Server) -> String {
    let c = Ftps::new(config(s, "", false, None), None).unwrap();
    match c.check() {
        Err(FtpsError::Untrusted(fp)) => fp,
        other => panic!("expected an untrusted certificate, got {other:?}"),
    }
}

fn client(s: &Server, root: &str) -> Ftps {
    Ftps::new(config(s, root, false, Some(fingerprint(s))), None).unwrap()
}

#[test]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS"]
fn untrusted_until_the_fingerprint_is_trusted() {
    let s = server();
    let fp = fingerprint(&s);
    assert_eq!(fp.len(), 95, "{fp}");
    // Another fingerprint doesn't help.
    let other = "AB:".repeat(31) + "AB";
    let c = Ftps::new(config(&s, "", false, Some(other)), None).unwrap();
    assert_eq!(c.check(), Err(FtpsError::Untrusted(fp.clone())));
    // The right one (in any spelling) does.
    let c = Ftps::new(config(&s, "", false, Some(fp.to_lowercase())), None).unwrap();
    c.check().unwrap();
}

#[test]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS"]
fn wrong_password_is_a_credentials_error() {
    let s = server();
    let fp = fingerprint(&s);
    let mut cfg = config(&s, "", false, Some(fp));
    cfg.password.push('x');
    let c = Ftps::new(cfg, None).unwrap();
    assert_eq!(c.check(), Err(FtpsError::Credentials));
}

#[test]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS"]
fn files_round_trip() {
    let s = server();
    let root = folder();
    let c = client(&s, &root);
    assert_eq!(c.read("nothing").unwrap(), None);
    assert_eq!(c.size("nothing").unwrap(), None);
    assert!(c.list("missing").unwrap().is_empty());

    let mut big = vec![0u8; 3 * 1024 * 1024 + 17];
    fastrand::Rng::with_seed(3).fill(&mut big);
    c.write("a/b/big.bin", &big).unwrap();
    c.write("a/small", b"one").unwrap();
    c.write("a/small", b"two!").unwrap(); // replaces
    assert_eq!(c.read("a/small").unwrap().as_deref(), Some(&b"two!"[..]));
    assert_eq!(c.read("a/b/big.bin").unwrap().unwrap(), big);
    assert_eq!(c.size("a/b/big.bin").unwrap(), Some(big.len() as u64));
    // Ranges, then another command on the same pooled connection.
    assert_eq!(
        c.read_range("a/b/big.bin", 1_000_000, 4096).unwrap(),
        big[1_000_000..1_004_096]
    );
    assert_eq!(c.read_range("a/b/big.bin", 0, 10).unwrap(), big[..10]);
    assert_eq!(c.read("a/small").unwrap().as_deref(), Some(&b"two!"[..]));

    let mut names: Vec<_> = c
        .list("a")
        .unwrap()
        .into_iter()
        .map(|e| (e.name, e.is_dir))
        .collect();
    names.sort();
    assert_eq!(names, [("b".into(), true), ("small".into(), false)]);
    let mut files = c.list_files_recursive("").unwrap();
    files.sort();
    assert_eq!(
        files,
        [
            ("a/b/big.bin".to_owned(), big.len() as u64),
            ("a/small".to_owned(), 4)
        ]
    );
    c.delete("a/small").unwrap();
    c.delete("a/small").unwrap(); // already gone: fine
    assert_eq!(c.read("a/small").unwrap(), None);
}

#[test]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS"]
fn upload_limit_slows_writes() {
    let s = server();
    let root = folder();
    let fp = fingerprint(&s);
    let c = Ftps::new(config(&s, &root, false, Some(fp)), Some(256 * 1024)).unwrap();
    let start = std::time::Instant::now();
    c.write("slow", &vec![1u8; 768 * 1024]).unwrap();
    // A one-second burst, then 512 KiB at 256 KiB/s.
    assert!(start.elapsed().as_secs_f64() > 1.8, "{:?}", start.elapsed());
}

#[test]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS_IMPLICIT"]
fn implicit_tls() {
    let s = server();
    let addr = std::env::var("PRINTDEX_TEST_FTPS_IMPLICIT").expect("host:port");
    let (host, port) = addr.rsplit_once(':').unwrap();
    let s = Server {
        host: host.into(),
        port: port.parse().unwrap(),
        ..s
    };
    let fp = match Ftps::new(config(&s, "", true, None), None).unwrap().check() {
        Err(FtpsError::Untrusted(fp)) => fp,
        other => panic!("{other:?}"),
    };
    let c = Ftps::new(config(&s, &folder(), true, Some(fp)), None).unwrap();
    c.write("x", b"implicit").unwrap();
    assert_eq!(c.read("x").unwrap().as_deref(), Some(&b"implicit"[..]));
}

fn target(s: &Server, root: &str, trusted: Option<String>) -> Target {
    Target::Ftps {
        host: s.host.clone(),
        port: s.port,
        user: s.user.clone(),
        path: root.into(),
        implicit: false,
        trusted_cert: trusted,
    }
}

fn secrets(s: &Server, pass: &str) -> TargetSecrets {
    TargetSecrets {
        secret: Some(s.password.clone()),
        passphrase: pass.into(),
    }
}

#[test]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS"]
fn backup_round_trip() {
    let s = server();
    let root = folder();
    // Untrusted at first, with the fingerprint for the app to show.
    let err = Repo::open_or_init(
        &target(&s, &root, None),
        &secrets(&s, "pw"),
        &RepoOptions::default(),
    )
    .unwrap_err();
    let CoreError::Backup(BackupError::UntrustedCertificate(fp)) = err else {
        panic!("{err:?}");
    };
    let t = target(&s, &root, Some(fp));

    let tmp = tempfile::tempdir().unwrap();
    let (src, out) = (tmp.path().join("src"), tmp.path().join("out"));
    std::fs::create_dir_all(src.join("Hook")).unwrap();
    let mut noise = vec![0u8; 2_000_000];
    fastrand::Rng::with_seed(9).fill(&mut noise);
    std::fs::write(src.join("Hook/noise.bin"), &noise).unwrap();
    std::fs::write(src.join("Hook/hook.stl"), "solid hook\nendsolid hook\n").unwrap();

    let mut repo = Repo::open_or_init(&t, &secrets(&s, "pw"), &RepoOptions::default()).unwrap();
    let job = BackupJob {
        source: &src,
        as_path: "/library",
        filter: &Globs::default(),
        tags: &["printdex-models:test".to_owned()],
        host: "host-a",
    };
    repo.backup(&job, &CancellationToken::new(), None).unwrap();
    repo.backup(&job, &CancellationToken::new(), None).unwrap();
    drop(repo);

    let mut repo = Repo::open(&t, &secrets(&s, "pw"), &RepoOptions::default()).unwrap();
    let snaps = repo.snapshots(&SnapshotFilter::default()).unwrap();
    assert_eq!(snaps.len(), 2);
    repo.restore(&snaps[1].id, "", &out, &CancellationToken::new(), None)
        .unwrap();
    assert_eq!(std::fs::read(out.join("Hook/noise.bin")).unwrap(), noise);
    repo.check(100.0).unwrap();
    // Wrong passphrase.
    let err = Repo::open(&t, &secrets(&s, "nope"), &RepoOptions::default()).unwrap_err();
    assert!(
        matches!(err, CoreError::Backup(BackupError::WrongPassphrase)),
        "{err:?}"
    );
}

#[tokio::test]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS"]
async fn sync_store_round_trip() {
    let s = server();
    let root = folder();
    let fp = fingerprint(&s);
    let store = open_store(&target(&s, &root, Some(fp)), &secrets(&s, ""), None).unwrap();
    assert!(store.list("").await.unwrap().is_empty());
    assert_eq!(store.read("dev/1").await.unwrap(), None);
    store.write("dev/1", b"one".to_vec()).await.unwrap();
    store.write("dev/1", b"uno".to_vec()).await.unwrap();
    assert!(store.write_once("dev/2", b"two".to_vec()).await.unwrap());
    assert!(!store.write_once("dev/2", b"deux".to_vec()).await.unwrap());
    assert_eq!(store.read("dev/1").await.unwrap(), Some(b"uno".to_vec()));
    assert_eq!(store.read("dev/2").await.unwrap(), Some(b"two".to_vec()));
    assert_eq!(store.list("dev").await.unwrap(), ["1", "2"]);
    assert_eq!(store.list_dirs("").await.unwrap(), ["dev"]);
    store.delete("dev/1").await.unwrap();
    assert_eq!(store.list("dev").await.unwrap(), ["2"]);
    assert!(store.location().starts_with("ftps://"));
}

/// 100 MB that don't compress, in files of 4 MB.
fn big_library(dir: &std::path::Path) {
    let mut rng = fastrand::Rng::with_seed(7);
    for i in 0..25 {
        let mut data = vec![0u8; 4_000_000];
        rng.fill(&mut data);
        std::fs::write(dir.join(format!("m{i:02}.stl")), data).unwrap();
    }
}

fn job<'a>(source: &'a std::path::Path, filter: &'a Globs) -> BackupJob<'a> {
    BackupJob {
        source,
        as_path: "/models",
        filter,
        tags: &[],
        host: "h",
    }
}

/// The counter is what reached the server, not what was read: it used to
/// be full long before the upload was done.
#[test]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS"]
fn progress_follows_the_upload() {
    let s = server();
    let src = tempfile::tempdir().unwrap();
    big_library(src.path());
    let opts = RepoOptions {
        throttle: Some(8 * 1024 * 1024),
        ..RepoOptions::default()
    };
    let fp = fingerprint(&s);
    let mut repo =
        Repo::open_or_init(&target(&s, &folder(), Some(fp)), &secrets(&s, ""), &opts).unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let start = std::time::Instant::now();
    let sink = seen.clone();
    repo.backup(
        &job(src.path(), &Globs::default()),
        &CancellationToken::new(),
        Some(Arc::new(move |done, total| {
            sink.lock()
                .unwrap()
                .push((start.elapsed().as_secs_f64(), done, total));
        })),
    )
    .unwrap();
    let all = start.elapsed().as_secs_f64();
    let seen = seen.lock().unwrap();
    let full = seen.iter().find(|(_, d, t)| *t > 0 && d == t).unwrap().0;
    let half = seen
        .iter()
        .find(|(_, d, t)| *t > 0 && d * 2 >= *t)
        .unwrap()
        .0;
    println!("half {half:.1} s, full {full:.1} s, finished {all:.1} s");
    assert!(seen.windows(2).all(|w| w[0].1 <= w[1].1), "never goes back");
    assert!(full > all * 0.8, "full at {full:.1} s of {all:.1} s");
    assert!(half > all * 0.2, "half at {half:.1} s");
}

#[test]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS"]
fn cancel_interrupts_an_upload() {
    let s = server();
    let src = tempfile::tempdir().unwrap();
    big_library(src.path());
    // A 32 MB pack takes half a minute at this speed.
    let opts = RepoOptions {
        throttle: Some(1024 * 1024),
        ..RepoOptions::default()
    };
    let root = folder();
    let fp = fingerprint(&s);
    let t = target(&s, &root, Some(fp));
    let mut repo = Repo::open_or_init(&t, &secrets(&s, ""), &opts).unwrap();
    let cancel = CancellationToken::new();
    let clicked = {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(5));
            cancel.cancel();
            std::time::Instant::now()
        })
    };
    let err = repo
        .backup(&job(src.path(), &Globs::default()), &cancel, None)
        .unwrap_err();
    let took = clicked.join().unwrap().elapsed();
    println!("cancelled after {took:?}");
    assert!(matches!(err, CoreError::Cancelled), "{err:?}");
    assert!(took.as_secs_f64() < 3.0, "{took:?}");
    // No half-uploaded file stays, and the same repository works again.
    let c = client(&s, &root);
    for d in c.list("data").unwrap().iter().filter(|e| e.is_dir) {
        for f in c.list(&format!("data/{}", d.name)).unwrap() {
            assert!(!f.name.starts_with(".printdex-upload-"), "{f:?}");
        }
    }
    std::fs::remove_dir_all(src.path()).unwrap();
    std::fs::create_dir(src.path()).unwrap();
    std::fs::write(src.path().join("a.stl"), b"small").unwrap();
    repo.backup(
        &job(src.path(), &Globs::default()),
        &CancellationToken::new(),
        None,
    )
    .unwrap();
    repo.check(100.0).unwrap();
}

/// Measuring the backup's size opens the repository first; the limit must
/// still hold for the backup that reuses it, and follow the settings.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an FTPS server: set PRINTDEX_TEST_FTPS"]
async fn upload_limit_holds_after_measuring_the_size() {
    let s = server();
    let (fp, root) = (fingerprint(&s), folder());
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open_with_cache(&dir.path().join("data"), &dir.path().join("cache"))
        .await
        .unwrap()
        .with_secret_store(Arc::new(Store::with_backend(None)));
    let mut config = BackupConfig {
        targets: vec![TargetConfig {
            id: 0,
            target: target(&s, &root, Some(fp)),
            encrypted: false,
        }],
        ..BackupConfig::default()
    };
    config = engine.configure_backup(config).await.unwrap();
    engine.set_target_secrets(config.targets[0].id, &secrets(&s, ""), false);
    let extra = dir.path().join("settings.bin");
    let run = async |seed: u64| {
        let mut data = vec![0u8; 3 * 1024 * 1024];
        fastrand::Rng::with_seed(seed).fill(&mut data);
        std::fs::write(&extra, data).unwrap();
        engine.set_backup_files(vec![extra.clone()]);
        let start = std::time::Instant::now();
        engine.backup_now(BackupScope::Data).await.unwrap();
        start.elapsed().as_secs_f64()
    };
    run(1).await;
    assert!(engine.backup_size().await.unwrap().unwrap() > 3_000_000);
    config.schedule.upload_limit_kib = Some(1024);
    engine.configure_backup(config).await.unwrap();
    engine.backup_size().await.unwrap();
    // A one-second burst, then 2 MiB at 1 MiB/s.
    let limited = run(2).await;
    assert!(limited > 1.8, "{limited:.1} s");
}
