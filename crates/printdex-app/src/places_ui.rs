//! Settings › Backup & sync: places (a folder, server or library folder
//! set up once), their Backup and Sync switches, the add and edit forms,
//! the prompt for missing secrets, and the sidebar line.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use iced::Task;
use printdex_core::backup::{Attention, BackupConfig, Target, TargetSecrets, default_models_on};
use printdex_core::places::{Found, Missing, PlaceAt, PlaceCheck, PlaceInfo};
use printdex_core::{CoreError, Engine, Library, LibraryId, PlaceError};

use crate::app::{App, Message, Screen, SettingsSection};
use crate::backup_ui::{Field, Form, Kind, StatusLine, needs_secret};
use crate::i18n::{Arg, t, t_args};
use crate::sync_ui::{Tone, ago, sync_status_text};

/// What a place can be used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Backup,
    Sync,
}

/// The result of "Test connection".
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Probe {
    #[default]
    None,
    Testing,
    Ok(PlaceCheck),
    Failed(String),
}

/// The form that adds or edits a place.
#[derive(Clone)]
pub struct PlaceForm {
    /// The place being edited.
    pub edit: Option<i64>,
    /// "Inside a library" instead of a folder or server.
    pub inside: bool,
    pub library: Option<LibraryId>,
    /// Address, login and passphrase.
    pub form: Form,
    pub backup: bool,
    pub sync: bool,
    pub probe: Probe,
    /// A test found data at this address. Kept while it is tested again.
    holds_data: bool,
    /// Save was pressed: a test runs first, then it is added.
    pub saving: bool,
    /// The edited address doesn't hold this place's data: start anew?
    pub ask_fresh: bool,
    pub confirm_remove: bool,
    pub error: Option<String>,
}

impl PlaceForm {
    /// A new place: a folder for backups.
    pub fn new(libraries: &[Library]) -> PlaceForm {
        PlaceForm {
            edit: None,
            inside: false,
            library: libraries.first().map(|l| l.id),
            form: Form::new(),
            backup: true,
            sync: false,
            probe: Probe::None,
            holds_data: false,
            saving: false,
            ask_fresh: false,
            confirm_remove: false,
            error: None,
        }
    }

    /// The form for a place that exists.
    pub fn edit(place: &PlaceInfo) -> PlaceForm {
        let mut f = PlaceForm::new(&[]);
        f.edit = Some(place.id);
        f.backup = place.backup;
        f.sync = place.sync;
        match &place.at {
            PlaceAt::Target(t) => f.form = Form::from_target(t),
            PlaceAt::Library(l) => {
                f.inside = true;
                f.library = Some(*l);
            }
        }
        // The passphrase has its own form.
        f.form.encrypted = false;
        f
    }

    pub fn set_kind(&mut self, kind: Kind) {
        let was_inside = std::mem::replace(&mut self.inside, false);
        self.form.set_kind(kind);
        if self.edit.is_some() {
            self.form.encrypted = false;
        } else if was_inside {
            self.backup = true;
            self.sync = false;
        }
        self.changed();
    }

    /// "Inside a library": for sync only, and unencrypted on your own
    /// share unless asked for.
    pub fn set_inside(&mut self) {
        self.inside = true;
        self.backup = false;
        self.sync = true;
        self.form.encrypted = false;
        self.changed();
    }

    /// The address or login changed: what a test found no longer counts.
    fn changed(&mut self) {
        self.probe = Probe::None;
        self.holds_data = false;
        self.error = None;
        self.ask_fresh = false;
    }

    pub fn set(&mut self, field: Field, value: String) {
        self.form.set(field, value);
        if !matches!(field, Field::Passphrase | Field::Passphrase2) {
            self.changed();
        }
    }

    pub fn at(&self) -> Option<PlaceAt> {
        if self.inside {
            self.library.map(PlaceAt::Library)
        } else {
            self.form.target().map(PlaceAt::Target)
        }
    }

    fn secrets(&self) -> TargetSecrets {
        let mut s = self.form.secrets();
        if self.inside {
            s.secret = None;
        }
        s
    }

    /// Data that is there already has a passphrase: ask for that one
    /// instead of a new one.
    pub fn joining(&self) -> bool {
        self.form.encrypted && self.holds_data
    }

    /// Takes what a test found into the form. Returns whether anything in
    /// it changed, so the user looks at it before it is saved.
    pub fn take(&mut self, check: PlaceCheck) -> bool {
        let before = (self.form.encrypted, self.sync, self.joining());
        let found = [check.backup, check.sync];
        if found.contains(&Found::Locked) {
            self.form.encrypted = true;
        } else if found.contains(&Found::Plain)
            || (found.contains(&Found::Opens) && self.form.passphrase.is_empty())
        {
            self.form.encrypted = false;
        }
        if check.sync != Found::Nothing {
            self.sync = true;
        }
        self.holds_data = found.iter().any(|f| *f != Found::Nothing);
        self.probe = Probe::Ok(check);
        before != (self.form.encrypted, self.sync, self.joining())
            || (self.form.encrypted && check.refused())
    }

