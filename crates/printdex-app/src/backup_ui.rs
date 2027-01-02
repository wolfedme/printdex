//! Backups in Settings › Backup & sync: per-library model switches,
//! schedule, history and running jobs, and the address fields that places
//! and the restore wizard share. Setting a place up is in `places_ui.rs`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use iced::Task;
use printdex_core::backup::{
    Attention, BackupConfig, BackupKind, BackupRun, BackupScheduler, BackupScope, ModelSchedule,
    Target, TargetConfig, TargetSecrets,
};
use printdex_core::{BackupError, CoreError, LibraryId};

use crate::app::{App, Message};
use crate::i18n::t;

/// How many past jobs the history shows.
pub const HISTORY: u32 = 50;

/// Upload limits offered for remote targets, in KiB/s (`None`: no limit).
pub const UPLOAD_LIMITS: [Option<u32>; 5] = [
    None,
    Some(1024),
    Some(5 * 1024),
    Some(10 * 1024),
    Some(50 * 1024),
];

/// A kind of backup target, as picked in the setup form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    S3,
    WebDav,
    Sftp,
    Ftps,
}

/// The target kinds this system offers: SFTP uses the system's ssh, which
/// Printdex doesn't support on Windows.
pub fn target_kinds(windows: bool) -> Vec<Kind> {
    let mut kinds = vec![Kind::Folder, Kind::S3, Kind::WebDav];
    if !windows {
        kinds.push(Kind::Sftp);
    }
    kinds.push(Kind::Ftps);
    kinds
}

/// Whether `t` needs a secret besides the passphrase (S3 secret key,
/// WebDAV or FTPS password).
pub fn needs_secret(t: &Target) -> bool {
    matches!(
        t,
        Target::S3 { .. } | Target::WebDav { .. } | Target::Ftps { .. }
    )
}

/// Default FTPS ports: explicit (`AUTH TLS`) and implicit TLS.
pub const FTPS_PORT: &str = "21";
pub const FTPS_IMPLICIT_PORT: &str = "990";
const SFTP_PORT: &str = "22";

/// A text field of the setup form or the secrets prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Path,
    Endpoint,
    Bucket,
    Region,
    KeyId,
    Prefix,
    Url,
    User,
    Host,
    Port,
    SftpPath,
    KeyFile,
    Secret,
    Passphrase,
    Passphrase2,
    /// FTPS TLS mode: "implicit" or "explicit" (a choice, not typed).
    FtpsMode,
    /// FTPS certificate the user trusts: its fingerprint, "" to forget it.
    TrustedCert,
}

/// Where something is stored, and the login and passphrase for it.
#[derive(Clone, Default)]
pub struct Form {
    pub kind: Option<Kind>,
    pub path: String,
    pub endpoint: String,
    pub bucket: String,
    pub region: String,
    pub key_id: String,
    pub prefix: String,
    pub url: String,
    pub user: String,
    pub host: String,
    pub port: String,
    pub sftp_path: String,
    pub key_file: String,
    /// FTPS with TLS from the first byte (port 990) instead of `AUTH TLS`.
    pub implicit: bool,
    /// Fingerprint of an FTPS certificate the user chose to trust.
    pub trusted_cert: Option<String>,
    /// Fingerprint of the certificate the last test refused (offered to
    /// trust).
    pub untrusted: Option<String>,
    pub secret: String,
    pub encrypted: bool,
    pub passphrase: String,
    pub passphrase2: String,
    /// "I understand a lost passphrase can't be recovered."
    pub ack: bool,
    /// Keep the secrets in the OS credential store.
    pub remember: bool,
}

impl Form {
    /// A fresh form for a folder.
    pub fn new() -> Form {
        let mut f = Form {
            remember: true,
            port: SFTP_PORT.into(),
            ..Form::default()
        };
        f.set_kind(Kind::Folder);
        f
    }

