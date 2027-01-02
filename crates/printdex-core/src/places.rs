//! Places: a folder, server or library folder that is set up once and then
//! used for backup, sync or both (backup & sync places design).
//!
//! A place owns the address, the login and one passphrase. Backup runs to
//! the place its switch is on for (one at a time), at the top of the place;
//! sync data goes into a `sync` folder next to it. Switching off or
//! removing a place never deletes files from it.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::backup::repo::probe;
use crate::backup::{Attention, Repo, RepoOptions, Target, TargetConfig, TargetSecrets};
use crate::db::places::PlaceRow;
use crate::db::{SpaceKind, SpaceRow};
use crate::engine::Engine;
use crate::error::{BackupError, CoreError, PlaceError, Result, SyncError};
use crate::ids::LibraryId;
use crate::sync::store::{FolderStore, SubStore, open_store};
use crate::sync::{
    SPACE_FILE, SpaceFile, SpaceInfo, SpaceStore, library_space_dir, lock, parse_space_file,
    space_name, target_location,
};

/// Where new sync data goes inside a place.
const SYNC_FOLDER: &str = "sync";

/// Where a place is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaceAt {
    /// A folder or server.
    Target(Target),
    /// Inside a library every computer opens (sync only: a backup there
    /// would be lost with the library).
    Library(LibraryId),
}

/// A place and what it is used for.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaceInfo {
    pub id: i64,
    pub at: PlaceAt,
    /// A short name: the folder, bucket, server or library.
    pub name: String,
    pub location: String,
    pub encrypted: bool,
    /// The Backup switch.
    pub backup: bool,
    /// The Sync switch.
    pub sync: bool,
    /// The sync data here, once sync was switched on (kept when it is
    /// switched off again).
    pub space: Option<SpaceInfo>,
    /// When the last data backup to this place finished.
    pub last_backup: Option<i64>,
    /// What has to be entered before the place can be used.
    pub missing: Missing,
}

/// Secrets that aren't known on this computer, or no longer fit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Missing {
    /// The server's password or secret key.
    pub login: bool,
    pub passphrase: bool,
}

impl Missing {
    pub fn any(self) -> bool {
        self.login || self.passphrase
    }
}

/// What a test found of one job's data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Found {
    #[default]
    Nothing,
    /// It is there, and the passphrase opens it.
    Opens,
    /// It is there, and needs another passphrase.
    Locked,
    /// It is there without a passphrase, but one was given.
    Plain,
}

/// What [`Engine::test_place`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlaceCheck {
    pub backup: Found,
    pub sync: Found,
    /// Computers that sync here.
    pub computers: usize,
}

impl PlaceCheck {
    /// Whether the passphrase doesn't fit what is there.
    pub fn refused(&self) -> bool {
        [self.backup, self.sync]
            .iter()
            .any(|f| matches!(f, Found::Locked | Found::Plain))
    }
}

/// A place that was added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaceAdded {
    pub id: i64,
    /// The login and passphrase survive a restart (false when asked not
    /// to, or when this computer couldn't store them).
    pub remembered: bool,
}

/// What switching sync on did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncStarted {
    pub space: i64,
    /// Libraries now syncing here.
    pub linked: usize,
    /// Both sides have libraries that couldn't be matched: ask.
    pub unmatched: bool,
}