    /// Why the address can't be tested yet (`None`: it can).
    pub fn test_blocker(&self) -> Option<String> {
        match self.at() {
            None if self.inside => Some(t("place-need-library")),
            None => Some(t("place-need-fields")),
            // An edited place keeps its password while the field is empty.
            Some(PlaceAt::Target(target))
                if self.edit.is_none() && needs_secret(&target) && self.form.secret.is_empty() =>
            {
                Some(t("backup-need-secret"))
            }
            Some(_) => None,
        }
    }

    /// Why the form can't be saved yet (`None`: it can).
    pub fn save_blocker(&self) -> Option<String> {
        if let Some(b) = self.test_blocker() {
            return Some(b);
        }
        if self.edit.is_some() {
            return None;
        }
        if !self.backup && !self.sync {
            return Some(t("place-need-job"));
        }
        if self.form.encrypted {
            if self.form.passphrase.is_empty() {
                return Some(t(if self.joining() {
                    "place-need-existing"
                } else {
                    "backup-need-passphrase"
                }));
            }
            if !self.joining() {
                if self.form.passphrase != self.form.passphrase2 {
                    return Some(t("backup-passphrase-mismatch"));
                }
                if !self.form.ack {
                    return Some(t("backup-need-ack"));
                }
            }
        }
        None
    }

    pub fn can_save(&self) -> bool {
        !self.saving && self.probe != Probe::Testing && self.save_blocker().is_none()
    }
}

/// Before backups start at a place: what is uploaded, and where backups
/// went until now.
#[derive(Clone, Debug, PartialEq)]
pub struct StartBackup {
    /// `None`: the place in the add form.
    pub place: Option<i64>,
    pub name: String,
    /// The place backups move away from.
    pub from: Option<String>,
    pub models: Vec<(LibraryId, bool)>,
}

/// The fields asking for secrets a place is missing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub login: String,
    pub passphrase: String,
    pub remember: bool,
    pub busy: bool,
    pub error: Option<String>,
}

impl Default for Prompt {
    fn default() -> Self {
        Prompt {
            login: String::new(),
            passphrase: String::new(),
            remember: true,
            busy: false,
            error: None,
        }
    }
}

impl Prompt {
    /// Whether everything that is missing was typed.
    pub fn ready(&self, missing: Missing) -> bool {
        !self.busy
            && !(missing.login && self.login.is_empty())
            && !(missing.passphrase && self.passphrase.is_empty())
    }
}

#[derive(Default)]
pub struct PlacesUi {
    pub list: Vec<PlaceInfo>,
    pub loaded: bool,
    pub form: Option<PlaceForm>,
    pub start: Option<StartBackup>,
    pub prompts: HashMap<i64, Prompt>,
    /// A switch on its way, and where it is going.
    pub switching: Option<(i64, Job, bool)>,
    pub error: Option<String>,
    /// The secrets couldn't be stored: shown until dismissed.
    pub not_remembered: bool,
}

impl PlacesUi {
    pub fn place(&self, id: i64) -> Option<&PlaceInfo> {
        self.list.iter().find(|p| p.id == id)
    }

    /// The place backups go to.
    pub fn backup_place(&self) -> Option<&PlaceInfo> {
        self.list.iter().find(|p| p.backup)
    }

    pub fn syncs(&self) -> bool {
        self.list.iter().any(|p| p.sync)
    }

    /// How a switch shows: where it is going while it is on its way.
    pub fn switch(&self, place: &PlaceInfo, job: Job) -> bool {
        match self.switching {
            Some((id, j, on)) if id == place.id && j == job => on,
            _ => match job {
                Job::Backup => place.backup,
                Job::Sync => place.sync,
            },
        }
    }
}

/// How adding a place went.
#[derive(Clone, Debug)]
pub struct Added {
    pub remembered: bool,
    pub backup: bool,
    /// The space whose libraries have to be matched by hand.
    pub link: Option<i64>,
    /// The place is there, but a switch couldn't be turned on.
    pub trouble: Option<Arc<CoreError>>,
}

type Res<T> = Result<T, Arc<CoreError>>;

#[derive(Clone, Debug)]
pub enum Lx {
    /// Opens Settings › Backup & sync.
    Open,
    Add,
    /// "Sync this library…": the add form for a place inside it.
    AddInside(LibraryId),
    Edit(i64),
    CloseForm,
    Kind(Kind),
    Inside,
    Library(LibraryId),
    Input(Field, String),
    Use(Job, bool),
    Encrypted(bool),
    Ack(bool),
    Remember(bool),
    PickFolder,
    FolderPicked(Option<PathBuf>),
    PickKeyFile,
    KeyFilePicked(Option<PathBuf>),
    Test,
    Tested(Res<PlaceCheck>),
    Save,
    /// Start anew at the edited address.
    SaveFresh,
    Added(Res<Added>),
    Edited(Res<bool>),
    AskRemove(bool),
    Remove,
    Removed(Res<()>),
    Switch(i64, Job, bool),
    Switched(Job, Res<Option<i64>>),
    StartModels(LibraryId, bool),
    StartConfirm,
    StartBack,
    Prompt(i64, Field, String),
    PromptRemember(i64, bool),
    Unlock(i64),
    Unlocked(i64, Res<bool>),
    DismissError,
    DismissNote,
}