    /// Encryption starts on for remote targets and off for folders.
    pub fn set_kind(&mut self, kind: Kind) {
        self.kind = Some(kind);
        self.encrypted = kind != Kind::Folder;
        // Keep a typed port, but swap the other protocol's default.
        let port = self.port.trim();
        match kind {
            Kind::Ftps if port.is_empty() || port == SFTP_PORT => {
                self.port = if self.implicit {
                    FTPS_IMPLICIT_PORT
                } else {
                    FTPS_PORT
                }
                .into();
            }
            Kind::Sftp if port.is_empty() || port == FTPS_PORT || port == FTPS_IMPLICIT_PORT => {
                self.port = SFTP_PORT.into();
            }
            _ => {}
        }
    }

    /// Remembers the fingerprint of a certificate a test refused, so the
    /// form can offer to trust it.
    pub fn note_error(&mut self, e: &CoreError) {
        self.untrusted = match e {
            CoreError::Backup(BackupError::UntrustedCertificate(fp))
            | CoreError::Sync(printdex_core::SyncError::UntrustedCertificate(fp)) => {
                Some(fp.clone())
            }
            _ => None,
        };
    }

    fn field(&mut self, field: Field) -> Option<&mut String> {
        Some(match field {
            Field::Path => &mut self.path,
            Field::Endpoint => &mut self.endpoint,
            Field::Bucket => &mut self.bucket,
            Field::Region => &mut self.region,
            Field::KeyId => &mut self.key_id,
            Field::Prefix => &mut self.prefix,
            Field::Url => &mut self.url,
            Field::User => &mut self.user,
            Field::Host => &mut self.host,
            Field::Port => &mut self.port,
            Field::SftpPath => &mut self.sftp_path,
            Field::KeyFile => &mut self.key_file,
            Field::Secret => &mut self.secret,
            Field::Passphrase => &mut self.passphrase,
            Field::Passphrase2 => &mut self.passphrase2,
            // Not typed text: handled in `set`.
            Field::FtpsMode | Field::TrustedCert => return None,
        })
    }

    pub fn set(&mut self, field: Field, value: String) {
        match field {
            Field::FtpsMode => {
                self.implicit = value == "implicit";
                let port = self.port.trim();
                if port.is_empty() || port == FTPS_PORT || port == FTPS_IMPLICIT_PORT {
                    self.port = if self.implicit {
                        FTPS_IMPLICIT_PORT
                    } else {
                        FTPS_PORT
                    }
                    .into();
                }
                return;
            }
            Field::TrustedCert => {
                self.trusted_cert = Some(value).filter(|v| !v.trim().is_empty());
                self.untrusted = None;
                return;
            }
            // A trusted certificate belongs to one server.
            Field::Host | Field::Port => {
                self.trusted_cert = None;
                self.untrusted = None;
            }
            _ => {}
        }
        if let Some(slot) = self.field(field) {
            *slot = value;
        }
    }

    /// The target the form describes, when every required field is filled.
    pub fn target(&self) -> Option<Target> {
        let filled = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_owned());
        Some(match self.kind? {
            Kind::Folder => Target::Folder {
                path: PathBuf::from(filled(&self.path)?),
            },
            Kind::S3 => Target::S3 {
                endpoint: filled(&self.endpoint)?,
                bucket: filled(&self.bucket)?,
                region: filled(&self.region).unwrap_or_else(|| "auto".into()),
                key_id: filled(&self.key_id)?,
                prefix: self.prefix.trim().trim_matches('/').to_owned(),
            },
            Kind::WebDav => Target::WebDav {
                url: filled(&self.url)?,
                user: filled(&self.user)?,
            },
            Kind::Sftp => Target::Sftp {
                host: filled(&self.host)?,
                port: self.port.trim().parse().ok()?,
                user: filled(&self.user)?,
                path: filled(&self.sftp_path)?,
                key_file: filled(&self.key_file).map(PathBuf::from),
            },
            Kind::Ftps => Target::Ftps {
                host: filled(&self.host)?,
                port: self.port.trim().parse().ok().filter(|p| *p > 0)?,
                user: filled(&self.user)?,
                path: self.sftp_path.trim().to_owned(),
                implicit: self.implicit,
                trusted_cert: self.trusted_cert.clone(),
            },
        })
    }

    pub fn secrets(&self) -> TargetSecrets {
        let remote_secret = self.target().is_some_and(|t| needs_secret(&t));
        TargetSecrets {
            secret: remote_secret.then(|| self.secret.clone()),
            passphrase: if self.encrypted {
                self.passphrase.clone()
            } else {
                String::new()
            },
        }
    }

    /// Why the form can't be tested yet (`None`: it can).
    pub fn test_blocker(&self) -> Option<String> {
        let target = self.target()?;
        if needs_secret(&target) && self.secret.is_empty() {
            return Some(t("backup-need-secret"));
        }
        None
    }
}

