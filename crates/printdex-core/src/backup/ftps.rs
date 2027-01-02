//! FTPS (FTP over TLS) targets: a small blocking client on `suppaftp`
//! shared by backups and sync spaces.
//!
//! OpenDAL's FTP service only does explicit TLS, only trusts certificates
//! the system trusts and panics when the system's certificate store can't
//! be read, so Printdex talks to FTPS servers itself:
//!
//! - explicit (`AUTH TLS`, usually port 21) or implicit (usually port 990)
//!   TLS, never plain FTP;
//! - certificates are checked by the operating system's verifier; a server
//!   whose certificate the system doesn't trust (self-signed, common on
//!   home servers) can be trusted by its SHA-256 fingerprint, which the
//!   user confirms once ([`FtpsError::Untrusted`] carries it);
//! - passive mode always connects to the control connection's address, so
//!   servers behind NAT that announce a private address still work;
//! - writes go to a temporary name and are renamed into place, so a reader
//!   never sees half a file;
//! - connections are pooled and an operation that fails on a broken
//!   connection is retried on a fresh one.
//!
//! Paths are `/`-separated and relative to the target's folder.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use suppaftp::list::{File, ListParser};
use suppaftp::types::FileType;
use suppaftp::{FtpError, RustlsConnector, RustlsFtpStream, Status};

/// How long to wait for a TCP connection.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a read or write on an open connection may stall.
const IO_TIMEOUT: Duration = Duration::from_secs(60);
/// Attempts per operation when the connection breaks.
const ATTEMPTS: u32 = 4;
/// Idle connections kept for reuse.
const POOL: usize = 4;
/// Upload chunk size (and throttle granularity).
const CHUNK: usize = 64 * 1024;
/// Prefix of the temporary names uploads go to before the rename.
const TMP_PREFIX: &str = ".printdex-upload-";

/// Why an FTPS operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FtpsError {
    /// The system doesn't trust the server's certificate, and it isn't the
    /// one the user trusted. Carries its SHA-256 fingerprint.
    #[error("the server's certificate is not trusted (SHA-256 {0})")]
    Untrusted(String),
    #[error("the FTPS server rejected the user name or password")]
    Credentials,
    #[error("the FTPS server cannot be reached: {0}")]
    Unreachable(String),
    #[error("the FTPS server is full")]
    Full,
    #[error("the FTPS server refused the request: {0}")]
    Refused(String),
    /// The upload's [`UploadWatch`] asked to stop.
    #[error("the upload was stopped")]
    Stopped,
    #[error("FTPS: {0}")]
    Other(String),
}

/// Follows an upload, and can stop it halfway.
pub trait UploadWatch {
    /// Checked between chunks and before every attempt.
    fn stopped(&self) -> bool;
    /// How much of the file has been sent. Starts over when the connection
    /// broke and the file is sent again.
    fn sent(&self, bytes: u64);
}

/// Watches nothing.
impl UploadWatch for () {
    fn stopped(&self) -> bool {
        false
    }
    fn sent(&self, _bytes: u64) {}
}

/// How to reach an FTPS target.
#[derive(Clone, PartialEq, Eq)]
pub struct FtpsConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    /// Folder on the server: absolute (`/backups`) or relative to the
    /// login folder (`backups`, or "" for the login folder itself).
    pub root: String,
    /// TLS from the first byte (implicit FTPS) instead of `AUTH TLS`.
    pub implicit: bool,
    /// SHA-256 fingerprint of a certificate the user chose to trust.
    pub trusted_cert: Option<String>,
}

impl std::fmt::Debug for FtpsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FtpsConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("root", &self.root)
            .field("implicit", &self.implicit)
            .field("trusted_cert", &self.trusted_cert)
            .finish_non_exhaustive()
    }
}

/// A SHA-256 fingerprint as people see it: upper-case hex pairs joined by
/// colons.
pub fn fingerprint(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    let mut out = String::with_capacity(digest.len() * 3);
    for (i, b) in digest.iter().enumerate() {
        if i > 0 {
            out.push(':');
        }
        out.push_str(&format!("{b:02X}"));
    }
    out
}