fn lx(m: Lx) -> Message {
    Message::Places(m)
}

pub fn place_error_text(e: &PlaceError) -> String {
    match e {
        PlaceError::NotFound => t("place-error-not-found"),
        PlaceError::AlreadyAdded => t("place-error-added"),
        PlaceError::NothingThere => t("place-error-nothing"),
        PlaceError::BackupInLibrary => t("place-backup-inside"),
    }
}

/// The libraries whose model files a backup takes: as chosen before, else
/// the defaults.
fn models_for(config: Option<&BackupConfig>, libraries: &[Library]) -> Vec<(LibraryId, bool)> {
    libraries
        .iter()
        .map(|l| {
            let chosen = config
                .and_then(|c| c.libraries.iter().find(|(id, _)| *id == l.id))
                .map(|(_, on)| *on);
            (l.id, chosen.unwrap_or_else(|| default_models_on(l.kind)))
        })
        .collect()
}

/// Moves backups to place `id`, with the model files of `models`.
async fn start_backup(
    engine: &Engine,
    id: i64,
    models: Vec<(LibraryId, bool)>,
) -> Result<(), CoreError> {
    let mut config = engine.backup_config().await?;
    for (lib, on) in models {
        crate::backup_ui::set_models(&mut config, lib, on);
    }
    engine.configure_backup(config).await?;
    engine.set_place_backup(id, true).await
}

/// Switches sync on; the space whose libraries need matching by hand.
async fn start_sync(engine: &Engine, id: i64) -> Result<Option<i64>, CoreError> {
    let started = engine.set_place_sync(id, true).await?;
    Ok(started.unmatched.then_some(started.space))
}

/// The sidebar line. `None` without places.
pub fn status(app: &App, now_ms: i64) -> Option<(String, Tone)> {
    let places = &app.places.list;
    if places.is_empty() {
        return None;
    }
    let used = || places.iter().filter(|p| p.backup || p.sync);
    if let Some(p) = used().find(|p| p.missing.any()) {
        return Some((t(missing_key(p.missing)), Tone::Attention));
    }
    let line = app.backup.status_line();
    let spaces: Vec<_> = app
        .sync
        .spaces
        .iter()
        .filter(|s| s.active)
        .cloned()
        .collect();
    let sync = (!spaces.is_empty()).then(|| sync_status_text(&spaces, now_ms));
    if line == Some(StatusLine::NeedsAttention) {
        return Some((t("backup-status-attention"), Tone::Attention));
    }
    if let Some((text, Tone::Attention)) = &sync {
        return Some((text.clone(), Tone::Attention));
    }
    match line {
        Some(StatusLine::Running(Some(pct))) => {
            return Some((
                t_args(
                    "backup-status-running",
                    &[("percent", Arg::count(u64::from(pct)))],
                ),
                Tone::Busy,
            ));
        }
        Some(StatusLine::Running(None)) => return Some((t("backup-status-starting"), Tone::Busy)),
        _ => {}
    }
    if !app.sync.running.is_empty() {
        return Some((t("sync-status-syncing"), Tone::Busy));
    }
    let backup = match line {
        Some(StatusLine::Last(at)) => Some((Some(at), t("backup-status-idle"))),
        Some(_) => Some((None, t("backup-status-idle"))),
        None => None,
    };
    let text = match (backup, sync) {
        // Two short lines: side by side they don't fit the sidebar.
        (Some((Some(at), _)), Some((sync, _))) => format!(
            "{}\n{sync}",
            t_args(
                "place-status-backup",
                &[("time", Arg::str(crate::view::backup::when(at)))]
            )
        ),
        (Some((Some(at), _)), None) => t_args(
            "backup-status-last",
            &[("time", Arg::str(crate::view::backup::when(at)))],
        ),
        (Some((None, idle)), None) => idle,
        (_, Some((sync, _))) => sync,
        (None, None) => t("place-status-off"),
    };
    Some((text, Tone::Quiet))
}

/// "Password needed", "Passphrase needed" or both.
pub fn missing_key(m: Missing) -> &'static str {
    match (m.login, m.passphrase) {
        (true, true) => "place-missing-both",
        (true, false) => "place-missing-login",
        _ => "place-missing-passphrase",
    }
}

/// When `place` last synced, for its row.
pub fn synced_with(place: &PlaceInfo, me: Option<printdex_core::ids::Uuid>, now: i64) -> String {
    let Some(space) = &place.space else {
        return t("place-sync-body");
    };
    let Some(at) = space.last_sync_at else {
        return t("sync-last-never");
    };
    let others: Vec<_> = space
        .devices
        .iter()
        .filter(|d| Some(d.install) != me)
        .map(|d| d.name.clone())
        .collect();
    let when = Arg::str(ago(at, now));
    match others.as_slice() {
        [] => t_args("sync-last", &[("ago", when)]),
        [one] => t_args(
            "place-synced-with",
            &[("ago", when), ("device", Arg::str(one.clone()))],
        ),
        many => t_args(
            "place-synced-with-many",
            &[("ago", when), ("count", Arg::count(many.len() as u64))],
        ),
    }
}