/// A backup job in progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Running {
    pub kind: BackupKind,
    pub done: u64,
    pub total: u64,
}

/// The sidebar footer line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusLine {
    /// Set up, nothing backed up yet.
    Idle,
    /// A job runs; the percentage when known.
    Running(Option<u8>),
    /// When the last data backup finished (unix ms).
    Last(i64),
    NeedsAttention,
}

/// What the backup section loads from the engine.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub config: BackupConfig,
    pub runs: Vec<BackupRun>,
    pub secrets_known: bool,
    pub persistent: bool,
    pub estimates: HashMap<LibraryId, u64>,
}

#[derive(Default)]
pub struct BackupUi {
    pub config: Option<BackupConfig>,
    pub runs: Vec<BackupRun>,
    /// Repository size on the target, once measured.
    pub size: Option<u64>,
    /// Bytes of each library's files (what a first model backup reads).
    pub estimates: HashMap<LibraryId, u64>,
    pub running: Option<Running>,
    /// "Back up now" was pressed and its jobs haven't all ended.
    pub requested: bool,
    /// Cancel was pressed and the job hasn't stopped yet.
    pub cancelling: bool,
    pub attention: Vec<Attention>,
    /// The library whose model switch waits for "Back up models".
    pub confirm_models: Option<LibraryId>,
    /// Whether the target's secrets are known (else the prompt shows).
    pub secrets_known: bool,
    /// Whether "Remember on this computer" survives a restart here.
    pub persistent: bool,
    /// The open "add a passphrase" form.
    pub passphrase: Option<crate::passphrase::PassphraseForm>,
    pub error: Option<String>,
    pub scheduler: Option<Arc<BackupScheduler>>,
}

impl BackupUi {
    pub fn target(&self) -> Option<&TargetConfig> {
        self.config.as_ref().and_then(|c| c.targets.first())
    }

    /// When the last data backup finished well.
    pub fn last_ok(&self) -> Option<i64> {
        self.runs
            .iter()
            .filter(|r| r.kind == "data" && r.result == "ok")
            .filter_map(|r| r.finished_at)
            .max()
    }

    /// Whether a backup runs or is about to.
    pub fn busy(&self) -> bool {
        self.running.is_some() || self.requested
    }

    /// The sidebar line; `None` while backups aren't set up.
    pub fn status_line(&self) -> Option<StatusLine> {
        self.target()?;
        if let Some(r) = self.running {
            let pct = (r.total > 0)
                .then(|| u8::try_from((r.done.min(r.total) * 100) / r.total).unwrap_or(100));
            return Some(StatusLine::Running(pct));
        }
        if self.requested {
            return Some(StatusLine::Running(None));
        }
        if !self.secrets_known || !self.attention.is_empty() {
            return Some(StatusLine::NeedsAttention);
        }
        Some(self.last_ok().map_or(StatusLine::Idle, StatusLine::Last))
    }
}

#[derive(Clone, Debug)]
pub enum Bx {
    Loaded(Result<Loaded, Arc<CoreError>>),
    SchedulerStarted(Arc<BackupScheduler>),
    Size(Result<Option<u64>, Arc<CoreError>>),
    Models(LibraryId, bool),
    ConfirmModels,
    CancelModels,
    ModelSchedule(ModelSchedule),
    UploadLimit(Option<u32>),
    ConfigSaved(Result<BackupConfig, Arc<CoreError>>),
    BackUpNow,
    Cancel,
    Ran(Result<(), Arc<CoreError>>),
    DismissError,
}