/// Whether two addresses are the same folder on the same server. Login
/// details don't count.
pub fn same_location(a: &Target, b: &Target) -> bool {
    let trim = |s: &str| s.trim_matches('/').to_owned();
    match (a, b) {
        (Target::Folder { path: a }, Target::Folder { path: b }) => a == b,
        (
            Target::S3 {
                endpoint: e1,
                bucket: b1,
                prefix: p1,
                ..
            },
            Target::S3 {
                endpoint: e2,
                bucket: b2,
                prefix: p2,
                ..
            },
        ) => trim(e1) == trim(e2) && b1 == b2 && trim(p1) == trim(p2),
        (Target::WebDav { url: u1, user: a }, Target::WebDav { url: u2, user: b }) => {
            trim(u1) == trim(u2) && a == b
        }
        (
            Target::Sftp {
                host: h1,
                port: p1,
                user: a,
                path: d1,
                ..
            },
            Target::Sftp {
                host: h2,
                port: p2,
                user: b,
                path: d2,
                ..
            },
        ) => {
            // `/prints` and `prints` differ: the second is in the home folder.
            let d = |s: &str| s.trim_end_matches('/').to_owned();
            h1.eq_ignore_ascii_case(h2) && p1 == p2 && a == b && d(d1) == d(d2)
        }
        (
            Target::Ftps {
                host: h1,
                port: p1,
                user: a,
                path: d1,
                ..
            },
            Target::Ftps {
                host: h2,
                port: p2,
                user: b,
                path: d2,
                ..
            },
        ) => {
            let d = |s: &str| s.trim_end_matches('/').to_owned();
            h1.eq_ignore_ascii_case(h2) && p1 == p2 && a == b && d(d1) == d(d2)
        }
        _ => false,
    }
}

fn parse(row: &PlaceRow) -> Result<Target> {
    serde_json::from_str(row.target.as_deref().unwrap_or("null"))
        .map_err(|_| BackupError::TargetInvalid.into())
}

fn to_json(t: &Target) -> Result<String> {
    serde_json::to_string(t).map_err(|_| BackupError::TargetInvalid.into())
}