impl App {
    fn place_form(&mut self) -> Option<&mut PlaceForm> {
        self.places.form.as_mut()
    }

    /// Shows the page with a form for a new place.
    fn open_place_form(&mut self, form: PlaceForm) {
        self.places.form = Some(form);
        self.places.start = None;
        self.places.error = None;
        self.backup.passphrase = None;
    }

    fn test_place_form(&mut self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let Some(f) = self.place_form() else {
            return Task::none();
        };
        if f.test_blocker().is_some() {
            return Task::none();
        }
        let Some(at) = f.at() else {
            return Task::none();
        };
        let secrets = f.secrets();
        f.probe = Probe::Testing;
        f.error = None;
        Task::perform(
            async move { engine.test_place(&at, &secrets).await.map_err(Arc::new) },
            |r| lx(Lx::Tested(r)),
        )
    }

    /// What to confirm before backups start at `place` (`None`: the form).
    /// `None` when there is nothing to ask.
    fn ask_start(&self, place: Option<i64>, name: String) -> Option<StartBackup> {
        let from = self
            .places
            .backup_place()
            .filter(|p| Some(p.id) != place)
            .map(|p| p.name.clone());
        let config = self.backup.config.as_ref();
        let chosen = config.is_some_and(|c| !c.libraries.is_empty());
        let asks = from.is_some() || (!self.libraries.is_empty() && !(place.is_some() && chosen));
        asks.then(|| StartBackup {
            place,
            name,
            from,
            models: models_for(config, &self.libraries),
        })
    }

    /// The form was tested: ask about the upload, or add the place.
    fn save_place_form(&mut self) -> Task<Message> {
        let Some(f) = self.places.form.as_ref() else {
            return Task::none();
        };
        if f.backup
            && let Some(at) = f.at()
        {
            let name = match &at {
                PlaceAt::Target(target) => crate::view::places::short_name(target),
                PlaceAt::Library(_) => String::new(),
            };
            if let Some(start) = self.ask_start(None, name) {
                self.places.start = Some(start);
                if let Some(f) = self.place_form() {
                    f.saving = false;
                }
                return Task::none();
            }
        }
        self.add_place(Vec::new())
    }