/// What the user can do about a backup error.
pub fn backup_error_text(e: &BackupError) -> String {
    match e {
        BackupError::WrongPassphrase => t("backup-error-passphrase"),
        BackupError::Credentials => t("backup-error-credentials"),
        BackupError::Unreachable(_) => t("backup-error-unreachable"),
        BackupError::Full => t("backup-error-full"),
        BackupError::ReadOnly => t("backup-error-read-only"),
        BackupError::TargetInvalid => t("backup-error-invalid"),
        BackupError::UntrustedCertificate(_) => t("backup-error-untrusted-cert"),
        BackupError::Unsupported => t("backup-error-unsupported"),
        BackupError::NotConfigured => t("backup-error-not-configured"),
        BackupError::SecretsNeeded => t("backup-error-secrets"),
        BackupError::NoRepository => t("backup-error-no-repository"),
        BackupError::SnapshotNotFound => t("backup-error-snapshot"),
        BackupError::CheckFailed(_) => t("backup-error-check"),
        BackupError::Repository(_) => t("error-other"),
    }
}

pub(crate) fn err_text(e: &CoreError) -> String {
    match e {
        CoreError::Backup(b) => backup_error_text(b),
        CoreError::Cancelled => t("backup-cancelled"),
        other => crate::app::error_text(other),
    }
}

impl App {
    /// Loads the places, then the backup settings, history and size
    /// estimates.
    pub(crate) fn load_backup(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let backup = Task::perform(
            async move {
                let config = engine.backup_config().await?;
                let runs = engine.backup_runs(HISTORY).await?;
                let secrets_known = config
                    .targets
                    .first()
                    .is_none_or(|t| engine.target_secrets_known(t));
                let mut estimates = HashMap::new();
                for lib in engine.libraries().await? {
                    estimates.insert(lib.id, engine.estimate_models(lib.id).await?);
                }
                Ok(Loaded {
                    config,
                    runs,
                    secrets_known,
                    persistent: engine.secrets_persistent(),
                    estimates,
                })
            },
            |r: Result<_, CoreError>| Message::Backup(Bx::Loaded(r.map_err(Arc::new))),
        );
        Task::batch([self.load_sync(), backup])
    }

    fn measure_backup(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        if self.backup.target().is_none() || !self.backup.secrets_known {
            return Task::none();
        }
        Task::perform(
            async move { engine.backup_size().await.map_err(Arc::new) },
            |r| Message::Backup(Bx::Size(r)),
        )
    }

    /// Starts unattended backups and loads the section (once the engine
    /// is open).
    pub(crate) fn start_backups(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        if let Some(dir) = &self.options.config_dir {
            engine.set_backup_files(vec![
                dir.join(crate::settings::FILE_NAME),
                dir.join(crate::apps::FILE_NAME),
            ]);
        }
        // The scheduler spawns tasks, so it starts on the runtime.
        let start = Task::perform(
            async move { Arc::new(engine.start_backup_scheduler()) },
            |s| Message::Backup(Bx::SchedulerStarted(s)),
        );
        Task::batch([start, self.load_backup()])
    }

