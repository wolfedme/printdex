//! Sync in Settings › Backup & sync, the sidebar's sync line and its popover, and the
//! "Edited elsewhere" entries and "on Laptop" notes of the model view.

use std::collections::HashSet;
use std::sync::Arc;

use iced::Task;
use printdex_core::db::{DeviceRow, EditEntry};
use printdex_core::ids::Uuid;
use printdex_core::places::PlaceInfo;
use printdex_core::sync::log::{AttemptField, Key, ModelField, RecipeField};
use printdex_core::sync::{
    FORGET_AFTER_MS, ParkedModel, RemoteLibrary, SpaceInfo, SyncAttribution,
};
use printdex_core::{CoreError, LibraryId, ModelId, SyncError};

use crate::app::{App, Message};
use crate::i18n::{Arg, t, t_args};

/// Linking a local library to one in a space.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkDialog {
    pub space: i64,
    pub library: Option<LibraryId>,
    pub remotes: Vec<RemoteLibrary>,
    /// The space's library to link to; `None`: add it as a new one.
    pub choice: Option<Uuid>,
    pub busy: bool,
}

impl LinkDialog {
    pub fn new(space: i64, library: Option<LibraryId>, remotes: Vec<RemoteLibrary>) -> LinkDialog {
        let mut d = LinkDialog {
            space,
            library: None,
            remotes,
            choice: None,
            busy: false,
        };
        if let Some(lib) = library {
            d.set_library(lib);
        }
        d
    }

    /// Picks the local library, and preselects the space's library that
    /// holds the same models (or "new" when none does).
    pub fn set_library(&mut self, lib: LibraryId) {
        self.library = Some(lib);
        self.choice = self
            .remotes
            .iter()
            .find(|r| r.linked.is_none() && r.suggested == Some(lib))
            .map(|r| r.id);
    }

    /// The space's libraries a local one can still link to.
    pub fn open_remotes(&self) -> impl Iterator<Item = &RemoteLibrary> {
        self.remotes.iter().filter(|r| r.linked.is_none())
    }
}

/// The open model's sync extras.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelSync {
    pub id: Option<ModelId>,
    pub history: Vec<EditEntry>,
    pub attribution: SyncAttribution,
}

/// The places and what sync adds to them.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub device: String,
    pub me: Uuid,
    pub places: Vec<PlaceInfo>,
    pub queued: usize,
}

#[derive(Default)]
pub struct SyncUi {
    /// The device name field, and the name as saved.
    pub device: String,
    pub device_saved: String,
    pub me: Option<Uuid>,
    pub spaces: Vec<SpaceInfo>,
    /// Changed models waiting for the next sync.
    pub queued: usize,
    /// Spaces syncing right now.
    pub running: HashSet<i64>,
    pub expanded: HashSet<i64>,
    pub link: Option<LinkDialog>,
    pub parked: Option<(i64, Vec<ParkedModel>)>,
    pub confirm_forget: Option<(i64, Uuid)>,
    pub popover: bool,
    pub error: Option<String>,
    pub model: ModelSync,
}

impl SyncUi {
    pub fn space(&self, id: i64) -> Option<&SpaceInfo> {
        self.spaces.iter().find(|s| s.id == id)
    }
}

/// How the sidebar line looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Quiet,
    Busy,
    Attention,
}

/// Sync's part of the sidebar line, over the spaces in use: "Synced 2 min
/// ago", "Waiting for NAS", "Passphrase needed".
pub fn sync_status_text(spaces: &[SpaceInfo], now_ms: i64) -> (String, Tone) {
    if spaces.is_empty() {
        return (t("sync-status-off"), Tone::Quiet);
    }
    if spaces.iter().any(|s| s.locked) {
        return (t("sync-status-locked"), Tone::Attention);
    }
    if let Some(s) = spaces.iter().find(|s| s.last_error.is_some()) {
        return (
            t_args(
                "sync-status-waiting",
                &[("space", Arg::str(s.name.clone()))],
            ),
            Tone::Attention,
        );
    }
    // The oldest space tells how current everything is.
    match spaces
        .iter()
        .map(|s| s.last_sync_at)
        .collect::<Option<Vec<_>>>()
        .and_then(|v| v.into_iter().min())
    {
        Some(at) => (
            t_args("sync-status-synced", &[("ago", Arg::str(ago(at, now_ms)))]),
            Tone::Quiet,
        ),
        None => (t("sync-status-never"), Tone::Quiet),
    }
}