    fn add_place(&mut self, models: Vec<(LibraryId, bool)>) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let Some(f) = self.place_form() else {
            return Task::none();
        };
        let Some(at) = f.at() else {
            return Task::none();
        };
        f.saving = true;
        f.error = None;
        let (secrets, remember) = (f.secrets(), f.form.remember);
        let (backup, sync) = (f.backup, f.sync);
        Task::perform(
            async move {
                let added = engine.add_place(at, &secrets, remember).await?;
                let mut out = Added {
                    remembered: added.remembered || !remember,
                    backup,
                    link: None,
                    trouble: None,
                };
                if backup && let Err(e) = start_backup(&engine, added.id, models).await {
                    out.backup = false;
                    out.trouble = Some(Arc::new(e));
                }
                if sync {
                    match start_sync(&engine, added.id).await {
                        Ok(link) => out.link = link,
                        Err(e) => out.trouble = Some(Arc::new(e)),
                    }
                }
                Ok(out)
            },
            |r: Result<_, CoreError>| lx(Lx::Added(r.map_err(Arc::new))),
        )
    }

    fn save_edit(&mut self, fresh: bool) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let Some(f) = self.place_form() else {
            return Task::none();
        };
        let (Some(id), Some(target)) = (f.edit, f.form.target()) else {
            return Task::none();
        };
        f.saving = true;
        f.error = None;
        f.ask_fresh = false;
        let login = (!f.form.secret.is_empty()).then(|| f.form.secret.clone());
        let remember = f.form.remember;
        Task::perform(
            async move {
                engine
                    .edit_place(id, target, login.as_deref(), remember, fresh)
                    .await
                    .map(|remembered| remembered || !remember)
                    .map_err(Arc::new)
            },
            |r| lx(Lx::Edited(r)),
        )
    }

    fn switch_place(
        &mut self,
        id: i64,
        job: Job,
        on: bool,
        models: Vec<(LibraryId, bool)>,
    ) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        if self.places.switching.is_some() {
            return Task::none();
        }
        self.places.switching = Some((id, job, on));
        self.places.error = None;
        if job == Job::Backup && !on {
            // The switch waits for a running job, so stop it.
            engine.cancel_backup();
        }
        Task::perform(
            async move {
                match (job, on) {
                    (Job::Backup, true) => {
                        start_backup(&engine, id, models).await?;
                        Ok(None)
                    }
                    (Job::Backup, false) => {
                        engine.set_place_backup(id, false).await?;
                        Ok(None)
                    }
                    (Job::Sync, true) => start_sync(&engine, id).await,
                    (Job::Sync, false) => {
                        engine.set_place_sync(id, false).await?;
                        Ok(None)
                    }
                }
            },
            move |r: Result<_, CoreError>| lx(Lx::Switched(job, r.map_err(Arc::new))),
        )
    }

    pub fn on_places(&mut self, msg: Lx) -> Task<Message> {
        match msg {
            Lx::Open => {
                self.sync.popover = false;
                self.screen = Screen::Settings;
                self.settings_section = SettingsSection::Backup;
                return self.load_backup();
            }
            Lx::Add => self.open_place_form(PlaceForm::new(&self.libraries)),
            Lx::AddInside(lib) => {
                let mut f = PlaceForm::new(&self.libraries);
                f.set_inside();
                f.library = Some(lib);
                self.open_place_form(f);
                self.restore.wizard = None;
                return self.on_places(Lx::Open);
            }
            Lx::Edit(id) => {
                if let Some(f) = self.places.place(id).map(PlaceForm::edit) {
                    self.open_place_form(f);
                }
            }
            Lx::CloseForm => {
                self.places.form = None;
                self.places.start = None;
                self.backup.passphrase = None;
            }
            Lx::Kind(k) => {
                if let Some(f) = self.place_form() {
                    f.set_kind(k);
                }
            }
            Lx::Inside => {
                if let Some(f) = self.place_form() {
                    f.set_inside();
                }
            }
            Lx::Library(lib) => {
                if let Some(f) = self.place_form() {
                    f.library = Some(lib);
                    f.changed();
                }
            }
            Lx::Input(field, value) => {
                if let Some(f) = self.place_form() {
                    f.set(field, value);
                }
            }
            Lx::Use(job, on) => {
                if let Some(f) = self.place_form() {
                    match job {
                        Job::Backup => f.backup = on,
                        Job::Sync => f.sync = on,
                    }
                }
            }
            Lx::Encrypted(on) => {
                if let Some(f) = self.place_form() {
                    f.form.encrypted = on;
                }
            }
            Lx::Ack(on) => {
                if let Some(f) = self.place_form() {
                    f.form.ack = on;
                }
            }
            Lx::Remember(on) => {
                if let Some(f) = self.place_form() {
                    f.form.remember = on;
                }
            }
            Lx::PickFolder => {
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title(t("place-pick-folder"))
                            .pick_folder()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    |p| lx(Lx::FolderPicked(p)),
                );
            }
            Lx::PickKeyFile => {
                return Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title(t("backup-pick-key"))
                            .pick_file()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    |p| lx(Lx::KeyFilePicked(p)),
                );
            }
            Lx::FolderPicked(path) => {
                if let (Some(f), Some(path)) = (self.place_form(), path) {
                    f.set(Field::Path, path.display().to_string());
                }
            }
            Lx::KeyFilePicked(path) => {
                if let (Some(f), Some(path)) = (self.place_form(), path) {
                    f.set(Field::KeyFile, path.display().to_string());
                }
            }
            Lx::Test => return self.test_place_form(),
            Lx::Tested(Ok(check)) => {
                let Some(f) = self.place_form() else {
                    return Task::none();
                };
                // Typed on since: this is about another address.
                if f.probe != Probe::Testing {
                    f.saving = false;
                    return Task::none();
                }
                let look = f.take(check);
                if f.saving {
                    if look || f.save_blocker().is_some() {
                        f.saving = false;
                    } else {
                        return self.save_place_form();
                    }
                }
            }
            Lx::Tested(Err(e)) => {
                if let Some(f) = self.place_form() {
                    f.saving = false;
                    f.form.note_error(&e);
                    f.probe = Probe::Failed(crate::backup_ui::err_text(&e));
                }
            }
            Lx::Save => {
                let Some(f) = self.place_form() else {
                    return Task::none();
                };
                if !f.can_save() {
                    return Task::none();
                }
                if f.edit.is_some() {
                    return self.save_edit(false);
                }
                f.saving = true;
                // Adding tests again, so a good test isn't repeated here.
                if matches!(&f.probe, Probe::Ok(c) if !c.refused()) {
                    return self.save_place_form();
                }
                return self.test_place_form();
            }
            Lx::SaveFresh => return self.save_edit(true),
            Lx::Added(Ok(added)) => {
                self.places.form = None;
                self.places.start = None;
                self.places.not_remembered |= !added.remembered;
                self.places.error = added
                    .trouble
                    .as_ref()
                    .map(|e| crate::backup_ui::err_text(e));
                let mut tasks = vec![self.load_backup()];
                if let Some(space) = added.link {
                    tasks.push(self.open_link(space, None));
                }
                if added.backup {
                    tasks.push(self.back_up_now());
                }
                return Task::batch(tasks);
            }
            Lx::Added(Err(e)) => {
                self.places.start = None;
                if let Some(f) = self.place_form() {
                    f.saving = false;
                    f.form.note_error(&e);
                    f.error = Some(crate::backup_ui::err_text(&e));
                }
            }
            Lx::Edited(Ok(remembered)) => {
                self.places.form = None;
                self.places.not_remembered |= !remembered;
                self.backup.size = None;
                return self.load_backup();
            }
            Lx::Edited(Err(e)) => {
                if let Some(f) = self.place_form() {
                    f.saving = false;
                    f.form.note_error(&e);
                    if matches!(*e, CoreError::Place(PlaceError::NothingThere)) {
                        f.ask_fresh = true;
                    } else {
                        f.error = Some(crate::backup_ui::err_text(&e));
                    }
                }
            }
            Lx::AskRemove(on) => {
                if let Some(f) = self.place_form() {
                    f.confirm_remove = on;
                }
            }
            Lx::Remove => {
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                let Some(f) = self.place_form() else {
                    return Task::none();
                };
                let Some(id) = f.edit else {
                    return Task::none();
                };
                f.saving = true;
                if f.backup {
                    engine.cancel_backup();
                }
                return Task::perform(
                    async move { engine.remove_place(id).await.map_err(Arc::new) },
                    |r| lx(Lx::Removed(r)),
                );
            }
            Lx::Removed(r) => {
                self.places.form = None;
                self.backup.passphrase = None;
                if let Err(e) = r {
                    self.places.error = Some(crate::backup_ui::err_text(&e));
                }
                self.forget_backup_state();
                return self.load_backup();
            }
            Lx::Switch(id, Job::Backup, true) => {
                let Some(name) = self.places.place(id).map(|p| p.name.clone()) else {
                    return Task::none();
                };
                match self.ask_start(Some(id), name) {
                    Some(s) => self.places.start = Some(s),
                    None => return self.switch_place(id, Job::Backup, true, Vec::new()),
                }
            }
            Lx::Switch(id, job, on) => return self.switch_place(id, job, on, Vec::new()),
            Lx::Switched(job, r) => {
                let went = self.places.switching.take();
                self.places.start = None;
                let mut tasks = Vec::new();
                match r {
                    Ok(Some(space)) => tasks.push(self.open_link(space, None)),
                    Ok(None) => {}
                    Err(e) => self.places.error = Some(crate::backup_ui::err_text(&e)),
                }
                if job == Job::Backup {
                    self.forget_backup_state();
                    if self.places.error.is_none() && went.is_some_and(|(_, _, on)| on) {
                        tasks.push(self.back_up_now());
                    }
                }
                tasks.push(self.load_backup());
                return Task::batch(tasks);
            }
            Lx::StartModels(lib, on) => {
                if let Some(s) = &mut self.places.start
                    && let Some(m) = s.models.iter_mut().find(|(id, _)| *id == lib)
                {
                    m.1 = on;
                }
            }
            Lx::StartConfirm => {
                let Some(s) = self.places.start.clone() else {
                    return Task::none();
                };
                return match s.place {
                    Some(id) => self.switch_place(id, Job::Backup, true, s.models),
                    None if self.places.form.as_ref().is_some_and(|f| !f.saving) => {
                        self.add_place(s.models)
                    }
                    None => Task::none(),
                };
            }
            Lx::StartBack => self.places.start = None,
            Lx::Prompt(id, field, value) => {
                let p = self.places.prompts.entry(id).or_default();
                p.error = None;
                match field {
                    Field::Secret => p.login = value,
                    _ => p.passphrase = value,
                }
            }
            Lx::PromptRemember(id, on) => {
                self.places.prompts.entry(id).or_default().remember = on;
            }
            Lx::Unlock(id) => {
                let (Some(engine), Some(missing)) = (
                    self.engine.clone(),
                    self.places.place(id).map(|p| p.missing),
                ) else {
                    return Task::none();
                };
                let p = self.places.prompts.entry(id).or_default();
                if !p.ready(missing) {
                    return Task::none();
                }
                p.busy = true;
                p.error = None;
                let login = missing.login.then(|| p.login.clone());
                let pass = missing.passphrase.then(|| p.passphrase.clone());
                let remember = p.remember;
                return Task::perform(
                    async move {
                        engine
                            .unlock_place(id, login.as_deref(), pass.as_deref(), remember)
                            .await
                            .map(|stored| stored || !remember)
                            .map_err(Arc::new)
                    },
                    move |r| lx(Lx::Unlocked(id, r)),
                );
            }
            Lx::Unlocked(id, Ok(stored)) => {
                self.places.prompts.remove(&id);
                self.places.not_remembered |= !stored;
                self.backup
                    .attention
                    .retain(|a| !matches!(a, Attention::PassphraseNeeded | Attention::Credentials));
                // Libraries waiting after a restore can now offer their files.
                return Task::batch([self.load_backup(), self.load_pending()]);
            }
            Lx::Unlocked(id, Err(e)) => {
                let p = self.places.prompts.entry(id).or_default();
                p.busy = false;
                p.error = Some(crate::backup_ui::err_text(&e));
            }
            Lx::DismissError => self.places.error = None,
            Lx::DismissNote => self.places.not_remembered = false,
        }
        Task::none()
    }

    /// Backups go somewhere else now: what was shown about the old place
    /// doesn't count.
    fn forget_backup_state(&mut self) {
        self.backup.size = None;
        self.backup.attention.clear();
        self.backup.confirm_models = None;
    }
}