    fn save_backup_config(&self, config: BackupConfig) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { engine.configure_backup(config).await.map_err(Arc::new) },
            |r| Message::Backup(Bx::ConfigSaved(r)),
        )
    }

    /// Changes the stored config right away and saves it.
    fn change_config(&mut self, f: impl FnOnce(&mut BackupConfig)) -> Task<Message> {
        let Some(config) = self.backup.config.as_mut() else {
            return Task::none();
        };
        f(config);
        let config = config.clone();
        self.save_backup_config(config)
    }

    pub(crate) fn back_up_now(&mut self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        if self.backup.busy() {
            return Task::none();
        }
        self.backup.error = None;
        // Shown at once: the first job only starts after its files are
        // copied aside.
        self.backup.requested = true;
        Task::perform(
            async move {
                engine
                    .backup_now(BackupScope::All)
                    .await
                    .map(|_| ())
                    .map_err(Arc::new)
            },
            |r| Message::Backup(Bx::Ran(r)),
        )
    }

    pub fn on_backup(&mut self, msg: Bx) -> Task<Message> {
        match msg {
            Bx::Loaded(Ok(l)) => {
                self.backup.config = Some(l.config);
                self.backup.runs = l.runs;
                self.backup.secrets_known = l.secrets_known;
                self.backup.persistent = l.persistent;
                self.backup.estimates = l.estimates;
                if let Some(engine) = &self.engine {
                    self.backup.attention = engine.backup_attention();
                }
                self.measure_backup()
            }
            Bx::Loaded(Err(e)) | Bx::Size(Err(e)) => {
                tracing::warn!(error = %e, "backup status");
                Task::none()
            }
            Bx::SchedulerStarted(s) => {
                self.backup.scheduler = Some(s);
                Task::none()
            }
            Bx::Size(Ok(size)) => {
                self.backup.size = size;
                Task::none()
            }
            Bx::Models(lib, true) => {
                // Turning a library on uploads its files: ask first.
                self.backup.confirm_models = Some(lib);
                Task::none()
            }
            Bx::Models(lib, false) => {
                self.backup.confirm_models = None;
                self.change_config(|c| set_models(c, lib, false))
            }
            Bx::ConfirmModels => match self.backup.confirm_models.take() {
                Some(lib) => self.change_config(|c| set_models(c, lib, true)),
                None => Task::none(),
            },
            Bx::CancelModels => {
                self.backup.confirm_models = None;
                Task::none()
            }
            Bx::ModelSchedule(s) => self.change_config(|c| c.schedule.models = s),
            Bx::UploadLimit(l) => self.change_config(|c| c.schedule.upload_limit_kib = l),
            Bx::ConfigSaved(Ok(config)) => {
                self.backup.config = Some(config);
                Task::none()
            }
            Bx::ConfigSaved(Err(e)) => {
                self.backup.error = Some(err_text(&e));
                self.load_backup()
            }
            Bx::BackUpNow => self.back_up_now(),
            Bx::Cancel => {
                if let Some(engine) = &self.engine {
                    self.backup.cancelling = self.backup.running.is_some();
                    engine.cancel_backup();
                }
                Task::none()
            }
            Bx::Ran(Ok(())) => {
                self.backup.requested = false;
                Task::none()
            }
            Bx::Ran(Err(e)) => {
                self.backup.requested = false;
                if !matches!(*e, CoreError::Cancelled) {
                    self.backup.error = Some(err_text(&e));
                }
                self.load_backup()
            }
            Bx::DismissError => {
                self.backup.error = None;
                Task::none()
            }
        }
    }

    /// Events were lost: a backup whose end was among them is over.
    pub(crate) fn backup_events_lost(&mut self) -> Task<Message> {
        let over = self.backup.running.is_some()
            && self.engine.as_ref().is_some_and(|e| !e.backup_running());
        if !over {
            return Task::none();
        }
        self.backup.running = None;
        self.backup.cancelling = false;
        self.load_backup()
    }

    /// Engine events about backups.
    pub(crate) fn on_backup_event(&mut self, event: printdex_core::EngineEvent) -> Task<Message> {
        use printdex_core::EngineEvent as E;
        match event {
            E::BackupStarted { kind } => {
                self.backup.cancelling = false;
                self.backup.running = Some(Running {
                    kind,
                    done: 0,
                    total: 0,
                });
                Task::none()
            }
            E::BackupProgress { kind, done, total } => {
                self.backup.running = Some(Running { kind, done, total });
                Task::none()
            }
            E::BackupFinished { .. } => {
                self.backup.running = None;
                self.backup.cancelling = false;
                self.load_backup()
            }
            E::BackupFailed { error, .. } => {
                self.backup.running = None;
                self.backup.cancelling = false;
                if matches!(
                    *error,
                    CoreError::Backup(BackupError::SecretsNeeded | BackupError::WrongPassphrase)
                ) {
                    self.backup.secrets_known = false;
                }
                self.load_backup()
            }
            E::BackupNeedsAttention(list) => {
                self.backup.attention = list;
                self.load_sync()
            }
            _ => Task::none(),
        }
    }
}

