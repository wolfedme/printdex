//! Engine error type.
//!
//! Variants carry codes and data, not sentences, so a UI can translate them.
//! The `Display` text is for logs and the CLI only.

use std::path::PathBuf;

use crate::ids::LibraryId;

/// Every error the engine can return.
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("library not found: {0}")]
    LibraryNotFound(LibraryId),
    #[error("not a usable library folder: {}", .0.display())]
    LibraryPathInvalid(PathBuf),
    #[error("library overlaps an existing library at {}", existing.display())]
    LibraryOverlaps { existing: PathBuf },
    #[error("library name is empty")]
    LibraryNameInvalid,
    #[error("library folder is offline or unreadable: {}", .0.display())]
    LibraryOffline(PathBuf),
    #[error("library is read-only: {0}")]
    LibraryReadOnly(LibraryId),
    #[error("library is already being scanned: {0}")]
    AlreadyScanning(LibraryId),
    #[error("tag is empty or too long")]
    TagInvalid,
    #[error("collection name is empty or too long")]
    CollectionNameInvalid,
    #[error("a collection with this name exists")]
    CollectionExists,
    #[error("collection not found")]
    CollectionNotFound,
    #[error("model not found")]
    ModelNotFound,
    #[error("attempt not found")]
    AttemptNotFound,
    #[error("filament not found")]
    FilamentNotFound,
    #[error("spool not found")]
    SpoolNotFound,
    /// Logged prints used this spool (or a spool of this filament); mark
    /// it used up instead.
    #[error("prints used this spool")]
    SpoolInUse,
    /// A filament or spool field is empty, too long or out of range.
    #[error("filament {0} is not valid")]
    FilamentValueInvalid(&'static str),
    #[error("printer not found")]
    PrinterNotFound,
    #[error("maintenance job not found")]
    JobNotFound,
    /// A printer or job field is empty, too long or out of range.
    #[error("printer {0} is not valid")]
    PrinterValueInvalid(&'static str),
    #[error("source link must start with http:// or https://")]
    SourceInvalid,
    #[error("text is too long")]
    TextTooLong,
    #[error("{field} must be between {min} and {max}")]
    SettingOutOfRange {
        field: &'static str,
        min: f64,
        max: f64,
    },
    #[error("photo is not a supported image, too large, or one too many")]
    PhotoInvalid,
    /// The photo declares more pixels than Printdex will decode
    /// ([`crate::photos::MAX_PHOTO_PIXELS`]).
    #[error("photo is too large ({width} × {height} pixels)")]
    PhotoTooLarge { width: u32, height: u32 },
    #[error("cancelled")]
    Cancelled,
    #[error("not a usable file or folder name")]
    NameInvalid,
    #[error("something named {0} is already there")]
    NameTaken(String),
    #[error("this folder contains links, which Printdex can't move between drives")]
    HasLinks(PathBuf),
    #[error("the destination folder is offline or unreadable")]
    TargetOffline,
    /// With the library whose folder has no trash, when known.
    #[error("the system trash cannot be used here")]
    TrashUnavailable(Option<crate::LibraryId>),
    #[error("this action can no longer be undone")]
    UndoUnavailable,
    /// A slicer keeps presets in memory and writes them back, so a restore
    /// waits until it is closed.
    #[error("Close {} to restore", .0.display())]
    SlicerRunning(crate::presets::Slicer),
    #[error("slicer preset not found")]
    PresetNotFound,
    /// A preset restore was asked for something it can't do (the text
    /// says what, for the log).
    #[error("can't restore this preset: {0}")]
    PresetInvalid(&'static str),
    /// The preset's config folder is gone (uninstalled, unplugged):
    /// restoring would make a stray copy of it.
    #[error("the slicer folder {} is gone", .0.display())]
    PresetFolderGone(std::path::PathBuf),
    /// The database was last used by a newer Printdex (it has migrations
    /// this build doesn't know). Nothing was changed.
    #[error("the database at {} is from a newer Printdex", .0.display())]
    DataTooNew(PathBuf),
    /// The database file is damaged or not a database.
    #[error("the database at {} is damaged", .0.display())]
    DataCorrupt(PathBuf),
    /// The database file or its folder can't be written.
    #[error("the database at {} can't be written", .0.display())]
    DataReadOnly(PathBuf),
    /// Another Printdex already has this data folder open.
    #[error("Printdex is already open on {}", .0.display())]
    AlreadyRunning(PathBuf),
    /// The disk holding the database is full.
    #[error("the disk holding {} is full", .0.display())]
    DiskFull(PathBuf),
    #[error("i/o error at {}: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("database error: {0}")]
    Db(#[from] sqlx::Error),
    #[error("database migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("backup: {0}")]
    Backup(#[from] BackupError),
    #[error("sync: {0}")]
    Sync(#[from] SyncError),
    #[error("{0}")]
    Place(#[from] PlaceError),
}

/// Why a backup & sync place can't be used as asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlaceError {
    #[error("place not found")]
    NotFound,
    #[error("this place is already added")]
    AlreadyAdded,
    /// The new address doesn't hold this place's backup or sync data.
    #[error("the backup or sync data of this place is not at the new address")]
    NothingThere,
    #[error("a backup inside a library would be lost with it")]
    BackupInLibrary,
}

/// Why a sync could not run or a file in a sync space was skipped.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    #[error("a file in the sync space is cut short")]
    Truncated,
    #[error("a file in the sync space is damaged")]
    Corrupt,
    #[error("the sync space was written by a newer Printdex (format {0})")]
    NewerFormat(u32),
    #[error("wrong sync passphrase")]
    WrongPassphrase,
    #[error("the sync passphrase is needed")]
    PassphraseNeeded,
    #[error("the sync space cannot be written")]
    ReadOnly,
    #[error("the sync space rejected the credentials")]
    Credentials,
    #[error("the sync space cannot be reached: {0}")]
    Unreachable(String),
    /// The server's TLS certificate isn't trusted (SHA-256 fingerprint).
    #[error("the sync space's certificate is not trusted (SHA-256 {0})")]
    UntrustedCertificate(String),
    #[error("the sync space is full")]
    Full,
    #[error("sync space not found")]
    SpaceNotFound,
    #[error("this library is not linked to that sync space")]
    NotLinked,
    #[error("this library is already linked to that sync space")]
    AlreadyLinked,
    #[error("this device was seen too recently to be forgotten")]
    DeviceRecent,
    #[error("{0}")]
    Storage(String),
}

/// Why a backup or restore could not run, grouped by what the user can do
/// about it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackupError {
    #[error("wrong passphrase")]
    WrongPassphrase,
    #[error("the target rejected the credentials")]
    Credentials,
    #[error("the target cannot be reached: {0}")]
    Unreachable(String),
    #[error("the target is full")]
    Full,
    #[error("the target is read-only")]
    ReadOnly,
    #[error("the target settings are not valid")]
    TargetInvalid,
    /// The server's TLS certificate isn't trusted by the system (and isn't
    /// the one the user trusted). Carries its SHA-256 fingerprint.
    #[error("the server's certificate is not trusted (SHA-256 {0})")]
    UntrustedCertificate(String),
    #[error("this kind of target is not available on this system")]
    Unsupported,
    #[error("no backup target is set up")]
    NotConfigured,
    #[error("the passphrase or target credentials are needed")]
    SecretsNeeded,
    #[error("there is no backup at the target")]
    NoRepository,
    #[error("snapshot not found")]
    SnapshotNotFound,
    #[error("the backup check found problems: {0}")]
    CheckFailed(String),
    #[error("{0}")]
    Repository(String),
}

/// Engine result type.
pub type Result<T, E = CoreError> = std::result::Result<T, E>;