/// Address, login and name of a target, for the form and the cards.
impl Form {
    pub fn from_target(target: &Target) -> Form {
        let mut f = Form::new();
        let text = |p: &std::path::Path| p.display().to_string();
        match target.clone() {
            Target::Folder { path } => {
                f.set_kind(Kind::Folder);
                f.path = text(&path);
            }
            Target::S3 {
                endpoint,
                bucket,
                region,
                key_id,
                prefix,
            } => {
                f.set_kind(Kind::S3);
                (f.endpoint, f.bucket, f.region) = (endpoint, bucket, region);
                (f.key_id, f.prefix) = (key_id, prefix);
            }
            Target::WebDav { url, user } => {
                f.set_kind(Kind::WebDav);
                (f.url, f.user) = (url, user);
            }
            Target::Sftp {
                host,
                port,
                user,
                path,
                key_file,
            } => {
                f.set_kind(Kind::Sftp);
                (f.host, f.user, f.sftp_path) = (host, user, path);
                f.port = port.to_string();
                f.key_file = key_file.map(|k| text(&k)).unwrap_or_default();
            }
            Target::Ftps {
                host,
                port,
                user,
                path,
                implicit,
                trusted_cert,
            } => {
                f.set_kind(Kind::Ftps);
                (f.host, f.user, f.sftp_path) = (host, user, path);
                f.port = port.to_string();
                (f.implicit, f.trusted_cert) = (implicit, trusted_cert);
            }
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use printdex_core::backup::BackupKind;
    use printdex_core::ids::Uuid;
    use printdex_core::{EngineEvent, LibraryKind};

    fn app() -> App {
        App::new(crate::app::Options::in_memory(PathBuf::from(
            "/nonexistent",
        )))
    }

    fn lib(n: u128, kind: LibraryKind) -> Library {
        Library {
            id: LibraryId(Uuid::from_u128(n)),
            path: PathBuf::from(format!("/lib/{n}")),
            display_name: format!("Lib {n}"),
            kind,
            change_mode: printdex_core::ChangeMode::Auto,
            sidecar_enabled: false,
            last_full_scan_at: None,
            read_only: false,
            folder_count: None,
        }
    }

    fn place(id: i64, backup: bool) -> PlaceInfo {
        PlaceInfo {
            id,
            at: PlaceAt::Target(Target::Folder {
                path: format!("/mnt/p{id}").into(),
            }),
            name: format!("p{id}"),
            location: format!("/mnt/p{id}"),
            encrypted: false,
            backup,
            sync: false,
            space: None,
            last_backup: None,
            missing: Missing::default(),
        }
    }

    fn server() -> PlaceForm {
        let mut f = PlaceForm::new(&[]);
        f.set_kind(Kind::Ftps);
        f.set(Field::Host, "nas.local".into());
        f.set(Field::User, "me".into());
        f.set(Field::Secret, "pw".into());
        f
    }

    fn found(backup: Found, sync: Found) -> PlaceCheck {
        PlaceCheck {
            backup,
            sync,
            computers: 1,
        }
    }

    #[test]
    fn a_new_place_asks_for_what_it_needs() {
        let mut f = PlaceForm::new(&[]);
        assert!(f.backup && !f.sync && !f.form.encrypted);
        assert_eq!(f.save_blocker(), Some(t("place-need-fields")));
        f.set(Field::Path, "/media/usb".into());
        assert!(f.can_save());
        f.backup = false;
        assert_eq!(f.save_blocker(), Some(t("place-need-job")));
        // Servers start encrypted and need their password.
        let mut f = server();
        assert!(f.form.encrypted);
        assert_eq!(f.save_blocker(), Some(t("backup-need-passphrase")));
        f.set(Field::Passphrase, "orbit violin".into());
        assert_eq!(f.save_blocker(), Some(t("backup-passphrase-mismatch")));
        f.set(Field::Passphrase2, "orbit violin".into());
        assert_eq!(f.save_blocker(), Some(t("backup-need-ack")));
        f.form.ack = true;
        assert!(f.can_save());
        f.set(Field::Secret, String::new());
        assert_eq!(f.save_blocker(), Some(t("backup-need-secret")));
    }

    #[test]
    fn inside_a_library_is_for_sync_only() {
        let mut f = PlaceForm::new(&[]);
        f.set_inside();
        assert!(f.sync && !f.backup && !f.form.encrypted);
        assert_eq!(f.save_blocker(), Some(t("place-need-library")));
        f.library = Some(LibraryId(Uuid::from_u128(1)));
        assert!(f.can_save());
        f.set_kind(Kind::Folder);
        assert!(f.backup && !f.sync);
    }

    #[test]
    fn what_is_there_already_fills_the_form() {
        // Encrypted data: its own passphrase is asked for, once.
        let mut f = server();
        assert!(f.take(found(Found::Locked, Found::Locked)));
        assert!(f.sync && f.joining());
        assert_eq!(f.save_blocker(), Some(t("place-need-existing")));
        f.set(Field::Passphrase, "theirs".into());
        assert!(f.can_save());
        // It opens: nothing left to look at.
        f.probe = Probe::Testing;
        assert!(f.joining(), "testing again forgot what is there");
        assert!(!f.take(found(Found::Opens, Found::Opens)));
        // Data without a passphrase: none is asked for.
        let mut f = server();
        assert!(f.take(found(Found::Opens, Found::Nothing)));
        assert!(!f.form.encrypted && !f.sync && f.can_save());
        let mut f = server();
        f.set(Field::Passphrase, "new".into());
        assert!(f.take(found(Found::Plain, Found::Nothing)));
        assert!(!f.form.encrypted);
        // Nothing there: the form stays as it is.
        let mut f = server();
        assert!(!f.take(found(Found::Nothing, Found::Nothing)));
        assert!(f.form.encrypted && !f.joining());
        // Another address forgets what was found.
        f.set(Field::Host, "other".into());
        assert_eq!(f.probe, Probe::None);
    }

    #[test]
    fn editing_keeps_the_login_and_address() {
        let target = Target::Ftps {
            host: "nas.local".into(),
            port: 2121,
            user: "me".into(),
            path: "/printdex".into(),
            implicit: false,
            trusted_cert: Some("AA:BB".into()),
        };
        let p = PlaceInfo {
            at: PlaceAt::Target(target.clone()),
            encrypted: true,
            ..place(3, true)
        };
        let f = PlaceForm::edit(&p);
        assert_eq!(f.at(), Some(PlaceAt::Target(target)));
        assert!(f.can_save(), "an empty password keeps the stored one");
    }

    #[test]
    fn moving_backups_asks_first() {
        let mut a = app();
        a.places.list = vec![place(1, true), place(2, false)];
        let _ = a.on_places(Lx::Switch(2, Job::Backup, true));
        let s = a.places.start.clone().unwrap();
        assert_eq!((s.place, s.from.as_deref()), (Some(2), Some("p1")));
        assert!(a.places.switching.is_none());
        let _ = a.on_places(Lx::StartBack);
        assert!(a.places.start.is_none());
    }

    #[test]
    fn the_first_upload_shows_the_libraries() {
        let mut a = app();
        a.libraries = vec![lib(1, LibraryKind::Local), lib(2, LibraryKind::Network)];
        a.places.list = vec![place(1, false)];
        let _ = a.on_places(Lx::Switch(1, Job::Backup, true));
        let s = a.places.start.clone().unwrap();
        assert_eq!(s.from, None);
        let on: Vec<_> = s.models.iter().map(|m| m.1).collect();
        assert_eq!(on, [true, false]);
        let _ = a.on_places(Lx::StartModels(s.models[0].0, false));
        assert!(!a.places.start.as_ref().unwrap().models[0].1);
        // Chosen before: switching on again has nothing to ask.
        a.places.start = None;
        a.backup.config = Some(BackupConfig {
            libraries: s.models,
            ..BackupConfig::default()
        });
        let _ = a.on_places(Lx::Switch(1, Job::Backup, true));
        assert!(a.places.start.is_none());
    }

    #[test]
    fn only_missing_secrets_are_asked_for() {
        let mut p = Prompt::default();
        assert!(p.remember);
        let login = Missing {
            login: true,
            passphrase: false,
        };
        assert!(!p.ready(login));
        p.login = "pw".into();
        assert!(p.ready(login));
        assert!(!p.ready(Missing {
            passphrase: true,
            ..login
        }));
        assert_eq!(t(missing_key(login)), "Password needed");
    }

    #[test]
    fn a_warning_about_storing_stays_after_adding() {
        let mut a = app();
        a.places.form = Some(PlaceForm::new(&[]));
        let _ = a.on_places(Lx::Added(Ok(Added {
            remembered: false,
            backup: true,
            link: None,
            trouble: None,
        })));
        assert!(a.places.form.is_none() && a.places.not_remembered);
        let _ = a.on_places(Lx::DismissNote);
        assert!(!a.places.not_remembered);
    }

    #[test]
    fn one_sidebar_line_shows_the_most_urgent() {
        let now = 1_000_000 + 2 * 60_000;
        let mut a = app();
        assert_eq!(status(&a, now), None);
        a.places.list = vec![place(1, false)];
        assert_eq!(status(&a, now).unwrap().0, t("place-status-off"));
        // Backup on, never run.
        a.places.list = vec![place(1, true)];
        a.backup.config = Some(BackupConfig {
            targets: vec![printdex_core::backup::TargetConfig {
                id: 1,
                target: Target::Folder {
                    path: "/mnt/p1".into(),
                },
                encrypted: false,
            }],
            ..BackupConfig::default()
        });
        a.backup.secrets_known = true;
        assert_eq!(status(&a, now).unwrap().0, t("backup-status-idle"));
        // Running beats quiet.
        let _ = a.on_backup_event(EngineEvent::BackupStarted {
            kind: BackupKind::Data,
        });
        assert_eq!(status(&a, now).unwrap().1, Tone::Busy);
        // A problem beats running.
        a.places.list[0].missing.login = true;
        let (s, tone) = status(&a, now).unwrap();
        assert_eq!((s.as_str(), tone), ("Password needed", Tone::Attention));
        // ... but not at a place nothing uses.
        a.places.list[0].backup = false;
        assert_ne!(status(&a, now).unwrap().1, Tone::Attention);
    }
}