/// "just now", "2 min ago", "3 h ago", "4 days ago".
pub fn ago(at_ms: i64, now_ms: i64) -> String {
    let secs = (now_ms - at_ms).max(0) / 1000;
    let (key, n) = match secs {
        0..60 => return t("ago-now"),
        60..3600 => ("ago-min", secs / 60),
        3600..86_400 => ("ago-hours", secs / 3600),
        _ => ("ago-days", secs / 86_400),
    };
    t_args(key, &[("n", Arg::count(u64::try_from(n).unwrap_or(0)))])
}

/// Whether a device can be forgotten: not this one, and not seen for 30
/// days.
pub fn can_forget(d: &DeviceRow, me: Option<Uuid>, now_ms: i64) -> bool {
    Some(d.install) != me && now_ms - d.last_seen >= FORGET_AFTER_MS
}

/// Which text an "Edited elsewhere" entry held.
pub fn edit_label(key: &str) -> String {
    match Key::parse(key) {
        Some(Key::Model {
            field: ModelField::Notes,
            ..
        }) => t("sync-edited-notes"),
        Some(Key::Recipe {
            field: RecipeField::Notes,
            ..
        }) => t("sync-edited-recipe"),
        Some(Key::Attempt {
            field: AttemptField::Notes,
            ..
        }) => t("sync-edited-attempt"),
        _ => t("sync-edited-other"),
    }
}

/// The text of an entry.
pub fn edit_text(e: &EditEntry) -> String {
    e.value.as_str().map(str::to_owned).unwrap_or_default()
}

/// What the user can do about a sync error.
pub fn sync_error_text(e: &SyncError) -> String {
    match e {
        SyncError::WrongPassphrase => t("sync-error-passphrase"),
        SyncError::PassphraseNeeded => t("sync-error-passphrase-needed"),
        SyncError::Credentials => t("backup-error-credentials"),
        SyncError::Unreachable(_) => t("sync-error-unreachable"),
        SyncError::UntrustedCertificate(_) => t("backup-error-untrusted-cert"),
        SyncError::Full => t("backup-error-full"),
        SyncError::ReadOnly => t("sync-error-read-only"),
        SyncError::NewerFormat(_) => t("sync-error-newer"),
        SyncError::AlreadyLinked => t("sync-error-already-linked"),
        SyncError::DeviceRecent => t("sync-error-device-recent"),
        SyncError::Truncated | SyncError::Corrupt => t("sync-error-damaged"),
        SyncError::SpaceNotFound | SyncError::NotLinked | SyncError::Storage(_) => t("error-other"),
    }
}

fn err_text(e: &CoreError) -> String {
    match e {
        CoreError::Sync(s) => sync_error_text(s),
        other => crate::app::error_text(other),
    }
}

type Res<T> = Result<T, Arc<CoreError>>;

#[derive(Clone, Debug)]
pub enum Sx {
    Loaded(Res<Loaded>),
    /// The sidebar line: opens its popover.
    TogglePopover,
    ClosePopover,
    DeviceInput(String),
    SaveDevice,
    Expand(i64),
    SyncNow,
    Synced(Res<()>),
    StartLink(i64, Option<LibraryId>),
    LinkLoaded(i64, Option<LibraryId>, Res<Vec<RemoteLibrary>>),
    LinkLibrary(LibraryId),
    LinkChoice(Option<Uuid>),
    ConfirmLink,
    CancelLink,
    Unlink(i64, LibraryId),
    ShowParked(i64),
    ParkedLoaded(i64, Res<Vec<ParkedModel>>),
    HideParked,
    AskForget(i64, Uuid),
    CancelForget,
    ConfirmForget,
    /// An action finished: reload.
    Done(Res<()>),
    DismissError,
    ModelLoaded(ModelId, Res<(Vec<EditEntry>, SyncAttribution)>),
    RestoreEdit(Uuid),
    CopyEdit(String),
    DismissEdit(Uuid),
    EditDone(Res<()>),
}

fn sx(m: Sx) -> Message {
    Message::Sync(m)
}