/// Compares fingerprints ignoring case, colons and spaces.
fn same_fingerprint(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.chars()
            .filter(|c| c.is_ascii_hexdigit())
            .map(|c| c.to_ascii_uppercase())
            .collect::<String>()
    };
    let (a, b) = (norm(a), norm(b));
    !a.is_empty() && a == b
}

/// The system's verifier, plus one certificate the user trusted by its
/// fingerprint. Remembers the fingerprint of the last certificate it
/// refused, so the error can show it.
#[derive(Debug)]
struct Verifier {
    system: Option<Arc<dyn ServerCertVerifier>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
    trusted: Option<String>,
    refused: Arc<Mutex<Option<String>>>,
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // The certificate the user trusted is enough on its own (and
        // keeps the system verifier from logging an error per connection).
        let fp = fingerprint(end_entity.as_ref());
        if self
            .trusted
            .as_deref()
            .is_some_and(|t| same_fingerprint(t, &fp))
        {
            return Ok(ServerCertVerified::assertion());
        }
        let system = match &self.system {
            Some(v) => {
                v.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
            }
            None => Err(rustls::Error::General(
                "the system's certificate store is unavailable".into(),
            )),
        };
        match system {
            Ok(ok) => Ok(ok),
            Err(e) => {
                *lock(&self.refused) = Some(fp);
                Err(e)
            }
        }
    }

    // The handshake signatures are checked with the certificate's key
    // whether or not the certificate itself is trusted by the system.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Why a connection attempt failed.
enum Refusal {
    /// The server wants another TLS version.
    Version,
    Ftp(FtpError),
    Done(FtpsError),
}

impl From<FtpError> for Refusal {
    fn from(e: FtpError) -> Refusal {
        let tls = match &e {
            FtpError::ConnectionError(io) => io
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<rustls::Error>())
                .cloned(),
            _ => None,
        };
        let version = matches!(
            tls,
            Some(rustls::Error::AlertReceived(
                rustls::AlertDescription::ProtocolVersion
            )) | Some(rustls::Error::PeerIncompatible(_))
        ) || matches!(&e, FtpError::SecureError(m) if m.contains("ProtocolVersion"));
        if version {
            Refusal::Version
        } else {
            Refusal::Ftp(e)
        }
    }
}

/// A pooled connection and whether it can still be used.
struct Conn {
    ftp: RustlsFtpStream,
    /// The server announced MLSD (machine-readable listings).
    mlsd: bool,
    /// Something went wrong mid-command: don't put it back in the pool.
    broken: bool,
}

/// Shared upload limit (token bucket, one-second burst).
#[derive(Debug)]
struct Throttle {
    rate: u32,
    state: Mutex<(Instant, f64)>,
}

impl Throttle {
    fn new(rate: u32) -> Throttle {
        let rate = rate.max(1024);
        Throttle {
            rate,
            state: Mutex::new((Instant::now(), f64::from(rate))),
        }
    }

    /// Waits until `n` more bytes may be sent.
    fn take(&self, n: usize) {
        let wait = {
            let mut s = lock(&self.state);
            let now = Instant::now();
            let rate = f64::from(self.rate);
            let refill = now.duration_since(s.0).as_secs_f64() * rate;
            s.0 = now;
            s.1 = (s.1 + refill).min(rate) - n as f64;
            (s.1 < 0.0).then(|| Duration::from_secs_f64(-s.1 / rate))
        };
        if let Some(w) = wait {
            std::thread::sleep(w);
        }
    }
}

/// An entry of a folder listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// A client for one FTPS target. Cheap to share; every operation takes its
/// own connection from the pool.
pub struct Ftps {
    cfg: FtpsConfig,
    /// TLS 1.2 first: data connections must resume the control
    /// connection's TLS session on many servers (vsftpd's default), and a
    /// TLS 1.3 ticket is used up by one upload, whose connection never
    /// reads the next. TLS 1.2 sessions can be resumed again and again.
    tls12: Arc<ClientConfig>,
    /// For servers that only speak TLS 1.3.
    tls13: Arc<ClientConfig>,
    /// The server refused TLS 1.2.
    tls13_only: std::sync::atomic::AtomicBool,
    refused: Arc<Mutex<Option<String>>>,
    pool: Mutex<Vec<Conn>>,
    /// Folders known to exist (relative to the root).
    dirs: Mutex<HashSet<String>>,
    throttle: Option<Throttle>,
}