/// Sets `lib`'s model switch in `config`.
pub(crate) fn set_models(config: &mut BackupConfig, lib: LibraryId, on: bool) {
    match config.libraries.iter_mut().find(|(id, _)| *id == lib) {
        Some(entry) => entry.1 = on,
        None => config.libraries.push((lib, on)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        App::new(crate::app::Options::in_memory(PathBuf::from(
            "/nonexistent",
        )))
    }

    fn configured(a: &mut App) {
        a.backup.config = Some(BackupConfig {
            targets: vec![TargetConfig {
                id: 1,
                target: Target::Folder {
                    path: "/backups".into(),
                },
                encrypted: false,
            }],
            ..BackupConfig::default()
        });
        a.backup.secrets_known = true;
    }

    #[test]
    fn first_model_backup_needs_confirm() {
        let mut a = app();
        configured(&mut a);
        let lib = LibraryId(printdex_core::ids::Uuid::nil());
        let _ = a.on_backup(Bx::Models(lib, true));
        // Nothing is switched on until the user confirms.
        assert_eq!(a.backup.confirm_models, Some(lib));
        assert!(!a.backup.config.as_ref().unwrap().models_on(lib));
        let _ = a.on_backup(Bx::CancelModels);
        assert!(!a.backup.config.as_ref().unwrap().models_on(lib));
        let _ = a.on_backup(Bx::Models(lib, true));
        let _ = a.on_backup(Bx::ConfirmModels);
        assert!(a.backup.config.as_ref().unwrap().models_on(lib));
        assert_eq!(a.backup.confirm_models, None);
        // Switching off needs no confirmation.
        let _ = a.on_backup(Bx::Models(lib, false));
        assert!(!a.backup.config.as_ref().unwrap().models_on(lib));
    }

    #[test]
    fn status_line_states() {
        let mut a = app();
        assert_eq!(a.backup.status_line(), None);
        configured(&mut a);
        assert_eq!(a.backup.status_line(), Some(StatusLine::Idle));
        let _ = a.on_backup_event(printdex_core::EngineEvent::BackupStarted {
            kind: BackupKind::Data,
        });
        assert_eq!(a.backup.status_line(), Some(StatusLine::Running(None)));
        let _ = a.on_backup_event(printdex_core::EngineEvent::BackupProgress {
            kind: BackupKind::Data,
            done: 42,
            total: 100,
        });
        assert_eq!(a.backup.status_line(), Some(StatusLine::Running(Some(42))));
        let _ = a.on_backup_event(printdex_core::EngineEvent::BackupFinished {
            kind: BackupKind::Data,
            snapshot: None,
        });
        a.backup.runs = vec![BackupRun {
            id: 1,
            kind: "data".into(),
            library_id: None,
            started_at: 1_000,
            finished_at: Some(2_000),
            result: "ok".into(),
            bytes_added: 10,
            error: None,
        }];
        assert_eq!(a.backup.status_line(), Some(StatusLine::Last(2_000)));
        let _ = a.on_backup_event(printdex_core::EngineEvent::BackupNeedsAttention(vec![
            Attention::TargetFull,
        ]));
        assert_eq!(a.backup.status_line(), Some(StatusLine::NeedsAttention));
        a.backup.attention.clear();
        a.backup.secrets_known = false;
        assert_eq!(a.backup.status_line(), Some(StatusLine::NeedsAttention));
    }

    #[tokio::test]
    async fn back_up_now_and_cancel_answer_at_once() {
        use printdex_core::EngineEvent as E;
        let mut a = app();
        configured(&mut a);
        let dir = tempfile::tempdir().unwrap();
        a.engine = Some(printdex_core::Engine::open(dir.path()).await.unwrap());
        let _ = a.on_backup(Bx::BackUpNow);
        assert!(a.backup.busy());
        assert_eq!(a.backup.status_line(), Some(StatusLine::Running(None)));
        // There is no job to stop yet.
        let _ = a.on_backup(Bx::Cancel);
        assert!(!a.backup.cancelling);

        let kind = BackupKind::Data;
        let _ = a.on_backup_event(E::BackupStarted { kind });
        let _ = a.on_backup(Bx::Cancel);
        assert!(a.backup.cancelling);
        // Progress still on its way doesn't bring the Cancel button back.
        let _ = a.on_backup_event(E::BackupProgress {
            kind,
            done: 1,
            total: 2,
        });
        assert!(a.backup.cancelling);
        let error = Arc::new(CoreError::Cancelled);
        let _ = a.on_backup_event(E::BackupFailed {
            kind,
            error: error.clone(),
        });
        let _ = a.on_backup(Bx::Ran(Err(error)));
        assert!(!a.backup.busy() && !a.backup.cancelling);

        // The end of a job was lost: no backup stays "running" for good.
        let _ = a.on_backup_event(E::BackupStarted { kind });
        let _ = a.backup_events_lost();
        assert!(!a.backup.busy());
    }

    #[test]
    fn sftp_hidden_on_windows() {
        assert!(!target_kinds(true).contains(&Kind::Sftp));
        assert!(target_kinds(false).contains(&Kind::Sftp));
        // FTPS works everywhere.
        assert!(target_kinds(true).contains(&Kind::Ftps));
        assert!(target_kinds(false).contains(&Kind::Ftps));
        assert_eq!(target_kinds(true).len(), 4);
    }

    #[test]
    fn ftps_form_builds_its_target() {
        let mut f = Form::new();
        f.set_kind(Kind::Ftps);
        assert_eq!(f.port, "21");
        assert!(f.encrypted);
        f.set(Field::Host, "nas.local".into());
        f.set(Field::User, "max".into());
        f.set(Field::FtpsMode, "implicit".into());
        assert_eq!(f.port, "990");
        assert_eq!(
            f.target(),
            Some(Target::Ftps {
                host: "nas.local".into(),
                port: 990,
                user: "max".into(),
                path: String::new(),
                implicit: true,
                trusted_cert: None,
            })
        );
        // A password is needed before testing.
        assert!(f.test_blocker().is_some());
        f.set(Field::Secret, "pw".into());
        assert!(f.test_blocker().is_none());
        assert_eq!(f.secrets().secret.as_deref(), Some("pw"));
        // A typed port survives the mode switch.
        f.set(Field::Port, "2121".into());
        f.set(Field::FtpsMode, "explicit".into());
        assert_eq!(f.port, "2121");
        // Switching to SFTP takes its default port only over FTPS defaults.
        f.set(Field::Port, "21".into());
        f.set_kind(Kind::Sftp);
        assert_eq!(f.port, "22");
    }

    #[test]
    fn ftps_trusts_a_refused_certificate_for_one_server() {
        let mut f = Form::new();
        f.set_kind(Kind::Ftps);
        for (fld, v) in [
            (Field::Host, "nas"),
            (Field::User, "u"),
            (Field::Secret, "p"),
        ] {
            f.set(fld, v.into());
        }
        f.note_error(&CoreError::Backup(BackupError::UntrustedCertificate(
            "AA:BB".into(),
        )));
        assert_eq!(f.untrusted.as_deref(), Some("AA:BB"));
        f.set(Field::TrustedCert, "AA:BB".into());
        assert_eq!(f.untrusted, None);
        assert!(matches!(
            f.target(),
            Some(Target::Ftps { trusted_cert: Some(fp), .. }) if fp == "AA:BB"
        ));
        // Another error clears the offer; another server forgets the trust.
        f.note_error(&CoreError::Backup(BackupError::Credentials));
        assert_eq!(f.untrusted, None);
        f.set(Field::Host, "other".into());
        assert_eq!(f.trusted_cert, None);
        f.set(Field::TrustedCert, "AA:BB".into());
        f.set(Field::TrustedCert, String::new());
        assert_eq!(f.trusted_cert, None);
    }
}