impl App {
    /// Loads the places with their sync state, and the sidebar line.
    pub(crate) fn load_sync(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                Ok(Loaded {
                    device: engine.device_name().await?,
                    me: engine.install_id(),
                    places: engine.places().await?,
                    queued: engine.sync_queued().await?,
                })
            },
            |r: Result<_, CoreError>| sx(Sx::Loaded(r.map_err(Arc::new))),
        )
    }

    /// Starts unattended sync (once the engine is open).
    pub(crate) fn start_sync(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        // The scheduler spawns tasks, so it starts on the runtime.
        let start = Task::perform(async move { engine.start_sync_scheduler() }, |()| {
            sx(Sx::Done(Ok(())))
        });
        Task::batch([start, self.load_sync()])
    }

    /// Loads the open model's edit history and device notes.
    pub(crate) fn load_model_sync(&self, id: ModelId) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        if self.sync.spaces.is_empty() && self.sync.model.history.is_empty() {
            return Task::none();
        }
        Task::perform(
            async move {
                let history = engine.edit_history(id).await?;
                let who = engine.sync_attribution(id).await?;
                Ok((history, who))
            },
            move |r: Result<_, CoreError>| sx(Sx::ModelLoaded(id, r.map_err(Arc::new))),
        )
    }

    pub(crate) fn open_link(&self, space: i64, lib: Option<LibraryId>) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { engine.space_libraries(space).await.map_err(Arc::new) },
            move |r| sx(Sx::LinkLoaded(space, lib, r)),
        )
    }

    fn sync_now_task(&mut self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        self.sync
            .running
            .extend(self.sync.spaces.iter().filter(|s| s.active).map(|s| s.id));
        Task::perform(
            async move { engine.sync_now().await.map(|_| ()).map_err(Arc::new) },
            |r| sx(Sx::Synced(r)),
        )
    }

    fn after<T: Send + 'static>(
        &self,
        fut: impl Future<Output = Result<T, CoreError>> + Send + 'static,
    ) -> Task<Message> {
        Task::perform(
            async move { fut.await.map(|_| ()).map_err(Arc::new) },
            |r| sx(Sx::Done(r)),
        )
    }

    pub fn on_sync(&mut self, msg: Sx) -> Task<Message> {
        let engine = self.engine.clone();
        match msg {
            Sx::Loaded(Ok(l)) => {
                self.places.loaded = true;
                if self.sync.device == self.sync.device_saved {
                    self.sync.device.clone_from(&l.device);
                }
                self.sync.device_saved = l.device;
                self.sync.me = Some(l.me);
                self.sync.spaces = l.places.iter().filter_map(|p| p.space.clone()).collect();
                self.places.list = l.places;
                self.sync.queued = l.queued;
                Task::none()
            }
            Sx::Loaded(Err(e)) => {
                tracing::warn!(error = %e, "sync status");
                Task::none()
            }
            Sx::TogglePopover => {
                self.sync.popover = !self.sync.popover;
                if self.sync.popover {
                    self.load_sync()
                } else {
                    Task::none()
                }
            }
            Sx::ClosePopover => {
                self.sync.popover = false;
                Task::none()
            }
            Sx::DeviceInput(s) => {
                self.sync.device = s;
                Task::none()
            }
            Sx::SaveDevice => {
                let Some(engine) = engine else {
                    return Task::none();
                };
                let name = self.sync.device.clone();
                self.after(async move { engine.set_device_name(&name).await })
            }
            Sx::Expand(id) => {
                if !self.sync.expanded.remove(&id) {
                    self.sync.expanded.insert(id);
                }
                Task::none()
            }
            Sx::SyncNow => {
                self.sync.popover = false;
                self.sync.error = None;
                self.sync_now_task()
            }
            Sx::Synced(r) => {
                self.sync.running.clear();
                if let Err(e) = r {
                    self.sync.error = Some(err_text(&e));
                }
                self.load_sync()
            }
            Sx::StartLink(space, lib) => self.open_link(space, lib),
            Sx::LinkLoaded(space, lib, Ok(remotes)) => {
                self.sync.link = Some(LinkDialog::new(space, lib, remotes));
                Task::none()
            }
            Sx::LinkLoaded(_, _, Err(e)) => {
                self.sync.error = Some(err_text(&e));
                Task::none()
            }
            Sx::LinkLibrary(lib) => {
                if let Some(d) = &mut self.sync.link {
                    d.set_library(lib);
                }
                Task::none()
            }
            Sx::LinkChoice(c) => {
                if let Some(d) = &mut self.sync.link {
                    d.choice = c;
                }
                Task::none()
            }
            Sx::ConfirmLink => {
                let Some(d) = self.sync.link.as_mut() else {
                    return Task::none();
                };
                let (Some(lib), Some(engine)) = (d.library, engine) else {
                    return Task::none();
                };
                d.busy = true;
                let (space, choice) = (d.space, d.choice);
                Task::perform(
                    async move {
                        engine.link_library(space, lib, choice).await?;
                        engine.sync_now().await.map(|_| ())
                    },
                    |r: Result<(), CoreError>| sx(Sx::Done(r.map_err(Arc::new))),
                )
                .chain(Task::done(sx(Sx::CancelLink)))
            }
            Sx::CancelLink => {
                self.sync.link = None;
                Task::none()
            }
            Sx::Unlink(space, lib) => {
                let Some(engine) = engine else {
                    return Task::none();
                };
                self.after(async move { engine.unlink_library(space, lib).await })
            }
            Sx::ShowParked(space) => {
                let Some(engine) = engine else {
                    return Task::none();
                };
                Task::perform(
                    async move { engine.parked_models(space).await.map_err(Arc::new) },
                    move |r| sx(Sx::ParkedLoaded(space, r)),
                )
            }
            Sx::ParkedLoaded(space, Ok(list)) => {
                self.sync.parked = Some((space, list));
                Task::none()
            }
            Sx::ParkedLoaded(_, Err(e)) | Sx::Done(Err(e)) | Sx::EditDone(Err(e)) => {
                self.sync.error = Some(err_text(&e));
                self.load_sync()
            }
            Sx::HideParked => {
                self.sync.parked = None;
                Task::none()
            }
            Sx::AskForget(space, install) => {
                self.sync.confirm_forget = Some((space, install));
                Task::none()
            }
            Sx::CancelForget => {
                self.sync.confirm_forget = None;
                Task::none()
            }
            Sx::ConfirmForget => {
                let (Some((space, install)), Some(engine)) =
                    (self.sync.confirm_forget.take(), engine)
                else {
                    return Task::none();
                };
                self.after(async move { engine.forget_device(space, install).await })
            }
            Sx::Done(Ok(())) => self.load_sync(),
            Sx::DismissError => {
                self.sync.error = None;
                Task::none()
            }
            Sx::ModelLoaded(id, r) => {
                if self.open_model() != Some(id) {
                    return Task::none();
                }
                match r {
                    Ok((history, attribution)) => {
                        self.sync.model = ModelSync {
                            id: Some(id),
                            history,
                            attribution,
                        };
                    }
                    Err(e) => tracing::warn!(error = %e, "model sync"),
                }
                Task::none()
            }
            Sx::RestoreEdit(entry) => {
                let Some(engine) = engine else {
                    return Task::none();
                };
                Task::perform(
                    async move { engine.restore_edit(entry).await.map_err(Arc::new) },
                    |r| sx(Sx::EditDone(r)),
                )
            }
            Sx::DismissEdit(entry) => {
                self.sync.model.history.retain(|e| e.id != entry);
                let Some(engine) = engine else {
                    return Task::none();
                };
                Task::perform(
                    async move { engine.dismiss_edit(entry).await.map_err(Arc::new) },
                    |r| sx(Sx::EditDone(r)),
                )
            }
            Sx::CopyEdit(text) => Task::batch([
                iced::clipboard::write(text),
                self.show_info(t("sync-edited-copied")),
            ]),
            Sx::EditDone(Ok(())) => match self.open_model() {
                Some(id) => Task::batch([self.load_model_sync(id), self.load_data(id)]),
                None => Task::none(),
            },
        }
    }

    /// Sync events from the engine.
    pub(crate) fn on_sync_event(&mut self, event: printdex_core::EngineEvent) -> Task<Message> {
        use printdex_core::EngineEvent as E;
        match event {
            E::SyncStarted { space } => {
                self.sync.running.insert(space);
                Task::none()
            }
            E::SyncFinished { space, .. } | E::SyncFailed { space, .. } => {
                self.sync.running.remove(&space);
                self.load_sync()
            }
            E::SyncParked { .. } => Task::none(),
            _ => Task::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use printdex_core::db::SpaceKind;

    fn space(id: i64) -> SpaceInfo {
        SpaceInfo {
            id,
            kind: SpaceKind::Target,
            name: "NAS".into(),
            location: "/mnt/nas".into(),
            encrypted: false,
            libraries: vec![],
            devices: vec![],
            last_sync_at: Some(1_000_000),
            last_error: None,
            parked: 0,
            locked: false,
            place: id,
            active: true,
        }
    }

    #[test]
    fn link_dialog_preselects_suggestion() {
        let l1 = LibraryId(Uuid::from_u128(1));
        let l2 = LibraryId(Uuid::from_u128(2));
        let remote = |id: u128, suggested, linked| RemoteLibrary {
            id: Uuid::from_u128(id),
            name: format!("R{id}"),
            created_by: "Laptop".into(),
            linked,
            suggested,
        };
        let remotes = vec![
            remote(10, Some(l2), None),
            remote(11, Some(l1), None),
            remote(12, Some(l1), Some(l2)),
        ];
        let mut d = LinkDialog::new(4, Some(l1), remotes);
        assert_eq!(d.choice, Some(Uuid::from_u128(11)));
        assert_eq!(d.open_remotes().count(), 2);
        d.set_library(l2);
        assert_eq!(d.choice, Some(Uuid::from_u128(10)));
        // Nothing matches: a new library in the space.
        let d = LinkDialog::new(4, Some(LibraryId(Uuid::from_u128(3))), vec![]);
        assert_eq!(d.choice, None);
    }

    #[test]
    fn forget_disabled_recent_device() {
        let now = 100 * 24 * 3_600_000;
        let me = Uuid::from_u128(1);
        let d = |install, days_ago: i64| DeviceRow {
            install: Uuid::from_u128(install),
            name: "Laptop".into(),
            app_version: "0.1.0".into(),
            last_seen: now - days_ago * 24 * 3_600_000,
        };
        assert!(!can_forget(&d(2, 3), Some(me), now));
        assert!(can_forget(&d(2, 31), Some(me), now));
        assert!(!can_forget(&d(1, 90), Some(me), now));
    }

    #[test]
    fn status_text_cases() {
        let now = 1_000_000 + 2 * 60_000;
        assert_eq!(sync_status_text(&[], now).0, t("sync-status-off"));
        let (s, tone) = sync_status_text(&[space(1)], now);
        assert_eq!(s, "Synced 2 min ago");
        assert_eq!(tone, Tone::Quiet);
        let mut down = space(2);
        down.last_error = Some("the sync space cannot be reached".into());
        let (s, tone) = sync_status_text(&[space(1), down], now);
        assert_eq!(s, "Waiting for NAS");
        assert_eq!(tone, Tone::Attention);
        let mut locked = space(3);
        locked.locked = true;
        assert_eq!(
            sync_status_text(&[space(1), locked], now).0,
            "Passphrase needed"
        );
        let mut never = space(4);
        never.last_sync_at = None;
        assert_eq!(sync_status_text(&[never], now).0, t("sync-status-never"));
    }

    #[test]
    fn ago_steps() {
        assert_eq!(ago(0, 30_000), "just now");
        assert_eq!(ago(0, 60_000), "1 min ago");
        assert_eq!(ago(0, 3 * 3_600_000), "3 h ago");
        assert_eq!(ago(0, 4 * 86_400_000), "4 days ago");
        assert_eq!(ago(0, 86_400_000), "1 day ago");
    }

    #[test]
    fn edit_labels() {
        let lib = Uuid::from_u128(1);
        let model = Uuid::from_u128(2);
        let k = Key::Model {
            lib,
            model,
            field: ModelField::Notes,
        };
        assert_eq!(edit_label(&k.text()), t("sync-edited-notes"));
        let k = Key::Attempt {
            lib,
            model,
            attempt: Uuid::from_u128(3),
            field: AttemptField::Notes,
        };
        assert_eq!(edit_label(&k.text()), t("sync-edited-attempt"));
    }
}