impl std::fmt::Debug for Ftps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ftps")
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl Ftps {
    /// A client for `cfg`; connects lazily. `throttle` limits uploads to
    /// that many bytes per second.
    pub fn new(cfg: FtpsConfig, throttle: Option<u32>) -> Result<Ftps, FtpsError> {
        if cfg.host.trim().is_empty() || cfg.port == 0 {
            return Err(FtpsError::Other("the server address is missing".into()));
        }
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        // Without the system's store only a trusted fingerprint works.
        let system = match rustls_platform_verifier::Verifier::new(provider.clone()) {
            Ok(v) => Some(Arc::new(v) as Arc<dyn ServerCertVerifier>),
            Err(e) => {
                tracing::warn!("ftps: system certificate verifier unavailable: {e}");
                None
            }
        };
        let refused = Arc::new(Mutex::new(None));
        let verifier = Verifier {
            system,
            provider: provider.clone(),
            trusted: cfg.trusted_cert.clone(),
            refused: refused.clone(),
        };
        let verifier = Arc::new(verifier);
        let config = |versions: &[&'static rustls::SupportedProtocolVersion]| {
            ClientConfig::builder_with_provider(provider.clone())
                .with_protocol_versions(versions)
                .map(|b| {
                    Arc::new(
                        b.dangerous()
                            .with_custom_certificate_verifier(verifier.clone())
                            .with_no_client_auth(),
                    )
                })
                .map_err(|e| FtpsError::Other(e.to_string()))
        };
        Ok(Ftps {
            tls12: config(&[&rustls::version::TLS12])?,
            tls13: config(&[&rustls::version::TLS13, &rustls::version::TLS12])?,
            tls13_only: std::sync::atomic::AtomicBool::new(false),
            cfg,
            refused,
            pool: Mutex::new(Vec::new()),
            dirs: Mutex::new(HashSet::new()),
            throttle: throttle.map(Throttle::new),
        })
    }

    /// Where the target is, for display.
    pub fn location(&self) -> String {
        format!(
            "ftps://{}@{}:{}/{}",
            self.cfg.user,
            self.cfg.host,
            self.cfg.port,
            self.cfg.root.trim_start_matches('/')
        )
    }

    /// The host name TLS checks the certificate against.
    fn tls_name(&self) -> String {
        self.cfg
            .host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned()
    }

    fn addrs(&self) -> Result<Vec<SocketAddr>, FtpsError> {
        let host = self.tls_name();
        (host.as_str(), self.cfg.port)
            .to_socket_addrs()
            .map(|a| a.collect())
            .map_err(|e| FtpsError::Unreachable(format!("{host}: {e}")))
    }

    fn tcp(addr: SocketAddr) -> std::io::Result<TcpStream> {
        let s = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
        s.set_read_timeout(Some(IO_TIMEOUT))?;
        s.set_write_timeout(Some(IO_TIMEOUT))?;
        // Small commands go out right away.
        let _ = s.set_nodelay(true);
        Ok(s)
    }

    /// Opens, secures and logs in a new connection, in the target folder.
    fn connect(&self) -> Result<Conn, FtpsError> {
        use std::sync::atomic::Ordering;
        let tls13 = self.tls13_only.load(Ordering::Relaxed);
        match self.connect_with(tls13) {
            Err(Refusal::Version) if !tls13 => {
                tracing::info!("ftps: {} refused TLS 1.2, using TLS 1.3", self.cfg.host);
                self.tls13_only.store(true, Ordering::Relaxed);
                self.connect_with(true).map_err(|e| self.refusal(e))
            }
            other => other.map_err(|e| self.refusal(e)),
        }
    }

    fn refusal(&self, r: Refusal) -> FtpsError {
        match r {
            Refusal::Version => FtpsError::Other("no TLS version in common".into()),
            Refusal::Ftp(e) => self.error(e),
            Refusal::Done(e) => e,
        }
    }

    fn connect_with(&self, tls13: bool) -> Result<Conn, Refusal> {
        *lock(&self.refused) = None;
        let addrs = self.addrs().map_err(Refusal::Done)?;
        let mut last = FtpsError::Unreachable(format!("{}: no address", self.cfg.host));
        let mut tcp = None;
        for a in addrs {
            match Self::tcp(a) {
                Ok(s) => {
                    tcp = Some(s);
                    break;
                }
                Err(e) => last = FtpsError::Unreachable(format!("{a}: {e}")),
            }
        }
        let tcp = tcp.ok_or(Refusal::Done(last))?;
        let name = self.tls_name();
        // Each control connection gets its own session cache: its data
        // connections must resume *its* TLS session (ProFTPD checks), not
        // the one of another pooled connection to the same server.
        let mut tls = if tls13 { &self.tls13 } else { &self.tls12 }
            .as_ref()
            .clone();
        tls.resumption = rustls::client::Resumption::store(Arc::new(
            rustls::client::ClientSessionMemoryCache::new(4),
        ));
        let connector = RustlsConnector::from(Arc::new(tls));
        let ftp = if self.cfg.implicit {
            // suppaftp leaves protecting the data connections to us here.
            RustlsFtpStream::connect_secure_implicit_with_stream(tcp, connector, &name).and_then(
                |mut f| {
                    f.custom_command("PBSZ 0", &[Status::CommandOk])?;
                    f.custom_command("PROT P", &[Status::CommandOk])?;
                    Ok(f)
                },
            )
        } else {
            RustlsFtpStream::connect_with_stream(tcp).and_then(|f| f.into_secure(connector, &name))
        };
        let mut ftp = ftp.map_err(Refusal::from)?;
        ftp = ftp.passive_stream_builder(|addr| Self::tcp(addr).map_err(FtpError::ConnectionError));
        ftp.set_passive_nat_workaround(true);
        let mut conn = Conn {
            ftp,
            mlsd: false,
            broken: false,
        };
        self.login(&mut conn).map_err(Refusal::from)?;
        Ok(conn)
    }

    fn login(&self, c: &mut Conn) -> Result<(), FtpError> {
        c.ftp.login(&self.cfg.user, &self.cfg.password)?;
        c.ftp.transfer_type(FileType::Binary)?;
        c.mlsd = c
            .ftp
            .feat()
            .map(|f| f.keys().any(|k| k.eq_ignore_ascii_case("MLST")))
            .unwrap_or(false);
        let root = self.cfg.root.trim();
        if root.is_empty() || root == "/" {
            if root == "/" {
                c.ftp.cwd("/")?;
            }
            return Ok(());
        }
        if c.ftp.cwd(root).is_ok() {
            return Ok(());
        }
        // Make the folder, one level at a time.
        let abs = root.starts_with('/');
        let mut path = String::new();
        for seg in root.split('/').filter(|s| !s.is_empty()) {
            if abs || !path.is_empty() {
                path.push('/');
            }
            path.push_str(seg);
            let _ = c.ftp.mkdir(&path);
        }
        c.ftp.cwd(root)
    }

    /// Turns a client error into an [`FtpsError`].
    fn error(&self, e: FtpError) -> FtpsError {
        if let Some(fp) = lock(&self.refused).take() {
            return FtpsError::Untrusted(fp);
        }
        match e {
            FtpError::UnexpectedResponse(r) => {
                let body = String::from_utf8_lossy(&r.body).trim().to_owned();
                match r.status {
                    Status::NotLoggedIn => FtpsError::Credentials,
                    Status::ExceededStorage | Status::RequestedActionNotTaken => FtpsError::Full,
                    Status::NotAvailable
                    | Status::CannotOpenDataConnection
                    | Status::TransferAborted
                    | Status::ActionAborted => FtpsError::Unreachable(body),
                    _ => FtpsError::Refused(body),
                }
            }
            FtpError::ConnectionError(io) => FtpsError::Unreachable(io.to_string()),
            FtpError::BadResponse => FtpsError::Unreachable("bad response".into()),
            other => FtpsError::Other(other.to_string()),
        }
    }

    /// Whether the connection may still be in sync after `e`.
    fn keeps_connection(e: &FtpError) -> bool {
        matches!(e, FtpError::UnexpectedResponse(r)
            if !matches!(r.status, Status::NotAvailable | Status::TransferAborted))
    }

    fn take(&self) -> Result<Conn, FtpsError> {
        match lock(&self.pool).pop() {
            Some(c) => Ok(c),
            None => self.connect(),
        }
    }

    fn give_back(&self, c: Conn) {
        if c.broken {
            return;
        }
        let mut pool = lock(&self.pool);
        if pool.len() < POOL {
            pool.push(c);
        }
    }

    /// Runs `op` on a connection, retrying on a fresh one when the
    /// connection breaks or the server is briefly unavailable.
    fn with<T>(&self, op: impl FnMut(&mut Conn) -> Result<T, FtpError>) -> Result<T, FtpsError> {
        self.with_attempts(ATTEMPTS, &(), op)
    }

    fn with_attempts<T>(
        &self,
        attempts: u32,
        watch: &dyn UploadWatch,
        mut op: impl FnMut(&mut Conn) -> Result<T, FtpError>,
    ) -> Result<T, FtpsError> {
        let mut last = None;
        for attempt in 0..attempts {
            if watch.stopped() {
                return Err(FtpsError::Stopped);
            }
            if attempt > 1 {
                std::thread::sleep(Duration::from_millis(500 << attempt));
            }
            let mut c = match self.take() {
                Ok(c) => c,
                Err(e @ FtpsError::Unreachable(_)) => {
                    last = Some(e);
                    continue;
                }
                Err(e) => return Err(e),
            };
            match op(&mut c) {
                Ok(v) => {
                    self.give_back(c);
                    return Ok(v);
                }
                Err(e) => {
                    let keep = Self::keeps_connection(&e) && !c.broken;
                    let err = self.error(e);
                    if keep {
                        self.give_back(c);
                    }
                    if watch.stopped() {
                        return Err(FtpsError::Stopped);
                    }
                    match err {
                        FtpsError::Unreachable(_) => last = Some(err),
                        other => return Err(other),
                    }
                }
            }
        }
        Err(last.unwrap_or_else(|| FtpsError::Unreachable("no connection".into())))
    }

    /// Connects (or reuses a connection) to check the server, the login
    /// and the folder.
    pub fn check(&self) -> Result<(), FtpsError> {
        self.with(|c| c.ftp.noop())
    }

    /// The files and folders directly in `dir` ("" for the root). A folder
    /// that doesn't exist is empty.
    pub fn list(&self, dir: &str) -> Result<Vec<Entry>, FtpsError> {
        let res = self.with(|c| {
            let path = if dir.is_empty() { "." } else { dir };
            let (lines, mlsd) = if c.mlsd {
                (c.ftp.mlsd(Some(path))?, true)
            } else {
                (c.ftp.list(Some(path))?, false)
            };
            Ok(parse_listing(&lines, mlsd))
        });
        match res {
            Err(FtpsError::Refused(_)) => Ok(Vec::new()),
            other => other,
        }
    }

    /// Every file under `dir`, with paths relative to the root and sizes.
    pub fn list_files_recursive(&self, dir: &str) -> Result<Vec<(String, u64)>, FtpsError> {
        let mut out = Vec::new();
        let mut todo = vec![dir.trim_end_matches('/').to_owned()];
        while let Some(d) = todo.pop() {
            for e in self.list(&d)? {
                let path = if d.is_empty() {
                    e.name.clone()
                } else {
                    format!("{d}/{}", e.name)
                };
                if e.is_dir {
                    todo.push(path);
                } else if !e.name.starts_with(TMP_PREFIX) {
                    out.push((path, e.size));
                }
            }
        }
        Ok(out)
    }

    /// The file's size, `None` when it doesn't exist.
    pub fn size(&self, path: &str) -> Result<Option<u64>, FtpsError> {
        match self.with(|c| c.ftp.size(path)) {
            Ok(n) => Ok(Some(n as u64)),
            Err(FtpsError::Refused(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The whole file, `None` when it doesn't exist.
    pub fn read(&self, path: &str) -> Result<Option<Vec<u8>>, FtpsError> {
        let res = self.with(|c| {
            let mut s = c.ftp.retr_as_stream(path)?;
            let mut buf = Vec::new();
            if let Err(e) = s.read_to_end(&mut buf) {
                c.broken = true;
                return Err(FtpError::ConnectionError(e));
            }
            s.finish()?;
            Ok(buf)
        });
        match res {
            Ok(b) => Ok(Some(b)),
            Err(FtpsError::Refused(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// `len` bytes of the file from `offset`.
    pub fn read_range(&self, path: &str, offset: u64, len: u64) -> Result<Vec<u8>, FtpsError> {
        /// Bytes after the range still read to end the transfer cleanly;
        /// with more left the connection is closed instead (`ABOR` races
        /// with transfers that already finished on many servers).
        const DRAIN: u64 = 2 * 1024 * 1024;
        self.with(|c| {
            let off = usize::try_from(offset).unwrap_or(usize::MAX);
            c.ftp.resume_transfer(off)?;
            let mut s = c.ftp.retr_as_stream(path)?;
            let mut buf = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
            if let Err(e) = (&mut s).take(len).read_to_end(&mut buf) {
                c.broken = true;
                return Err(FtpError::ConnectionError(e));
            }
            if (buf.len() as u64) < len {
                s.finish()?;
                return Err(FtpError::ConnectionError(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    format!("{path} is shorter than expected"),
                )));
            }
            match std::io::copy(&mut (&mut s).take(DRAIN + 1), &mut std::io::sink()) {
                Ok(n) if n <= DRAIN => s.finish()?,
                _ => c.broken = true,
            }
            Ok(buf)
        })
    }

    /// Makes `dir` and its parents (relative to the root).
    pub fn create_dir(&self, dir: &str) -> Result<(), FtpsError> {
        let dir = dir.trim_matches('/');
        if dir.is_empty() || lock(&self.dirs).contains(dir) {
            return Ok(());
        }
        self.with(|c| {
            let mut path = String::new();
            for seg in dir.split('/') {
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(seg);
                if lock(&self.dirs).contains(&path) {
                    continue;
                }
                match c.ftp.mkdir(&path) {
                    // 550/521: it's already there (or can't be made, which
                    // the upload then reports).
                    Ok(()) | Err(FtpError::UnexpectedResponse(_)) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        })?;
        let mut known = lock(&self.dirs);
        let mut path = String::new();
        for seg in dir.split('/') {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(seg);
            known.insert(path.clone());
        }
        Ok(())
    }

    /// Writes (or replaces) a file: uploads to a temporary name next to it,
    /// then renames it into place.
    pub fn write(&self, path: &str, bytes: &[u8]) -> Result<(), FtpsError> {
        self.write_watched(path, bytes, &())
    }

    /// [`Ftps::write`], telling `watch` how far it is and stopping with
    /// [`FtpsError::Stopped`] when it says so.
    pub fn write_watched(
        &self,
        path: &str,
        bytes: &[u8],
        watch: &dyn UploadWatch,
    ) -> Result<(), FtpsError> {
        let (dir, name) = match path.rsplit_once('/') {
            Some((d, n)) => (d, n),
            None => ("", path),
        };
        self.create_dir(dir)?;
        let tmp_name = format!("{TMP_PREFIX}{:016x}-{name}", fastrand::u64(..));
        let tmp = if dir.is_empty() {
            tmp_name
        } else {
            format!("{dir}/{tmp_name}")
        };
        let res = self.with_attempts(ATTEMPTS, watch, |c| {
            let mut s = c.ftp.put_with_stream(&tmp)?;
            let mut sent = 0;
            for chunk in bytes.chunks(CHUNK) {
                if let Some(t) = &self.throttle {
                    t.take(chunk.len());
                }
                if watch.stopped() {
                    // Mid-transfer, so the connection can't be used again.
                    c.broken = true;
                    return Err(FtpError::ConnectionError(std::io::Error::other("stopped")));
                }
                if let Err(e) = s.write_all(chunk) {
                    c.broken = true;
                    return Err(FtpError::ConnectionError(e));
                }
                sent += chunk.len() as u64;
                watch.sent(sent);
            }
            s.finish()?;
            match c.ftp.rename(tmp.as_str(), path) {
                Ok(()) => Ok(()),
                // Some servers won't rename onto an existing file.
                Err(FtpError::UnexpectedResponse(_)) => {
                    let _ = c.ftp.rm(path);
                    c.ftp.rename(tmp.as_str(), path)
                }
                Err(e) => Err(e),
            }
        });
        if let Err(e) = &res {
            // Someone waits for a stopped upload: try the clean-up once.
            let attempts = if *e == FtpsError::Stopped {
                1
            } else {
                ATTEMPTS
            };
            let _ = self.with_attempts(attempts, &(), |c| c.ftp.rm(&tmp));
        }
        res
    }

    /// Removes a file; a missing file is fine.
    pub fn delete(&self, path: &str) -> Result<(), FtpsError> {
        match self.with(|c| c.ftp.rm(path)) {
            Ok(()) | Err(FtpsError::Refused(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }
}

/// Parses `MLSD` or `LIST` lines, skipping `.`, `..` and lines it can't
/// read.
fn parse_listing(lines: &[String], mlsd: bool) -> Vec<Entry> {
    lines
        .iter()
        .filter_map(|l| {
            let l = l.trim_end_matches(['\r', '\n']);
            let f: File = if mlsd {
                // `cdir`/`pdir` entries are the folder itself and its parent.
                let facts = l.split(' ').next().unwrap_or("").to_ascii_lowercase();
                if facts.contains("type=cdir") || facts.contains("type=pdir") {
                    return None;
                }
                ListParser::parse_mlsd(l).ok()?
            } else {
                ListParser::parse_posix(l)
                    .or_else(|_| ListParser::parse_dos(l))
                    .ok()?
            };
            let name = f.name().rsplit('/').next().unwrap_or("").to_owned();
            if name.is_empty() || name == "." || name == ".." {
                return None;
            }
            Some(Entry {
                name,
                is_dir: f.is_directory(),
                size: f.size() as u64,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_compare_loosely() {
        let fp = fingerprint(b"cert");
        assert_eq!(fp.len(), 32 * 3 - 1);
        assert!(same_fingerprint(&fp, &fp.to_lowercase().replace(':', " ")));
        assert!(!same_fingerprint(&fp, &fingerprint(b"other")));
        assert!(!same_fingerprint("", ""));
    }

    #[test]
    fn parses_mlsd_and_list() {
        let mlsd = vec![
            "type=cdir;modify=20261209120000; .".to_owned(),
            "type=pdir;modify=20261209120000; ..".to_owned(),
            "type=dir;modify=20261209120000; data".to_owned(),
            "type=file;size=42;modify=20261209120000; config".to_owned(),
        ];
        assert_eq!(
            parse_listing(&mlsd, true),
            vec![
                Entry {
                    name: "data".into(),
                    is_dir: true,
                    size: 0
                },
                Entry {
                    name: "config".into(),
                    is_dir: false,
                    size: 42
                },
            ]
        );
        let list = vec![
            "drwxr-xr-x    2 1000     1000         4096 Dec 09 12:00 keys".to_owned(),
            "-rw-r--r--    1 1000     1000          155 Dec 09 12:00 config".to_owned(),
        ];
        let got = parse_listing(&list, false);
        assert_eq!(got.len(), 2);
        assert!(got[0].is_dir && got[0].name == "keys");
        assert_eq!((got[1].name.as_str(), got[1].size), ("config", 155));
    }

    #[test]
    fn throttle_waits_once_the_burst_is_spent() {
        let t = Throttle::new(64 * 1024);
        let start = Instant::now();
        t.take(64 * 1024); // the burst
        t.take(16 * 1024); // a quarter second more
        assert!(start.elapsed() >= Duration::from_millis(200));
    }
}