/// Opens the backup at `target`; `None` when there is none.
async fn open_backup(target: &Target, secrets: &TargetSecrets) -> Result<Option<Repo>> {
    let (t, s) = (target.clone(), secrets.clone());
    let opened =
        tokio::task::spawn_blocking(move || Repo::open(&t, &s, &RepoOptions::default())).await;
    match opened.map_err(|e| BackupError::Repository(e.to_string()))? {
        Ok(r) => Ok(Some(r)),
        Err(CoreError::Backup(BackupError::NoRepository)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The sync data in a place: its folder (at the top for data from before
/// places) and key file.
async fn find_space(
    store: &Arc<dyn SpaceStore>,
) -> Result<Option<(&'static str, Arc<dyn SpaceStore>, SpaceFile)>> {
    for folder in ["", SYNC_FOLDER] {
        let sub = SubStore::within(store.clone(), folder);
        if let Some(bytes) = sub.read(SPACE_FILE).await? {
            return Ok(Some((folder, sub, parse_space_file(&bytes)?)));
        }
    }
    Ok(None)
}

async fn write_space_file(store: &dyn SpaceStore, file: &SpaceFile) -> Result<()> {
    let text = toml::to_string(file).map_err(|_| SyncError::Corrupt)?;
    store.write(SPACE_FILE, text.into_bytes()).await
}

/// Secrets per place, and the rows that use one.
impl Engine {
    pub(crate) fn set_place_login(&self, place: i64, login: &str, remember: bool) -> bool {
        self.secrets
            .set(&self.secret_key(place, "secret"), login, remember)
    }

    pub(crate) fn set_place_passphrase(&self, place: i64, pass: &str, remember: bool) -> bool {
        self.secrets
            .set(&self.secret_key(place, "passphrase"), pass, remember)
    }

    pub(crate) fn forget_place_secrets(&self, place: i64) {
        for what in ["secret", "passphrase"] {
            self.secrets.delete(&self.secret_key(place, what));
        }
    }

    pub(crate) fn space_login(&self, row: &SpaceRow) -> Option<String> {
        self.secrets.get_moved(
            &self.secret_key(row.place, "secret"),
            &crate::sync::secret_key(row.id),
        )
    }

    pub(crate) fn space_passphrase(&self, row: &SpaceRow) -> Option<String> {
        self.secrets.get_moved(
            &self.secret_key(row.place, "passphrase"),
            &crate::sync::pass_key(row.id),
        )
    }

    /// Drops what is remembered about a space that is gone.
    pub(crate) fn forget_space(&self, space: i64) {
        self.secrets.delete(&crate::sync::pass_key(space));
        self.secrets.delete(&crate::sync::secret_key(space));
        lock(&self.sync.keys).remove(&space);
        lock(&self.sync.rejected).remove(&space);
    }

    pub(crate) async fn backup_target_at(&self, place: i64) -> Result<Option<TargetConfig>> {
        Ok(self
            .backup_config()
            .await?
            .targets
            .into_iter()
            .find(|t| t.id == place))
    }

    pub(crate) async fn space_at(&self, place: i64) -> Result<Option<SpaceRow>> {
        Ok(self
            .db
            .sync_spaces()
            .await?
            .into_iter()
            .find(|s| s.place == place))
    }

    async fn place_row(&self, id: i64) -> Result<PlaceRow> {
        Ok(self.db.place(id).await?.ok_or(PlaceError::NotFound)?)
    }

    /// A place's login and passphrase, as far as they are known.
    async fn place_secrets(&self, row: &PlaceRow) -> Result<(Option<String>, Option<String>)> {
        Ok(match self.space_at(row.id).await? {
            Some(s) => (self.space_login(&s), self.space_passphrase(&s)),
            None => (
                self.secrets.get(&self.secret_key(row.id, "secret")),
                self.secrets.get(&self.secret_key(row.id, "passphrase")),
            ),
        })
    }

    /// Everything needed to open a place, or what is missing.
    async fn known_secrets(&self, row: &PlaceRow) -> Result<TargetSecrets> {
        let (login, pass) = self.place_secrets(row).await?;
        let needs_login =
            row.kind == SpaceKind::Target && crate::backup::config::needs_secret(&parse(row)?);
        if (needs_login && login.is_none()) || (row.encrypted && pass.is_none()) {
            return Err(BackupError::SecretsNeeded.into());
        }
        Ok(TargetSecrets {
            secret: login,
            passphrase: if row.encrypted {
                pass.unwrap_or_default()
            } else {
                String::new()
            },
        })
    }

    /// The top of a place.
    async fn place_store(
        &self,
        at: &PlaceAt,
        secrets: &TargetSecrets,
    ) -> Result<Arc<dyn SpaceStore>> {
        match at {
            PlaceAt::Library(id) => {
                let lib = self.db.library(*id).await?;
                Ok(Arc::new(FolderStore::new(library_space_dir(&lib.path))))
            }
            PlaceAt::Target(t) => {
                let limit = self.backup_config().await?.schedule.upload_limit_kib;
                open_store(t, secrets, limit)
            }
        }
    }

    fn at(row: &PlaceRow) -> Result<PlaceAt> {
        Ok(match row.library_id {
            Some(l) => PlaceAt::Library(l),
            None => PlaceAt::Target(parse(row)?),
        })
    }
}

impl Engine {
    /// Every place, oldest first.
    pub async fn places(&self) -> Result<Vec<PlaceInfo>> {
        let config = self.backup_config().await?;
        let mut spaces = self.sync_status().await?;
        let attention = self.backup_attention();
        let mut out = Vec::new();
        for row in self.db.places().await? {
            let at = match Self::at(&row) {
                Ok(at) => at,
                Err(e) => {
                    tracing::warn!(error = %e, id = row.id, "unreadable place");
                    continue;
                }
            };
            let (name, location) = match &at {
                PlaceAt::Target(t) => (space_name(t), target_location(t)),
                PlaceAt::Library(id) => {
                    let lib = self.db.library(*id).await?;
                    let dir = library_space_dir(&lib.path);
                    (lib.display_name, dir.display().to_string())
                }
            };
            let space = spaces
                .iter()
                .position(|s| s.place == row.id)
                .map(|i| spaces.swap_remove(i));
            let backup = config.targets.iter().any(|t| t.id == row.id);
            let last_backup = match self.db.target_created_at(row.id).await? {
                Some(since) if backup => self
                    .db
                    .last_ok_run("data", None)
                    .await?
                    .filter(|at| *at >= since),
                _ => None,
            };
            let sync = space.as_ref().is_some_and(|s| s.active);
            let (login, pass) = self.place_secrets(&row).await?;
            let asks = matches!(&at, PlaceAt::Target(t) if crate::backup::config::needs_secret(t));
            let missing = Missing {
                login: asks
                    && (login.is_none() || (backup && attention.contains(&Attention::Credentials))),
                passphrase: row.encrypted
                    && (pass.is_none() || (sync && space.as_ref().is_some_and(|s| s.locked))),
            };
            out.push(PlaceInfo {
                id: row.id,
                at,
                name,
                location,
                encrypted: row.encrypted,
                backup,
                sync,
                space,
                last_backup,
                missing,
            });
        }
        Ok(out)
    }

    /// Checks that a place can be reached and written, and what Printdex
    /// data is there. Leaves nothing behind.
    pub async fn test_place(&self, at: &PlaceAt, secrets: &TargetSecrets) -> Result<PlaceCheck> {
        let mut out = PlaceCheck::default();
        if let PlaceAt::Target(target) = at {
            let (t, s) = (target.clone(), secrets.clone());
            tokio::task::spawn_blocking(move || probe(&t, &s))
                .await
                .map_err(|e| BackupError::Repository(e.to_string()))??;
            out.backup = match open_backup(target, secrets).await {
                Ok(Some(_)) => Found::Opens,
                Ok(None) => Found::Nothing,
                Err(CoreError::Backup(BackupError::WrongPassphrase)) => {
                    let plain = TargetSecrets {
                        passphrase: String::new(),
                        ..secrets.clone()
                    };
                    if !secrets.passphrase.is_empty()
                        && matches!(open_backup(target, &plain).await, Ok(Some(_)))
                    {
                        Found::Plain
                    } else {
                        Found::Locked
                    }
                }
                Err(e) => return Err(e),
            };
        }
        let store = self.place_store(at, secrets).await?;
        if let Some((_, sub, file)) = find_space(&store).await? {
            out.computers = sub.list_dirs("installs").await?.len();
            out.sync = match opens(&file, &secrets.passphrase).await {
                Ok(()) => Found::Opens,
                Err(CoreError::Sync(SyncError::WrongPassphrase | SyncError::PassphraseNeeded)) => {
                    if file.locked() {
                        Found::Locked
                    } else {
                        Found::Plain
                    }
                }
                Err(e) => return Err(e),
            };
        }
        Ok(out)
    }

    /// Adds a place with its login and passphrase ("": not encrypted).
    /// Both switches start off. Printdex data already there must open with
    /// the passphrase.
    pub async fn add_place(
        &self,
        at: PlaceAt,
        secrets: &TargetSecrets,
        remember: bool,
    ) -> Result<PlaceAdded> {
        self.user_write(async {
            self.refuse_duplicate(&at, None).await?;
            let check = self.test_place(&at, secrets).await?;
            if check.refused() {
                return Err(BackupError::WrongPassphrase.into());
            }
            let encrypted = !secrets.passphrase.is_empty();
            let id = match &at {
                PlaceAt::Target(t) => {
                    self.db
                        .insert_place(Some(&to_json(t)?), None, encrypted)
                        .await?
                }
                PlaceAt::Library(l) => self.db.insert_place(None, Some(*l), encrypted).await?,
            };
            let mut remembered = true;
            if let Some(s) = &secrets.secret {
                remembered &= self.set_place_login(id, s, remember);
            }
            if encrypted {
                remembered &= self.set_place_passphrase(id, &secrets.passphrase, remember);
            }
            Ok(PlaceAdded { id, remembered })
        })
        .await
    }

    /// `at` is no other place than `except`.
    async fn refuse_duplicate(&self, at: &PlaceAt, except: Option<i64>) -> Result<()> {
        for row in self.db.places().await? {
            let same = match (at, Self::at(&row)) {
                (PlaceAt::Target(a), Ok(PlaceAt::Target(b))) => same_location(a, &b),
                (PlaceAt::Library(a), Ok(PlaceAt::Library(b))) => *a == b,
                _ => false,
            };
            if same && Some(row.id) != except {
                return Err(PlaceError::AlreadyAdded.into());
            }
        }
        Ok(())
    }

    /// Forgets a place on this computer. Its files stay. Waits for a
    /// running backup or sync.
    pub async fn remove_place(&self, id: i64) -> Result<()> {
        self.user_write(async {
            self.place_row(id).await?;
            let _job = self.backup.hold().await;
            let _sync = self.sync.running.lock().await;
            let space = self.space_at(id).await?;
            self.db.delete_place(id).await?;
            self.forget_place_secrets(id);
            if let Some(s) = space {
                self.forget_space(s.id);
            }
            Ok(())
        })
        .await
    }

    /// The Backup switch. Backups go to one place, so switching it on here
    /// switches it off elsewhere; what is already there stays.
    pub async fn set_place_backup(&self, id: i64, on: bool) -> Result<()> {
        self.user_write(async {
            let row = self.place_row(id).await?;
            let PlaceAt::Target(target) = Self::at(&row)? else {
                return Err(PlaceError::BackupInLibrary.into());
            };
            let is_on = self.backup_target_at(id).await?.is_some();
            if is_on == on {
                return Ok(());
            }
            let _job = self.backup.hold().await;
            let rows = if on {
                let kind = crate::backup::config::kind(&target).to_owned();
                vec![(id, kind, to_json(&target)?, row.encrypted)]
            } else {
                Vec::new()
            };
            self.db.set_backup_targets(&rows).await?;
            self.backup.retry.store(true, Ordering::Relaxed);
            Ok(())
        })
        .await
    }

    /// The Sync switch. The first time, it joins the sync data already in
    /// the place or starts new, and links libraries: every one that isn't
    /// synced elsewhere when starting new, those holding the same models
    /// when joining.
    pub async fn set_place_sync(&self, id: i64, on: bool) -> Result<SyncStarted> {
        let row = self.place_row(id).await?;
        let existing = self.space_at(id).await?;
        if !on {
            if let Some(s) = existing {
                self.db.set_space_active(s.id, false).await?;
            }
            return Ok(SyncStarted::default());
        }
        if let Some(s) = existing {
            self.db.set_space_active(s.id, true).await?;
            // Changes made while it was off may have gone out elsewhere.
            let links = self.db.sync_links(s.id).await?;
            for (lib, _) in &links {
                let ids = self.db.library_model_ids(*lib).await?;
                self.db.mark_sync_dirty(&ids).await?;
            }
            self.sync.rematch_all([s.id]);
            self.sync.poke.notify_one();
            return Ok(SyncStarted {
                space: s.id,
                linked: links.len(),
                unmatched: false,
            });
        }
        let space = self.user_write(self.start_sync(&row)).await?;
        let linked = match self.link_first(space.0, &space.1).await {
            Ok(unmatched) => unmatched,
            // The space is there; the libraries can be linked by hand.
            Err(e) => {
                tracing::warn!(error = %e, "linking libraries to a new space failed");
                true
            }
        };
        Ok(SyncStarted {
            space: space.0,
            linked: self.db.sync_links(space.0).await?.len(),
            unmatched: linked,
        })
    }

    async fn start_sync(&self, row: &PlaceRow) -> Result<(i64, bool)> {
        let secrets = self.known_secrets(row).await?;
        let at = Self::at(row)?;
        let top = self.place_store(&at, &secrets).await?;
        let (folder, name) = match &at {
            PlaceAt::Library(l) => ("", self.db.library(*l).await?.display_name),
            PlaceAt::Target(t) => {
                let found = find_space(&top).await?;
                (found.map_or(SYNC_FOLDER, |f| f.0), space_name(t))
            }
        };
        let store = SubStore::within(top, folder);
        let library = row.library_id;
        let (file, created) = self
            .create_or_join(store.as_ref(), &secrets.passphrase, library.is_some())
            .await?;
        let id = self
            .db
            .insert_space(row, folder, &name, file.space_id, crate::time::now_ms())
            .await?;
        self.sync.rematch_all([id]);
        if let Some(lib) = library {
            let lib_sync = file.library.ok_or(SyncError::Corrupt)?;
            if created {
                self.write_library_file(store.as_ref(), lib_sync, &name)
                    .await?;
            }
            self.link_in(id, lib, lib_sync).await?;
        }
        self.sync.poke.notify_one();
        Ok((id, created))
    }

    /// Links this computer's libraries to a space just joined. Returns
    /// whether some are left to match by hand.
    async fn link_first(&self, space: i64, created: &bool) -> Result<bool> {
        if self.space_row(space).await?.kind == SpaceKind::Library {
            return Ok(false);
        }
        let mut synced = std::collections::HashSet::new();
        for s in self.db.sync_spaces().await? {
            if s.active {
                synced.extend(self.db.sync_links(s.id).await?.into_iter().map(|l| l.0));
            }
        }
        let mut free: Vec<LibraryId> = self
            .db
            .libraries()
            .await?
            .into_iter()
            .map(|l| l.id)
            .filter(|l| !synced.contains(l))
            .collect();
        if *created {
            for lib in free {
                self.link_library(space, lib, None).await?;
            }
            return Ok(false);
        }
        // Reading the others' files tells which libraries match.
        self.sync_now().await?;
        let mut open = 0;
        for remote in self.space_libraries(space).await? {
            if remote.linked.is_some() {
                continue;
            }
            match remote.suggested.filter(|l| free.contains(l)) {
                Some(lib) => {
                    self.link_library(space, lib, Some(remote.id)).await?;
                    free.retain(|l| *l != lib);
                }
                None => open += 1,
            }
        }
        if open == 0 {
            for lib in std::mem::take(&mut free) {
                self.link_library(space, lib, None).await?;
            }
        }
        Ok(open > 0 && !free.is_empty())
    }

    /// Changes a place's address or login (`None` keeps the login). The
    /// data it is used for must be at the new address, unless
    /// `start_fresh`: then backup and sync begin anew there and the old
    /// files stay where they are. Returns whether a new login was
    /// remembered.
    pub async fn edit_place(
        &self,
        id: i64,
        target: Target,
        login: Option<&str>,
        remember: bool,
        start_fresh: bool,
    ) -> Result<bool> {
        let row = self.place_row(id).await?;
        if row.kind == SpaceKind::Library {
            return Err(BackupError::TargetInvalid.into());
        }
        let moved = !same_location(&parse(&row)?, &target);
        let at = PlaceAt::Target(target.clone());
        self.refuse_duplicate(&at, Some(id)).await?;
        let (old_login, pass) = self.place_secrets(&row).await?;
        if row.encrypted && pass.is_none() {
            return Err(BackupError::SecretsNeeded.into());
        }
        let secrets = TargetSecrets {
            secret: login.map(str::to_owned).or(old_login),
            passphrase: pass.filter(|_| row.encrypted).unwrap_or_default(),
        };
        let check = self.test_place(&at, &secrets).await?;
        if check.refused() {
            return Err(BackupError::WrongPassphrase.into());
        }
        let job = self.backup.hold().await;
        let running = self.sync.running.lock().await;
        let backup = self.backup_target_at(id).await?.is_some();
        let space = self.space_at(id).await?;
        // A backup that never ran has nothing to find.
        let since = self.db.target_created_at(id).await?.unwrap_or(0);
        let last = self.db.last_ok_run("data", None).await?;
        let had_backup = backup && moved && last.is_some_and(|at| at >= since);
        let backup_gone = had_backup && check.backup == Found::Nothing;
        let mut sync_gone = false;
        if let Some(s) = &space {
            let top = self.place_store(&at, &secrets).await?;
            let found = find_space(&top).await?;
            sync_gone = found.is_none_or(|(_, _, f)| f.space_id != s.space_id);
        }
        if (backup_gone || sync_gone) && !start_fresh {
            return Err(PlaceError::NothingThere.into());
        }
        let resume = space.as_ref().is_some_and(|s| s.active) && sync_gone;
        let remembered = self
            .user_write(async {
                let kind = crate::backup::config::kind(&target);
                let json = to_json(&target)?;
                self.db
                    .update_place(id, kind, &json, &space_name(&target))
                    .await?;
                // An untouched login stays stored as it is.
                let remembered = login.is_none_or(|s| self.set_place_login(id, s, remember));
                if moved && backup {
                    // Counts as a new backup place: the next backup runs soon.
                    self.db.set_backup_targets(&[]).await?;
                    self.db
                        .set_backup_targets(&[(id, kind.to_owned(), json, row.encrypted)])
                        .await?;
                }
                if let Some(s) = space.filter(|_| sync_gone) {
                    self.db.remove_space(s.id).await?;
                    self.forget_space(s.id);
                }
                Ok(remembered)
            })
            .await?;
        drop((job, running));
        self.backup.retry.store(true, Ordering::Relaxed);
        self.sync.poke.notify_one();
        if resume {
            self.set_place_sync(id, true).await?;
        }
        Ok(remembered)
    }

    /// Changes a place's passphrase for backup and sync ("" removes it).
    /// Nothing is uploaded again. When one of them can't be changed, both
    /// keep the old one. Returns whether the new one was remembered.
    pub async fn change_place_passphrase(
        &self,
        id: i64,
        new: &str,
        remember: bool,
    ) -> Result<bool> {
        let mut job = self.backup.hold().await;
        let _sync = self.sync.running.lock().await;
        self.user_write(async {
            let row = self.place_row(id).await?;
            let secrets = self.known_secrets(&row).await?;
            let at = Self::at(&row)?;
            // Both must open before either changes. Data left from a job
            // that is switched off is changed too, so switching it on again
            // works.
            let repo = match &at {
                PlaceAt::Target(t) => open_backup(t, &secrets).await?,
                PlaceAt::Library(_) => None,
            };
            let top = self.place_store(&at, &secrets).await?;
            let space = self.space_at(id).await?;
            let found = match find_space(&top).await? {
                Some((_, store, file)) => {
                    opens(&file, &secrets.passphrase).await?;
                    let key = file.open_key(&secrets.passphrase).await?;
                    let (next, key) = file.relock(key.as_ref(), new).await?;
                    Some((store, file, next, key))
                }
                None => None,
            };
            if let Some((store, old, next, _)) = &found
                && let Err(e) = write_space_file(store.as_ref(), next).await
            {
                // It may have arrived even so.
                put_back(store.as_ref(), old).await;
                return Err(e);
            }
            if let Some(mut repo) = repo {
                let pass = new.to_owned();
                let changed = tokio::task::spawn_blocking(move || repo.change_passphrase(&pass))
                    .await
                    .map_err(|e| CoreError::from(BackupError::Repository(e.to_string())))
                    .and_then(|r| r);
                if let Err(e) = changed {
                    if let Some((store, old, ..)) = &found {
                        put_back(store.as_ref(), old).await;
                    }
                    return Err(e);
                }
            }
            job.close();
            self.db.set_place_encrypted(id, !new.is_empty()).await?;
            let stored = self.set_place_passphrase(id, new, remember);
            if let (Some(s), Some((.., key))) = (space, found) {
                lock(&self.sync.keys).insert(s.id, key);
                lock(&self.sync.rejected).remove(&s.id);
            }
            Ok(stored)
        })
        .await
    }

    /// Takes the login or passphrase a place is missing, or whose stored
    /// one no longer fits, once they open what is there. Returns whether
    /// they were remembered.
    pub async fn unlock_place(
        &self,
        id: i64,
        login: Option<&str>,
        passphrase: Option<&str>,
        remember: bool,
    ) -> Result<bool> {
        self.user_write(async {
            let row = self.place_row(id).await?;
            let at = Self::at(&row)?;
            let (old_login, old_pass) = self.place_secrets(&row).await?;
            let secrets = TargetSecrets {
                secret: login.map(str::to_owned).or(old_login),
                passphrase: match passphrase {
                    Some(p) => p.to_owned(),
                    None if row.encrypted => old_pass.ok_or(BackupError::SecretsNeeded)?,
                    None => String::new(),
                },
            };
            let check = self.test_place(&at, &secrets).await?;
            if check.refused() {
                return Err(BackupError::WrongPassphrase.into());
            }
            let mut stored = true;
            // Only what was entered: the rest stays stored as it is.
            if let Some(l) = login {
                stored &= self.set_place_login(id, l, remember);
            }
            if let Some(passphrase) = passphrase {
                stored &= self.set_place_passphrase(id, passphrase, remember);
            }
            self.db
                .set_place_encrypted(id, !secrets.passphrase.is_empty())
                .await?;
            // What failed for lack of them is no longer worth showing.
            if let Some(s) = self.space_at(id).await? {
                lock(&self.sync.keys).remove(&s.id);
                lock(&self.sync.rejected).remove(&s.id);
                self.db.set_space_result(s.id, None, None).await?;
            }
            if self
                .backup_config()
                .await?
                .targets
                .iter()
                .any(|t| t.id == id)
            {
                let mut left = self.backup_attention();
                left.retain(|a| !matches!(a, Attention::PassphraseNeeded | Attention::Credentials));
                self.publish_attention(left);
            }
            self.backup.retry.store(true, Ordering::Relaxed);
            self.sync.poke.notify_one();
            Ok(stored)
        })
        .await
    }

    /// Address and known secrets of a place, to restore from it.
    pub async fn place_access(&self, id: i64) -> Result<(Target, TargetSecrets)> {
        let row = self.place_row(id).await?;
        let (secret, pass) = self.place_secrets(&row).await?;
        Ok((
            parse(&row)?,
            TargetSecrets {
                secret,
                passphrase: pass.filter(|_| row.encrypted).unwrap_or_default(),
            },
        ))
    }

    /// Joins a backup and a sync setup from before places into one place
    /// when they are at the same address with the same login and
    /// passphrase. Others stay two places. Sync that was switched off as a
    /// whole becomes a switched-off place. Safe to run at every start.
    pub async fn carry_over_places(&self) -> Result<()> {
        self.user_write(async {
            if !self.sync_enabled().await? {
                for s in self.db.sync_spaces().await? {
                    self.db.set_space_active(s.id, false).await?;
                }
                self.set_sync_enabled(true).await?;
            }
            let rows = self.db.places().await?;
            let targets = self.backup_config().await?.targets;
            for keep in &targets {
                if self.space_at(keep.id).await?.is_some() {
                    continue;
                }
                let Some(to) = rows.iter().find(|r| r.id == keep.id) else {
                    continue;
                };
                for from in &rows {
                    let same = from.id != to.id
                        && from.kind == SpaceKind::Target
                        && !targets.iter().any(|t| t.id == from.id)
                        && parse(from).is_ok_and(|t| same_location(&t, &keep.target));
                    if !same || self.space_at(from.id).await?.is_none() {
                        continue;
                    }
                    let (Ok(a), Ok(b)) =
                        (self.known_secrets(to).await, self.known_secrets(from).await)
                    else {
                        continue;
                    };
                    if a != b {
                        continue;
                    }
                    self.db.join_places(from.id, to.id).await?;
                    self.forget_place_secrets(from.id);
                    tracing::info!(place = to.id, "joined a backup and a sync place");
                    break;
                }
            }
            Ok(())
        })
        .await
    }
}

/// Whether `pass` opens a space.
async fn opens(file: &SpaceFile, pass: &str) -> Result<()> {
    if file.locked() && pass.is_empty() {
        return Err(SyncError::PassphraseNeeded.into());
    }
    if file.locked() {
        file.open_key(pass).await?;
    } else if !pass.is_empty() {
        // One place, one passphrase: this data has none.
        return Err(SyncError::WrongPassphrase.into());
    }
    Ok(())
}

async fn put_back(store: &dyn SpaceStore, old: &SpaceFile) {
    if let Err(e) = write_space_file(store, old).await {
        tracing::error!(error = %e, "could not put the old sync passphrase back");
    }
}
