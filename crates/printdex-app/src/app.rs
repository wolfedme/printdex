//! Application state and update logic (Elm style). Views live in `view`.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;

use iced::futures::{Stream, stream};
use iced::keyboard::{self, key};
use iced::widget::scrollable::{AbsoluteOffset, RelativeOffset};
use iced::widget::{Id, operation};
use iced::{Event, Size, Subscription, Task, event, mouse, window};
use printdex_core::diagnostics::{self, CrashReport};
use printdex_core::{
    AttemptResult, CoreError, Engine, EngineEvent, Grouping, Library, LibraryId, LibraryStatus,
    ModelDetail, ModelHit, ModelId, PartInfo, ScanPhase, ScanSummary, Scope, SectionKey, SortOrder,
    TaskName, ThumbTarget,
};
use tokio_util::sync::CancellationToken;

use crate::filters::{self, Chip};
use crate::grid::GridMetrics;
use crate::i18n::{Arg, t, t_args};
use crate::motion::{Cue, Motion};
use crate::nav::{self, Move};
use crate::org::{Org, OrgState};
use crate::prints::{Pr, PrintsUi};
use crate::search::{CardPage, Found, PAGE, SearchState, Ticket};
use crate::sections::{Layout, SECTION_GAP, SECTION_HEADING};
use crate::settings::{Settings, ThemeMode, Translucency, ViewMode};
use crate::theme::{self, ColorTheme, Mode, Palette, Surface};
use crate::thumbs::Thumbs;
use crate::viewer::{self, Viewer};

/// Widget ids the update logic talks to.
pub fn search_id() -> Id {
    Id::new("search")
}

pub fn rename_id() -> Id {
    Id::new("rename")
}

pub fn grid_id() -> Id {
    Id::new("grid")
}

/// Toolbar height: 12px padding above and below a 32px control.
pub const TOOLBAR_HEIGHT: f32 = theme::S5 * 2.0 + theme::CONTROL_HEIGHT;
/// Space above the first and below the last grid row.
pub const GRID_PAD_Y: f32 = theme::S6;
/// Space left and right of the grid.
pub const GRID_PAD_X: f32 = theme::S7;
/// Initial window size (the DESIGN.md mock width).
pub const INITIAL_WINDOW: Size = Size::new(1280.0, 800.0);
/// Smallest window: the model header, the log form's side column and the
/// toolbar still fit, in their compact form.
pub const MIN_WINDOW: Size = Size::new(1024.0, 640.0);
/// Below this content width (window minus sidebar), toolbars, headers and
/// the status bar switch to their compact form: icon-only secondary
/// actions and fewer key hints.
pub const COMPACT_BELOW: f32 = 960.0;

/// Startup options from the command line and the settings file.
#[derive(Clone, Debug)]
pub struct Options {
    pub data_dir: PathBuf,
    /// Folder for caches (thumbnails); safe to delete.
    pub cache_dir: PathBuf,
    /// Where `settings.toml` lives; `None` keeps settings in memory only.
    pub config_dir: Option<PathBuf>,
    /// One-off light/dark override (`--mode`); never saved.
    pub mode: Option<Mode>,
    /// Settings as loaded at startup.
    pub settings: Settings,
    /// What loading `settings.toml` found at startup.
    pub settings_status: crate::settings::ConfigStatus,
    /// Whether the window was created transparent with an OS blur. Fixed
    /// for the window's lifetime.
    pub glass_window: bool,
    /// A crash record from an earlier run that the person hasn't seen yet.
    pub crash: Option<CrashReport>,
}

/// What Settings > About > Report a bug does.
#[derive(Clone, Debug)]
pub enum ReportUx {
    /// Open a prefilled GitHub issue in the browser.
    OpenIssue,
    /// Ask where to save the diagnostics zip, then write it.
    SaveDiagnostics,
    /// The zip was written to this path, or why it wasn't.
    Saved(Result<PathBuf, String>),
}

/// What the crash notice's buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrashUx {
    /// Reveal the crash file in the file manager.
    Show,
    /// Open Settings > About, where a bug report is made.
    Report,
    /// Hide the notice and remember it was seen.
    Dismiss,
}

impl Options {
    /// Options for tests and tools: no settings file, solid window.
    #[cfg(test)]
    pub fn in_memory(data_dir: PathBuf) -> Options {
        Options {
            cache_dir: data_dir.join("cache"),
            data_dir,
            config_dir: None,
            mode: None,
            settings: Settings::default(),
            settings_status: crate::settings::ConfigStatus::Ok,
            glass_window: false,
            crash: None,
        }
    }
}

/// The model view's content.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelView {
    Loading(ModelId),
    Loaded {
        detail: ModelDetail,
        part: usize,
    },
    /// Gone from the library (removed by a rescan, or never there).
    Missing(ModelId),
}

/// How long model changes gather before the grid, lists and previews are
/// refreshed once for all of them (a bulk edit sends one event per model).
pub const CHANGE_WINDOW: std::time::Duration = std::time::Duration::from_millis(100);

/// Model changes waiting for [`CHANGE_WINDOW`] to close.
#[derive(Debug, Default)]
pub struct PendingChanges {
    /// A refresh is scheduled.
    pub armed: bool,
    pub ids: std::collections::HashSet<ModelId>,
    /// Engine events were lost (the app fell behind): refresh everything.
    pub everything: bool,
}

/// One refresh [`App::refresh_changes`] did (tests).
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeRefresh {
    pub models: usize,
    /// The open model whose data was reloaded.
    pub reloaded: Option<ModelId>,
    pub everything: bool,
}

impl ModelView {
    pub fn id(&self) -> ModelId {
        match self {
            ModelView::Loading(id) | ModelView::Missing(id) => *id,
            ModelView::Loaded { detail, .. } => detail.id,
        }
    }
}

/// The section shown on the Settings screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsSection {
    #[default]
    Libraries,
    Appearance,
    Apps,
    Ai,
    Storage,
    /// Backup & sync.
    Backup,
    Presets,
    About,
}

/// Which screen fills the main area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Library,
    Model(ModelId),
    Settings,
    Filament,
    /// Printers and their maintenance.
    Printers,
    /// Slicer presets and their history.
    Presets,
    /// The print queue page.
    Queue,
}

/// Startup state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Boot {
    Opening,
    Ready,
    /// The engine didn't open the data folder `dir`.
    Failed {
        dir: PathBuf,
        reason: BootFailure,
    },
}

/// Why the data folder didn't open, by what the user can do about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootFailure {
    /// A newer Printdex used it last: update Printdex.
    TooNew,
    /// The database is damaged: set it aside and start fresh.
    Corrupt,
    /// The folder or database can't be written: fix permissions.
    ReadOnly,
    /// The disk is full: free space and try again.
    DiskFull,
    /// Another Printdex has the folder open: close it, then try again.
    AlreadyRunning,
    Other,
}

impl BootFailure {
    pub fn of(e: &CoreError) -> BootFailure {
        match e {
            CoreError::DataTooNew(_) => BootFailure::TooNew,
            CoreError::DataCorrupt(_) => BootFailure::Corrupt,
            CoreError::DataReadOnly(_) => BootFailure::ReadOnly,
            CoreError::DiskFull(_) => BootFailure::DiskFull,
            CoreError::AlreadyRunning(_) => BootFailure::AlreadyRunning,
            _ => BootFailure::Other,
        }
    }
}

/// What the buttons on the "could not open" screen do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BootUx {
    /// Move the damaged database aside, then open again.
    SetAside,
    /// Open again (after freeing disk space).
    Retry,
    /// Open the data folder in the file manager.
    ShowFolder,
    /// Open a prefilled bug report.
    Report,
}

/// The "could not open" screen's title and explanation for `reason`.
pub(crate) fn boot_failure_text(reason: BootFailure, dir: &std::path::Path) -> (String, String) {
    let path = || [("path", Arg::str(dir.display().to_string()))];
    match reason {
        BootFailure::TooNew => (t("boot-too-new-title"), t("boot-too-new")),
        BootFailure::Corrupt => (t("boot-corrupt-title"), t_args("boot-corrupt", &path())),
        BootFailure::ReadOnly => (t("boot-read-only-title"), t_args("boot-read-only", &path())),
        BootFailure::DiskFull => (t("boot-disk-full-title"), t_args("boot-disk-full", &path())),
        BootFailure::AlreadyRunning => (
            t("boot-already-running-title"),
            t_args("boot-already-running", &path()),
        ),
        BootFailure::Other => (t("boot-other-title"), t_args("app-open-failed", &path())),
    }
}

/// Opens the engine on `dir`; the result is the boot message.
pub(crate) async fn open_engine(dir: PathBuf, cache: PathBuf) -> Message {
    let opened = Engine::open_with_cache(&dir, &cache).await;
    if let Ok(engine) = &opened {
        // Before backups and sync start. Both work without it, so a failure
        // is only noted.
        if let Err(e) = engine.carry_over_places().await {
            tracing::warn!(error = %e, "joining backup and sync places");
        }
    }
    Message::Booted(opened.map_err(Arc::new))
}

/// Sets the damaged database in `dir` aside (off the UI thread).
pub(crate) async fn set_aside(dir: PathBuf) -> Message {
    let r = tokio::task::spawn_blocking(move || Engine::set_aside_database(&dir))
        .await
        .unwrap_or_else(|e| {
            Err(CoreError::Io {
                path: PathBuf::new(),
                source: std::io::Error::other(e),
            })
        });
    Message::SetAside(r.map_err(Arc::new))
}

/// Progress of one library's running scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanState {
    pub phase: ScanPhase,
    pub done: u64,
    pub total: u64,
}

/// Grid scroll position and size, from the scrollable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridViewport {
    pub offset: f32,
    pub height: f32,
}

/// How the overview arranges results: folder sections when the setting is
/// on, except a collection shown in its own order.
fn grouping_for(settings: &Settings, scope: &Scope, sort: SortOrder) -> Grouping {
    let own_order = matches!(scope, Scope::Collection(_)) && sort == SortOrder::Collection;
    if settings.group_by_folder && !own_order {
        Grouping::Folder
    } else {
        Grouping::Flat
    }
}

pub struct App {
    pub options: Options,
    pub engine: Option<Engine>,
    /// Multi-select, file action dialogs, undo toast, Open with.
    pub files: crate::files::FilesUi,
    pub updates: crate::updates::Updates,
    /// Release notes shown over the app ("What's new").
    pub whats_new: Option<Vec<crate::whats_new::Release>>,
    /// The keyboard shortcuts sheet is open.
    pub shortcuts: bool,
    /// Settings › AI and the advice panels.
    pub ai: crate::ai_ui::AiUi,
    /// Settings › Backup and the sidebar status line.
    pub places: crate::places_ui::PlacesUi,
    pub backup: crate::backup_ui::BackupUi,
    /// Settings › Sync, the sidebar sync line and the model view's
    /// "Edited elsewhere".
    pub sync: crate::sync_ui::SyncUi,
    /// The Filament screen and its forms.
    pub filament: crate::filament_ui::FilamentUi,
    /// The Printers screen: maintenance, panels and the Done toast.
    pub printers: crate::printers_ui::PrintersUi,
    /// The Presets screen and Settings › Presets.
    pub presets: crate::presets_ui::PresetsUi,
    /// Restore wizard, library relinks and single-model restore.
    pub restore: crate::restore_ui::RestoreUi,
    /// Watches libraries for changes and offline shares while the app runs.
    pub monitor: Option<Arc<printdex_core::Monitor>>,
    /// Keeps slicer preset history while the app runs.
    pub preset_watch: Option<Arc<printdex_core::presets_api::PresetWatch>>,
    pub boot: Boot,
    /// Where a damaged database was set aside: shown once the engine opens,
    /// beside the stopped-task toasts, until dismissed.
    pub boot_note: Option<String>,
    pub libraries: Vec<Library>,
    pub counts: HashMap<LibraryId, u64>,
    pub scans: HashMap<LibraryId, ScanState>,
    /// Parts still waiting to be measured (0 when idle or switched off).
    pub measuring_left: u64,
    /// With a "Fits on" chip: models of the results with a part not
    /// measured yet (they can't show as fitting or not).
    pub unmeasured_here: u64,
    /// The query `unmeasured_here` was counted for.
    unmeasured_for: Option<crate::search::Query>,
    count_gate: crate::filters::CountGate,
    /// Libraries whose first scan is running (just added), so its
    /// summary says what was found rather than what changed.
    pub first_scans: std::collections::HashSet<LibraryId>,
    pub search: SearchState,
    pub selected: Option<ModelId>,
    /// Folder sections folded in the overview (this session only).
    pub folded: HashSet<SectionKey>,
    pub hovered: Option<ModelId>,
    pub error: Option<String>,
    pub screen: Screen,
    pub model: Option<ModelView>,
    /// Model changes not yet shown (see [`CHANGE_WINDOW`]).
    pub changes: PendingChanges,
    /// Refreshes done for model changes (tests).
    #[cfg(test)]
    pub change_refreshes: Vec<ChangeRefresh>,
    /// The text of each search run (tests).
    #[cfg(test)]
    pub search_runs: Vec<String>,
    /// Active filter chips, in the order they were added.
    pub chips: Vec<Chip>,
    pub filter_menu: bool,
    pub settings_section: SettingsSection,
    /// The unseen crash the notice above the library is about.
    pub crash: Option<CrashReport>,
    /// Engine tasks that stopped after repeated errors, each with a toast
    /// until dismissed, oldest first.
    pub stopped: Vec<TaskName>,
    /// The folder on a full disk a background writer reported last: one
    /// toast until dismissed, whatever the number of folders (a newer
    /// report replaces the path).
    pub disk_full: Option<PathBuf>,
    /// A startup note (a config file was set aside), shown once at boot.
    pub config_notice: Option<String>,
    /// Never save over `settings.toml`: it is broken and couldn't be set
    /// aside, or a data restore put it back and the restart is pending.
    pub settings_kept: bool,
    /// Likewise for `apps.toml`.
    pub apps_kept: bool,
    /// The library whose "Remove" asks for confirmation.
    pub confirm_remove: Option<LibraryId>,
    /// Per library: how many paths its scans skipped, and the first few.
    pub skips: HashMap<LibraryId, (u64, Vec<printdex_core::SkippedFile>)>,
    /// The library whose skipped paths are showing in Settings.
    pub skips_open: Option<LibraryId>,
    /// Libraries whose folder can't be reached, with the time it was
    /// noticed ("14:02"). Their models stay browsable.
    pub offline: HashMap<LibraryId, String>,
    /// The library being renamed, with the edited name.
    pub renaming: Option<(LibraryId, String)>,
    pub settings: Settings,
    pub motion: Motion,
    /// The OS's light/dark preference, used when the mode is System.
    pub system_mode: Mode,
    pub window: Size,
    /// Whether the window is maximised (own title bar only).
    pub maximized: bool,
    /// The mouse went down on the own title bar and hasn't moved yet.
    pub bar_pressed: bool,
    pub viewport: Option<GridViewport>,
    pub thumbs: Thumbs,
    /// The model view's 3D preview.
    pub viewer: Viewer,
    /// Thumbnail cache size on disk, when last measured.
    pub cache_usage: Option<u64>,
    pub clearing_cache: bool,
    /// Tags, collections, notes and source of the open model.
    pub org: OrgState,
    /// Recipe editor, print log and the "Log a print" form.
    pub prints: PrintsUi,
    /// The queue popover and toast.
    pub queue: crate::queue_ui::QueueUi,
    cancel: CancellationToken,
    started: std::time::Instant,
}

/// What is on screen, as far as motion cares: `App::update` compares it
/// before and after each message and cues whatever just appeared
/// (DESIGN.md "Motion"), so every way of opening a dialog, toast or screen
/// gets the same entrance without each handler remembering to start it.
#[derive(PartialEq)]
struct Seen {
    screen: Screen,
    section: SettingsSection,
    dialog: bool,
    menu: (bool, bool, bool, bool),
    /// A list opened from inside a popover (the queue popover's "After…").
    sub_menu: bool,
    toast: (Option<u64>, bool, bool),
    saved_toast: bool,
    notes: usize,
    form: bool,
    fresh: Option<printdex_core::AttemptId>,
    filter_bar: bool,
    selection_bar: bool,
    error: bool,
    nav: Option<Scope>,
    /// The open model's tags.
    tags: Option<(ModelId, Vec<String>)>,
    /// The queue drawer beside the library.
    drawer: bool,
}

impl Seen {
    fn of(app: &App) -> Seen {
        let on_library = !matches!(
            app.screen,
            Screen::Settings
                | Screen::Filament
                | Screen::Printers
                | Screen::Presets
                | Screen::Queue
        );
        Seen {
            screen: app.screen,
            section: app.settings_section,
            dialog: app.files.dialog.is_some() || app.whats_new.is_some() || app.shortcuts,
            menu: (
                app.files.open_menu,
                app.files.material_menu,
                app.sync.popover,
                app.queue.popover.is_some() || app.queue.board.time_menu,
            ),
            sub_menu: app.queue.popover.as_ref().is_some_and(|p| p.after_open),
            toast: (
                app.files
                    .toast
                    .as_ref()
                    .map(|(_, seq)| *seq)
                    .or(app.visible_queue_toast().map(|q| q.seq)),
                app.files.note.is_some(),
                app.files.info.is_some(),
            ),
            saved_toast: app.prints.toast.is_some(),
            notes: app.stopped.len()
                + usize::from(app.disk_full.is_some())
                + usize::from(app.boot_note.is_some()),
            form: app.prints.form.is_some(),
            fresh: app.prints.fresh,
            filter_bar: app.filter_menu,
            selection_bar: !app.files.picked.is_empty(),
            error: app.error.is_some(),
            nav: on_library.then(|| app.search.query.scope.clone()),
            tags: app.org.data.as_ref().map(|(id, d)| (*id, d.tags.clone())),
            drawer: app.drawer_shown() && app.screen == Screen::Library,
        }
    }

    /// Cues what is new in `self` compared with `before`.
    fn cue_changes(&self, before: &Seen, motion: &mut Motion) {
        if self == before {
            return;
        }
        let now = std::time::Instant::now();
        // A screen change brings its own fade; what comes with it does
        // not fade on top.
        if self.screen != before.screen {
            motion.cue(Cue::Screen, now);
        } else if self.section != before.section && self.screen == Screen::Settings {
            motion.cue(Cue::Section, now);
        }
        if self.dialog && !before.dialog {
            motion.cue(Cue::Dialog, now);
        }
        let opened = |now: bool, was: bool| now && !was;
        if opened(self.menu.0, before.menu.0)
            || opened(self.menu.1, before.menu.1)
            || opened(self.menu.2, before.menu.2)
            || opened(self.menu.3, before.menu.3)
        {
            motion.cue(Cue::Menu, now);
        }
        if self.sub_menu && !before.sub_menu {
            motion.cue(Cue::SubMenu, now);
        }
        let toast_shown = self.toast.0.is_some() || self.toast.1 || self.toast.2;
        if toast_shown && self.toast != before.toast {
            motion.cue(Cue::Toast, now);
        }
        if self.saved_toast && !before.saved_toast {
            // After the new entry has slotted in.
            motion.cue_after(Cue::SavedToast, now, crate::motion::TOAST_DELAY);
        }
        if self.notes > before.notes {
            motion.cue(Cue::Note, now);
        }
        if !self.form && before.form && self.screen == before.screen {
            motion.cue(Cue::PanelOut, now);
        }
        if self.fresh.is_some() && self.fresh != before.fresh {
            motion.cue(Cue::Entry, now);
        }
        if self.filter_bar && !before.filter_bar {
            motion.cue(Cue::FilterBar, now);
        }
        if self.selection_bar && !before.selection_bar {
            motion.cue(Cue::SelectionBar, now);
        }
        if self.error && !before.error {
            motion.cue(Cue::Banner, now);
        }
        // Opened on the library (not arriving with a screen change, which
        // brings its own fade).
        if self.drawer && !before.drawer && self.screen == before.screen {
            motion.cue(Cue::Drawer, now);
        }
        // A tag added to the model on show pops in.
        if let (Some((id, tags)), Some((was_id, was))) = (&self.tags, &before.tags)
            && id == was_id
            && let Some(new) = tags.iter().find(|t| !was.contains(t))
        {
            motion.tag_added(new.clone(), now);
        }
        if self.nav != before.nav {
            motion.nav_changed(before.nav.clone(), self.nav.clone(), now);
        }
    }
}

/// The toast text for an engine task that stopped after repeated errors.
pub(crate) fn task_stopped_text(task: TaskName, libraries: &[Library]) -> String {
    let label = match task {
        TaskName::SidecarWriter => t("task-sidecars"),
        TaskName::Thumbnails => t("task-thumbnails"),
        TaskName::Monitor => t("task-monitor"),
        TaskName::LibraryWatcher(id) => {
            let name = libraries
                .iter()
                .find(|l| l.id == id)
                .map_or_else(|| t("task-library-unknown"), |l| l.display_name.clone());
            t_args("task-library-watch", &[("library", Arg::str(name))])
        }
        TaskName::BackupScheduler => t("task-backup"),
        TaskName::Sync => t("task-sync"),
        TaskName::PresetWatch => t("task-presets"),
    };
    t_args("task-stopped", &[("task", Arg::str(label))])
}

/// The toast text for a background writer that found the disk full.
pub(crate) fn disk_full_text(path: &std::path::Path) -> String {
    t_args(
        "disk-full",
        &[("path", Arg::str(path.display().to_string()))],
    )
}

/// Libraries and their present-model counts.
pub type LibrarySnapshot = (Vec<Library>, HashMap<LibraryId, u64>);

#[derive(Clone, Debug)]
pub enum Message {
    Booted(Result<Engine, Arc<CoreError>>),
    /// A button on the "could not open" screen.
    BootAction(BootUx),
    /// The damaged database was moved to this path, or why it wasn't.
    SetAside(Result<PathBuf, Arc<CoreError>>),
    /// Hide the "damaged database kept at …" note.
    DismissBootNote,
    MonitorStarted(Arc<printdex_core::Monitor>),
    PresetWatchStarted(Arc<printdex_core::presets_api::PresetWatch>),
    Files(crate::files::Fx),
    CrashNotice(CrashUx),
    /// Hide the "stopped after repeated errors" toast of this task.
    DismissTaskStopped(TaskName),
    /// Hide the "disk is full" toast.
    DismissDiskFull,
    Report(ReportUx),
    Updates(crate::updates::Ux),
    WhatsNew(crate::whats_new::Wx),
    /// Show or hide the keyboard shortcuts sheet.
    Shortcuts(bool),
    Places(crate::places_ui::Lx),
    Backup(crate::backup_ui::Bx),
    /// Adding or changing a backup target's passphrase.
    Passphrase(crate::passphrase::Px),
    Sync(crate::sync_ui::Sx),
    Ai(crate::ai_ui::Ax),
    Filament(crate::filament_ui::Fx),
    OpenFilament,
    Printers(crate::printers_ui::Px),
    Presets(crate::presets_ui::Pm),
    OpenPresets,
    /// Opens a web link (http or https only) in the browser.
    OpenUrl(String),
    OpenPrinters,
    /// The print queue page.
    OpenQueue,
    Restore(crate::restore_ui::Rx),
    Libraries(Result<LibrarySnapshot, Arc<CoreError>>),
    Engine(EngineEvent),
    /// The app fell behind the engine and this many events were lost.
    EventsLagged(u64),
    /// [`CHANGE_WINDOW`] closed: show the model changes gathered in it.
    ChangesSettled,
    /// How many models of the results (this query) wait to be measured.
    Unmeasured(crate::search::Query, u64, u64),
    /// The trailing wait of the debounced unmeasured count is over.
    UnmeasuredDue,
    SearchChanged(String),
    /// [`crate::search::SEARCH_DEBOUNCE`] passed after the keystroke that
    /// started this query run.
    SearchSettled(u64),
    /// Escape or "Clear search": clears the text and searches at once.
    ClearSearch,
    Results(Ticket, Result<Found, Arc<CoreError>>),
    /// Card facts of one page of the results (see [`crate::search::PAGE`]).
    Cards(CardPage, Result<Vec<ModelHit>, Arc<CoreError>>),
    SelectScope(Scope),
    /// A sort picked inside a collection (not saved).
    QuerySort(SortOrder),
    /// Folds or unfolds a folder section of the overview.
    ToggleSection(SectionKey),
    Org(Org),
    Prints(Pr),
    /// Queue and favourite from cards, keys and the selection bar.
    Queue(crate::queue_ui::Qu),
    /// Ctrl+Enter: saves whatever is being edited.
    SaveShortcut,
    PickLibrary,
    LibraryPicked(Option<PathBuf>),
    LibraryAdded(Result<Library, Arc<CoreError>>),
    ScanDone(LibraryId, Result<ScanSummary, Arc<CoreError>>),
    Rescan,
    Scrolled(GridViewport),
    WindowResized(Size),
    Window(crate::chrome::Wx),
    /// The button went down on a card or list row.
    Select(ModelId),
    /// The button was let go over a card or list row.
    Released(ModelId),
    Hover(Option<ModelId>),
    Nav(Move),
    FocusSearch,
    /// Tab (forward) or Shift+Tab (back): move keyboard focus.
    FocusMove(bool),
    Escape,
    SystemMode(iced::theme::Mode),
    DismissError,
    /// Open the selected model (Enter).
    OpenSelected,
    OpenModel(ModelId),
    OpenSettings,
    Back,
    /// The mouse's back button: out of a model or a screen, else up a
    /// folder.
    MouseBack,
    ShowSection(SettingsSection),
    /// A library's skipped paths, read after a scan.
    Skips(LibraryId, Box<(u64, Vec<printdex_core::SkippedFile>)>),
    ToggleSkips(LibraryId),
    AskRemove(LibraryId),
    CancelRemove,
    ConfirmRemove(LibraryId),
    StartRename(LibraryId),
    RenameInput(String),
    CommitRename,
    CancelRename,
    /// Result of a remove or rename.
    LibraryChanged(Result<(), Arc<CoreError>>),
    RescanLibrary(LibraryId),
    /// A reachability check finished; `scan` starts a scan when online.
    Status(LibraryId, Result<LibraryStatus, Arc<CoreError>>, bool),
    ToggleFilterMenu,
    ToggleChip(Chip),
    /// Remove every filter chip.
    ClearChips,
    ModelLoaded(ModelId, Result<Option<ModelDetail>, Arc<CoreError>>),
    SelectPart(usize),
    /// Open the selected part with the OS default app (O).
    OpenPart,
    /// Open a file with the OS default app.
    OpenFile(PathBuf),
    /// Show a file or folder in the OS file manager.
    ShowInFolder(PathBuf),
    /// Opens the folder a missing model was in (or its closest parent).
    ShowWhereItWas(PathBuf),
    Launched(Result<(), Arc<std::io::Error>>),
    SettingsChanged(Settings),
    /// A window frame while something animates.
    Frame(std::time::Instant),
    SettingsSaved(Result<(), Arc<std::io::Error>>),
    Viewer(viewer::Msg),
    /// Bytes the thumbnail cache uses.
    CacheUsage(u64),
    ClearCache,
    CacheCleared(Result<(), Arc<std::io::Error>>),
}

impl App {
    /// State before the engine is open.
    pub fn new(options: Options) -> App {
        let (apps, apps_status) = options
            .config_dir
            .as_deref()
            .map(crate::apps::Apps::load_with_status)
            .unwrap_or_default();
        use crate::settings::ConfigStatus as Cs;
        let settings_kept = options.settings_status.keeps_file();
        let apps_kept = apps_status.keeps_file();
        // Both files can be broken at once: say so for each.
        let notice = |status: &Cs, file: &str| match status {
            Cs::Ok => None,
            Cs::SetAside(_) => Some(t(&format!("{file}-broken"))),
            Cs::BrokenKept => Some(t(&format!("{file}-broken-kept"))),
            Cs::Unreadable => Some(t(&format!("{file}-unreadable"))),
        };
        let notices: Vec<String> = [
            notice(&options.settings_status, "settings"),
            notice(&apps_status, "apps"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let config_notice = (!notices.is_empty()).then(|| notices.join(". "));
        let settings = options.settings;
        let crash = options.crash.clone();
        let ai_file = options
            .config_dir
            .as_deref()
            .map(crate::ai_ui::AiFile::load)
            .unwrap_or_default();
        let mut search = SearchState::default();
        search.query.sort = settings.sort;
        search.query.grouping = grouping_for(&settings, &search.query.scope, settings.sort);
        App {
            options,
            engine: None,
            monitor: None,
            preset_watch: None,
            updates: crate::updates::Updates::default(),
            whats_new: None,
            shortcuts: false,
            places: crate::places_ui::PlacesUi::default(),
            backup: crate::backup_ui::BackupUi::default(),
            sync: crate::sync_ui::SyncUi::default(),
            ai: crate::ai_ui::AiUi {
                file: ai_file,
                ..Default::default()
            },
            filament: crate::filament_ui::FilamentUi::default(),
            printers: crate::printers_ui::PrintersUi::default(),
            presets: crate::presets_ui::PresetsUi::default(),
            restore: crate::restore_ui::RestoreUi::default(),
            files: crate::files::FilesUi {
                apps,
                ..Default::default()
            },
            boot: Boot::Opening,
            boot_note: None,
            libraries: Vec::new(),
            counts: HashMap::new(),
            scans: HashMap::new(),
            measuring_left: 0,
            unmeasured_here: 0,
            unmeasured_for: None,
            count_gate: Default::default(),
            first_scans: Default::default(),
            search,
            selected: None,
            folded: HashSet::new(),
            hovered: None,
            error: None,
            screen: Screen::Library,
            model: None,
            changes: PendingChanges::default(),
            #[cfg(test)]
            change_refreshes: Vec::new(),
            #[cfg(test)]
            search_runs: Vec::new(),
            motion: {
                let mut m = Motion::new(std::time::Instant::now());
                m.reduce = settings.reduce_motion;
                m
            },
            chips: Vec::new(),
            filter_menu: false,
            settings_section: SettingsSection::default(),
            crash,
            stopped: Vec::new(),
            disk_full: None,
            config_notice,
            settings_kept,
            apps_kept,
            confirm_remove: None,
            skips: HashMap::new(),
            skips_open: None,
            offline: HashMap::new(),
            renaming: None,
            settings,
            system_mode: Mode::default(),
            window: INITIAL_WINDOW,
            maximized: false,
            bar_pressed: false,
            viewport: None,
            thumbs: Thumbs::default(),
            viewer: Viewer::default(),
            cache_usage: None,
            clearing_cache: false,
            org: OrgState::default(),
            prints: PrintsUi::default(),
            queue: crate::queue_ui::QueueUi::default(),
            cancel: CancellationToken::new(),
            started: std::time::Instant::now(),
        }
    }

    /// Initial state and the tasks that open the engine and read the OS theme.
    pub fn boot(options: Options) -> (App, Task<Message>) {
        let open = Task::future(open_engine(
            options.data_dir.clone(),
            options.cache_dir.clone(),
        ));
        let mode = iced::system::theme().map(Message::SystemMode);
        let mut app = App::new(options);
        app.updates = crate::updates::Updates::start(app.settings.update_prereleases);
        let check = Task::done(Message::Updates(crate::updates::Ux::Tick));
        // A settings file from an earlier run means this isn't a fresh
        // install.
        let existing_install = app
            .options
            .config_dir
            .as_ref()
            .is_some_and(|d| d.join(crate::settings::FILE_NAME).exists());
        let whats_new = app.start_whats_new(existing_install);
        let notice = match app.config_notice.take() {
            Some(text) => app.show_info(text),
            None => Task::none(),
        };
        (app, Task::batch([open, mode, check, whats_new, notice]))
    }

    /// Light or dark right now: the `--mode` override, else the setting,
    /// else the OS.
    pub fn mode(&self) -> Mode {
        match (self.options.mode, self.settings.mode) {
            (Some(m), _) => m,
            (None, ThemeMode::Light) => Mode::Light,
            (None, ThemeMode::Dark) => Mode::Dark,
            (None, ThemeMode::System) => self.system_mode,
        }
    }

    /// Glass only in a transparent window and while translucency is on.
    pub fn surface(&self) -> Surface {
        if self.options.glass_window && self.settings.translucency == Translucency::Auto {
            Surface::Glass
        } else {
            Surface::Solid
        }
    }

    pub fn color_theme(&self) -> ColorTheme {
        self.settings.color_theme
    }

    /// The palette the settings ask for, without any cross-fade.
    pub fn target_palette(&self) -> Palette {
        Palette::new(self.color_theme(), self.mode(), self.surface())
    }

    /// The palette to draw now (mid cross-fade after a theme change).
    pub fn palette(&self) -> Palette {
        self.motion.palette(self.target_palette())
    }

    /// Runs `f`, cross-fading the colours if it changed the palette.
    fn fade_palette(&mut self, f: impl FnOnce(&mut App)) {
        let before = self.target_palette();
        let shown = self.palette();
        f(self);
        if self.target_palette() != before {
            self.motion
                .palette_changed(shown, std::time::Instant::now());
        }
    }

    pub(crate) fn set_selected(&mut self, id: Option<ModelId>) {
        self.motion
            .selection_changed(self.selected, id, std::time::Instant::now());
        self.selected = id;
    }

    /// Clears the selection if it is `id`, a model that no longer exists.
    pub(crate) fn forget_selection(&mut self, id: ModelId) {
        if self.selected == Some(id) {
            self.set_selected(None);
        }
    }

    pub fn title(&self) -> String {
        t("app-title")
    }

    pub fn theme(&self) -> iced::Theme {
        self.palette().iced_theme()
    }

    /// The window's own background. With glass it is clear: every pane
    /// already draws its translucent tint, and a tinted background under
    /// them stacked two layers (about 97% opaque), so the desktop never
    /// showed through.
    pub fn style(&self, theme: &iced::Theme) -> iced::theme::Style {
        let base = iced::theme::Base::base(theme);
        if self.surface() == Surface::Glass {
            iced::theme::Style {
                background_color: iced::Color::TRANSPARENT,
                ..base
            }
        } else {
            base
        }
    }

    /// Grid layout for the current window width.
    pub fn metrics(&self) -> GridMetrics {
        GridMetrics::for_width(
            self.window.width - theme::SIDEBAR_WIDTH - self.drawer_width() - 2.0 * GRID_PAD_X,
        )
    }

    /// Whether the content area is narrow enough for compact chrome.
    pub fn compact(&self) -> bool {
        self.window.width - theme::SIDEBAR_WIDTH < COMPACT_BELOW
    }

    /// The grid viewport, estimated from the window until the scrollable
    /// reports its real size.
    pub fn grid_viewport(&self) -> GridViewport {
        self.viewport.unwrap_or(GridViewport {
            offset: 0.0,
            height: (self.window.height - TOOLBAR_HEIGHT - theme::STATUSBAR_HEIGHT).max(0.0),
        })
    }

    /// Rows of the grid or list: folder sections when the results are
    /// grouped, plain rows otherwise.
    pub fn layout(&self) -> Layout {
        let (columns, stride) = match self.settings.view {
            ViewMode::Grid => {
                let m = self.metrics();
                (m.columns, m.stride())
            }
            ViewMode::List => (1, crate::list::ROW_HEIGHT),
        };
        if self.search.query.grouping == Grouping::Flat {
            Layout::flat(self.search.len(), columns, stride)
        } else {
            Layout::build(
                &self.search.sections,
                &self.folded,
                columns,
                SECTION_HEADING,
                stride,
                SECTION_GAP,
            )
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        let id = self.selected?;
        self.search.position(id)
    }

    pub fn library(&self, id: LibraryId) -> Option<&Library> {
        self.libraries.iter().find(|l| l.id == id)
    }

    pub fn total_models(&self) -> u64 {
        self.counts.values().sum()
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let before = Seen::of(self);
        let mut task = self.handle(message);
        if before.screen == Screen::Printers && self.screen != Screen::Printers {
            task = Task::batch([task, self.leave_printers()]);
        }
        Seen::of(self).cue_changes(&before, &mut self.motion);
        // Back on the library with the drawer: the queue may have changed
        // while another screen showed.
        let drawer = if self.drawer_shown() && before.screen != Screen::Library {
            self.load_board()
        } else {
            Task::none()
        };
        self.request_thumbnails();
        let viewer = self.sync_viewer();
        let photos = self.request_photos();
        let cards = self.request_cards();
        Task::batch([task, viewer, photos, cards, drawer])
    }

    /// Loads the selected part into the 3D preview, or closes the preview
    /// when no model is open.
    fn sync_viewer(&mut self) -> Task<Message> {
        let part = match self.screen {
            Screen::Model(_) => self.current_part().map(|p| p.id),
            _ => None,
        };
        match part {
            Some(id) => self
                .viewer
                .open(self.engine.as_ref(), id)
                .map(Message::Viewer),
            None => {
                if self.viewer.part.is_some() {
                    self.viewer.close();
                }
                Task::none()
            }
        }
    }

    /// Items on screen that show a thumbnail, most important first: the
    /// open model's selected part, its other parts, then grid or list
    /// items in reading order.
    pub fn visible_thumbnails(&self) -> Vec<ThumbTarget> {
        match self.screen {
            Screen::Model(_) => match &self.model {
                Some(ModelView::Loaded { detail, part }) => {
                    let mut out: Vec<ThumbTarget> = detail
                        .parts
                        .get(*part)
                        .map(|p| ThumbTarget::Part(p.id))
                        .into_iter()
                        .collect();
                    out.extend(detail.parts.iter().map(|p| ThumbTarget::Part(p.id)));
                    out
                }
                _ => Vec::new(),
            },
            Screen::Settings | Screen::Filament | Screen::Printers | Screen::Presets => Vec::new(),
            Screen::Queue => self.queue_thumbnails(),
            Screen::Library => {
                let mut out: Vec<ThumbTarget> = self
                    .visible_items()
                    .filter_map(|i| self.search.id(i))
                    .map(ThumbTarget::Model)
                    .collect();
                if self.drawer_shown() {
                    out.extend(self.drawer_thumbnails());
                }
                out
            }
        }
    }

    /// Indexes of the results the grid or list shows now, in order.
    fn visible_items(&self) -> std::vec::IntoIter<usize> {
        let vp = self.grid_viewport();
        let pad = match self.settings.view {
            ViewMode::Grid => GRID_PAD_Y,
            ViewMode::List => 0.0,
        };
        let layout = self.layout();
        layout
            .items(layout.visible(vp.offset - pad, vp.height))
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// Starts reading the cards of results on screen (and a page each
    /// side) that weren't read for the current results yet.
    fn request_cards(&mut self) -> Task<Message> {
        if self.screen != Screen::Library {
            return Task::none();
        }
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let mut items = self.visible_items();
        let Some(first) = items.next() else {
            return Task::none();
        };
        let last = items.last().unwrap_or(first);
        let pages = self.search.want(first..last + 1);
        let scope = filters::fits_scope(&self.search.query.filter);
        Task::batch(pages.into_iter().map(|page| {
            let engine = engine.clone();
            let scope = scope.clone();
            Task::perform(
                async move {
                    let r = engine
                        .hits_for(&page.ids, scope.as_deref())
                        .await
                        .map_err(Arc::new);
                    (page, r)
                },
                |(page, r)| Message::Cards(page, r),
            )
        }))
    }

    /// Tells the engine what is on screen without a thumbnail, when that
    /// changed. Never blocks.
    fn request_thumbnails(&mut self) {
        let Some(engine) = &self.engine else {
            return;
        };
        if let Some(wanted) = self.thumbs.request_for(self.visible_thumbnails()) {
            engine.thumbnails().request_visible(wanted);
        }
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Booted(Ok(engine)) => {
                // The monitor spawns tasks, so it starts on the runtime.
                let monitor = {
                    let engine = engine.clone();
                    Task::perform(
                        async move { Arc::new(engine.start_monitor()) },
                        Message::MonitorStarted,
                    )
                };
                let preset_watch = {
                    let engine = engine.clone();
                    Task::perform(
                        async move { Arc::new(engine.start_preset_watch()) },
                        Message::PresetWatchStarted,
                    )
                };
                engine.set_presets_enabled(self.settings.presets_enabled);
                // The engine starts with measuring off.
                engine.set_background_measuring(self.settings.measure_in_background);
                self.engine = Some(engine);
                self.boot = Boot::Ready;
                let ticket = self.search.refresh();
                Task::batch([
                    monitor,
                    preset_watch,
                    self.load_libraries(),
                    self.run_search(ticket),
                    self.apply_cache_limit(),
                    self.load_lists(),
                    self.start_backups(),
                    self.start_sync(),
                    self.load_pending(),
                    // The sidebar shows how many filaments to reorder.
                    self.load_filament(),
                    // The sidebar shows how many jobs are due.
                    self.load_printers_page(),
                    // The sidebar dot shows open preset alerts.
                    self.load_presets_page(),
                    // The drawer, when it was left open.
                    if self.drawer_shown() {
                        self.load_board()
                    } else {
                        Task::none()
                    },
                ])
            }
            Message::Prints(Pr::OpenLog) if self.screen == Screen::Queue => {
                match self.board_cursor() {
                    Some(id) => self.update(crate::queue_ui::PageMsg::Log(id).into()),
                    None => Task::none(),
                }
            }
            Message::Files(crate::files::Fx::AskTrash) if self.screen == Screen::Queue => {
                match self.board_cursor() {
                    Some(id) => self.update(crate::queue_ui::PageMsg::Remove(id).into()),
                    None => Task::none(),
                }
            }
            Message::Files(f) => self.on_files(f),
            Message::Updates(u) => self.on_updates(u),
            Message::WhatsNew(w) => self.on_whats_new(w),
            Message::Shortcuts(open) => {
                self.shortcuts = open;
                Task::none()
            }
            Message::Places(m) => self.on_places(m),
            Message::Backup(b) => self.on_backup(b),
            Message::Passphrase(m) => self.on_passphrase(m),
            Message::Sync(m) => self.on_sync(m),
            Message::Ai(m) => self.on_ai(m),
            Message::Filament(m) => self.on_filament(m),
            Message::OpenFilament => self.open_filament(),
            Message::Printers(m) => self.on_printers(m),
            Message::OpenPrinters => self.open_printers(),
            Message::Presets(m) => self.on_presets(m),
            Message::OpenPresets => self.open_presets(),
            Message::OpenQueue => self.open_queue(),
            Message::Restore(r) => self.on_restore(r),
            Message::MonitorStarted(monitor) => {
                self.monitor = Some(monitor);
                Task::none()
            }
            Message::PresetWatchStarted(watch) => {
                self.preset_watch = Some(watch);
                Task::none()
            }
            Message::Booted(Err(e)) => {
                tracing::error!(error = %e, "could not open engine");
                self.boot = Boot::Failed {
                    dir: self.options.data_dir.clone(),
                    reason: BootFailure::of(&e),
                };
                Task::none()
            }
            Message::BootAction(ux) => self.on_boot_action(ux),
            Message::SetAside(Ok(old)) => {
                self.boot_note = Some(t_args(
                    "boot-set-aside-done",
                    &[("path", Arg::str(old.display().to_string()))],
                ));
                self.reopen()
            }
            Message::SetAside(Err(e)) => {
                tracing::error!(error = %e, "could not set the database aside");
                self.boot = Boot::Failed {
                    dir: self.options.data_dir.clone(),
                    reason: BootFailure::of(&e),
                };
                Task::none()
            }
            Message::Libraries(Ok((libraries, counts))) => {
                // Check reachability once for libraries seen for the first time.
                let checks: Vec<_> = libraries
                    .iter()
                    .filter(|l| self.library(l.id).is_none())
                    .map(|l| self.check_status(l.id, false))
                    .collect();
                let skips: Vec<_> = libraries
                    .iter()
                    .filter(|l| self.library(l.id).is_none())
                    .map(|l| self.load_skips(l.id))
                    .collect();
                let checks: Vec<_> = checks.into_iter().chain(skips).collect();
                self.libraries = libraries;
                self.sync_picked();
                self.counts = counts;
                self.offline
                    .retain(|id, _| self.libraries.iter().any(|l| l.id == *id));
                if let Scope::Library(scope) = self.search.query.scope
                    && self.library(scope).is_none()
                {
                    return Task::batch([self.set_scope(Scope::All), Task::batch(checks)]);
                }
                Task::batch(checks)
            }
            // A newer query started: drop these before any other work.
            Message::Results(ticket, _) if !self.search.is_current(&ticket) => Task::none(),
            // The library list says nothing about a queued model's place:
            // a quick add's toast keeps waiting for the results.
            Message::Libraries(Err(e)) => {
                self.show_error(&e);
                Task::none()
            }
            Message::Results(_, Err(e)) => {
                self.show_error(&e);
                self.search.loading = false;
                // A quick add's toast waited for these results: the add
                // happened, so it shows without the place.
                self.queue_toast_without_place()
            }
            Message::Engine(event) => self.on_engine_event(event),
            Message::EventsLagged(n) => {
                tracing::debug!(n, "UI lagged behind engine events; refreshing everything");
                // A lost ScanFinished would leave its progress line up for
                // good: keep only the scans still running (#222).
                if let Some(engine) = &self.engine {
                    let running = engine.scanning_libraries();
                    self.scans.retain(|id, _| running.contains(id));
                }
                self.changes.everything = true;
                Task::batch([self.arm_changes(), self.backup_events_lost()])
            }
            Message::ChangesSettled => self.refresh_changes(),
            Message::QuerySort(sort) => {
                let grouping = grouping_for(&self.settings, &self.search.query.scope, sort);
                match self.search.update(|q| {
                    q.sort = sort;
                    q.grouping = grouping;
                }) {
                    Some(ticket) => self.run_search(ticket),
                    None => Task::none(),
                }
            }
            Message::ToggleSection(key) => {
                let folding = !self.folded.contains(&key);
                self.motion
                    .section_toggled(key.clone(), folding, std::time::Instant::now());
                if !self.folded.remove(&key) {
                    let selected_there = self.selected_index().is_some_and(|i| {
                        self.search
                            .sections
                            .iter()
                            .any(|s| s.key == key && (s.start..s.start + s.len).contains(&i))
                    });
                    if selected_there {
                        self.set_selected(None);
                    }
                    self.folded.insert(key);
                }
                Task::none()
            }
            Message::Org(msg) => self.handle_org(msg),
            Message::Prints(msg) => self.handle_prints(msg),
            Message::Queue(msg) => self.on_queue(msg),
            Message::SaveShortcut => {
                if self.prints.form.is_some() {
                    self.update(Message::Prints(Pr::Save))
                } else if self.prints.note_for.is_some() {
                    self.update(Message::Prints(Pr::CommitNote))
                } else {
                    self.update(Message::Org(Org::SaveNotes))
                }
            }
            Message::SearchChanged(text) => match self.search.update(|q| q.text = text) {
                Some(ticket) => self.debounce_search(ticket),
                None => Task::none(),
            },
            // A deliberate clear: no typing to wait out.
            Message::ClearSearch => match self.search.update(|q| q.text.clear()) {
                Some(ticket) => self.run_search(ticket),
                None => Task::none(),
            },
            Message::SearchSettled(generation) => match self.search.settle(generation) {
                Some(ticket) => self.run_search(ticket),
                None => Task::none(),
            },
            Message::Results(ticket, Ok(found)) => {
                if !self.search.loaded {
                    tracing::info!(
                        ms = self.started.elapsed().as_millis(),
                        models = found.refs.refs.len(),
                        "library browsable"
                    );
                }
                if self.search.accept(&ticket, found) {
                    if self.selected_index().is_none() {
                        self.selected = None;
                    }
                    self.sync_picked();
                    let counted = if self.unmeasured_for.as_ref() == Some(&self.search.query) {
                        // Same query again: the debounced count.
                        let plan = self.count_gate.request(std::time::Instant::now());
                        self.plan_count(plan)
                    } else {
                        self.load_unmeasured()
                    };
                    return Task::batch([self.queue_results(), counted]);
                }
                Task::none()
            }
            Message::Unmeasured(query, generation, n) => {
                if !self.count_gate.is_current(generation) || query != self.search.query {
                    return Task::none();
                }
                let changed = self.unmeasured_for.as_ref() == Some(&query)
                    && n != self.unmeasured_here
                    && !query.filter.fits_on.is_empty();
                self.unmeasured_here = n;
                self.unmeasured_for = Some(query);
                if changed {
                    // Newly measured models may fit now: read the results
                    // again (at most as often as the count runs).
                    let ticket = self.search.refresh();
                    return self.run_search(ticket);
                }
                Task::none()
            }
            Message::UnmeasuredDue => {
                self.count_gate.due();
                self.load_unmeasured()
            }
            Message::Cards(page, Ok(cards)) => {
                self.search.accept_cards(page.generation, page.page, cards);
                Task::none()
            }
            Message::Cards(page, Err(e)) => {
                // Placeholders stay; the page is read again when next on
                // screen.
                tracing::warn!(error = %e, page = page.page, "reading cards failed");
                self.search.cards_failed(page.generation, page.page);
                Task::none()
            }
            Message::SelectScope(scope) => {
                self.screen = Screen::Library;
                self.model = None;
                self.org.cancel_edits();
                self.prints.reset();
                self.set_scope(scope)
            }
            Message::PickLibrary => Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title(t("sidebar-add-library"))
                        .pick_folder()
                        .await
                        .map(|h| h.path().to_path_buf())
                },
                Message::LibraryPicked,
            ),
            Message::LibraryPicked(None) => Task::none(),
            Message::LibraryPicked(Some(path)) => {
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                Task::perform(
                    async move { engine.add_library(&path, None).await.map_err(Arc::new) },
                    Message::LibraryAdded,
                )
            }
            Message::LibraryAdded(Ok(lib)) => {
                self.error = None;
                let id = lib.id;
                if self.library(id).is_none() {
                    self.libraries.push(lib);
                    self.sync_picked();
                }
                self.scans.insert(id, scan_starting());
                self.first_scans.insert(id);
                self.start_scan(id)
            }
            Message::LibraryAdded(Err(e)) => {
                self.show_error(&e);
                Task::none()
            }
            Message::ScanDone(id, result) => {
                self.scans.remove(&id);
                let first = self.first_scans.remove(&id);
                match result {
                    Ok(summary) => {
                        tracing::info!(?summary, "scan finished");
                        let skips = self.load_skips(id);
                        if summary.partial {
                            return skips;
                        }
                        let Some(name) = self.library(id).map(|l| l.display_name.clone()) else {
                            return skips;
                        };
                        Task::batch([
                            skips,
                            self.show_info(scan_summary_text(&name, &summary, first)),
                        ])
                    }
                    Err(e) if matches!(*e, CoreError::Cancelled) => Task::none(),
                    Err(e) if matches!(*e, CoreError::LibraryOffline(_)) => {
                        self.mark_offline(id);
                        Task::none()
                    }
                    Err(e) => {
                        self.show_error(&e);
                        Task::none()
                    }
                }
            }
            Message::Rescan => {
                let ids: Vec<LibraryId> = match self.search.query.scope {
                    Scope::Library(id) | Scope::Folder(id, _) => vec![id],
                    _ => self.libraries.iter().map(|l| l.id).collect(),
                };
                let tasks: Vec<_> = ids
                    .into_iter()
                    .filter(|id| !self.scans.contains_key(id))
                    .map(|id| self.check_status(id, true))
                    .collect();
                Task::batch(tasks)
            }
            Message::Scrolled(viewport) => {
                self.viewport = Some(viewport);
                Task::none()
            }
            Message::WindowResized(size) => {
                self.window = size;
                self.query_maximized()
            }
            Message::Window(wx) => self.on_window(wx),
            Message::Select(id) => {
                self.motion.pressed(id, std::time::Instant::now());
                self.card_press(id);
                self.set_selected(Some(id));
                // With the drawer open, the press may become a drag.
                self.card_pressed(id);
                Task::none()
            }
            Message::Released(id) => {
                if self.files.press.take() == Some(id) {
                    return self.update(Message::OpenModel(id));
                }
                Task::none()
            }
            Message::Hover(id) => {
                // Off the card with the button down: not a click any more.
                if self.files.press != id {
                    self.files.press = None;
                }
                self.motion
                    .hover_changed(self.hovered, id, std::time::Instant::now());
                self.hovered = id;
                Task::none()
            }
            Message::Nav(mv) if matches!(self.screen, Screen::Model(_)) => {
                self.step_part(mv);
                Task::none()
            }
            Message::Nav(mv) if self.screen == Screen::Queue => self.board_nav(mv),
            Message::Nav(mv) if self.screen == Screen::Presets => {
                let step = match mv {
                    Move::Up | Move::Left => -1,
                    Move::Down | Move::Right => 1,
                    Move::Home => isize::MIN / 2,
                    Move::End => isize::MAX / 2,
                };
                match self.presets.step(step) {
                    Some(id) => self.on_presets(crate::presets_ui::Pm::Select(id)),
                    None => Task::none(),
                }
            }
            Message::OpenSelected if self.screen == Screen::Presets => {
                match self.presets.open.or_else(|| self.presets.step(0)) {
                    Some(id) => self.on_presets(crate::presets_ui::Pm::Select(id)),
                    None => Task::none(),
                }
            }
            Message::Nav(_)
                if matches!(
                    self.screen,
                    Screen::Settings | Screen::Filament | Screen::Printers
                ) =>
            {
                Task::none()
            }
            // The queue page's keys act on its cursor row.
            Message::OpenSelected if self.screen == Screen::Queue => match self.board_cursor() {
                Some(id) => self.update(crate::queue_ui::PageMsg::Open(id).into()),
                None => Task::none(),
            },
            Message::Nav(mv) => self.navigate(mv),
            Message::FocusMove(forward) => {
                if forward {
                    operation::focus_next()
                } else {
                    operation::focus_previous()
                }
            }
            Message::FocusSearch => Task::batch([
                operation::focus(search_id()),
                operation::select_all(search_id()),
            ]),
            Message::Escape if self.queue.popover.is_some() => {
                // The "After…" list first, then the popover.
                match &mut self.queue.popover {
                    Some(p) if p.after_open => p.after_open = false,
                    _ => self.queue.popover = None,
                }
                Task::none()
            }
            Message::Escape if self.sync.popover => {
                self.sync.popover = false;
                Task::none()
            }
            Message::Escape if self.shortcuts => self.update(Message::Shortcuts(false)),
            Message::Escape if self.whats_new.is_some() => {
                self.update(Message::WhatsNew(crate::whats_new::Wx::Close))
            }
            Message::Escape
                if self.files.dialog.is_some()
                    || self.files.open_menu
                    || self.files.sliced_menu.is_some()
                    || self.files.material_menu
                    || self.files.tag_menu
                    || self.files.collection_menu =>
            {
                self.update(Message::Files(crate::files::Fx::Cancel))
            }
            Message::Escape if !self.files.picked.is_empty() && self.screen == Screen::Library => {
                self.update(Message::Files(crate::files::Fx::ClearSelection))
            }
            Message::Escape if self.prints.open() => {
                if self.prints.form.is_some() {
                    return self.close_log_form();
                } else {
                    self.prints.confirm_delete = None;
                    self.prints.note_for = None;
                }
                Task::none()
            }
            Message::Escape if self.org.editing() => self.update(Message::Org(Org::Cancel)),
            Message::Escape if self.org.notice.is_some() && self.screen == Screen::Library => {
                self.org.notice = None;
                Task::none()
            }
            Message::Escape if self.renaming.is_some() => self.update(Message::CancelRename),
            Message::Escape if self.confirm_remove.is_some() => self.update(Message::CancelRemove),
            Message::Escape
                if self.screen == Screen::Printers
                    && (self.printers.panel.is_some() || self.printers.open.is_some()) =>
            {
                match &mut self.printers.panel {
                    // The Model menu closes before the form.
                    Some(crate::printers_ui::Panel::Add(f)) if f.menu => f.close_menu(),
                    Some(_) => self.printers.panel = None,
                    None => self.printers.open = None,
                }
                Task::none()
            }
            Message::Escape
                if self.screen == Screen::Filament
                    && (self.filament.panel.is_some() || self.filament.selected.is_some()) =>
            {
                if self.filament.panel.take().is_none() {
                    self.filament.selected = None;
                }
                Task::none()
            }
            Message::Escape
                if self.screen == Screen::Queue
                    && (self.queue.board.time_menu || self.queue.board.drag.is_some()) =>
            {
                self.queue.board.time_menu = false;
                self.queue.board.drag = None;
                Task::none()
            }
            Message::Escape if self.screen == Screen::Presets && self.presets.open.is_some() => {
                self.on_presets(crate::presets_ui::Pm::Close)
            }
            Message::Escape if self.screen != Screen::Library => self.update(Message::Back),
            Message::Escape if self.filter_menu => {
                self.filter_menu = false;
                Task::none()
            }
            Message::Escape if self.cancel_card_drag() => Task::none(),
            Message::Escape => {
                if self.search.query.text.is_empty() {
                    self.set_selected(None);
                    Task::none()
                } else {
                    self.update(Message::ClearSearch)
                }
            }
            Message::SystemMode(mode) => {
                let mode = match mode {
                    iced::theme::Mode::Dark => Mode::Dark,
                    iced::theme::Mode::Light | iced::theme::Mode::None => Mode::Light,
                };
                self.fade_palette(|app| app.system_mode = mode);
                Task::none()
            }
            Message::Frame(now) => {
                self.motion.now = now;
                Task::none()
            }
            Message::DismissError => {
                self.error = None;
                Task::none()
            }
            Message::ShowSection(section) => {
                self.settings_section = section;
                match section {
                    SettingsSection::Storage => self.measure_cache(),
                    SettingsSection::Backup => self.load_backup(),
                    SettingsSection::Ai => self.load_ai(),
                    SettingsSection::Presets => {
                        self.presets.pending_folder = None;
                        self.presets.settings_error = None;
                        self.on_presets(crate::presets_ui::Pm::LoadSettings)
                    }
                    _ => Task::none(),
                }
            }
            Message::CacheUsage(bytes) => {
                self.cache_usage = Some(bytes);
                Task::none()
            }
            Message::ClearCache => {
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                self.clearing_cache = true;
                Task::perform(
                    async move { engine.thumbnails().clear_cache().await.map_err(Arc::new) },
                    Message::CacheCleared,
                )
            }
            Message::CacheCleared(result) => {
                self.clearing_cache = false;
                if let Err(e) = result {
                    tracing::warn!(error = %e, "could not clear the thumbnail cache");
                    self.error = Some(t("error-cache-clear"));
                }
                // Thumbnails are rendered again as they come on screen.
                self.thumbs.clear();
                self.measure_cache()
            }
            Message::Skips(id, list) => {
                if list.0 == 0 {
                    self.skips.remove(&id);
                    if self.skips_open == Some(id) {
                        self.skips_open = None;
                    }
                } else if self.library(id).is_some() {
                    self.skips.insert(id, *list);
                }
                Task::none()
            }
            Message::ToggleSkips(id) => {
                self.skips_open = (self.skips_open != Some(id)).then_some(id);
                Task::none()
            }
            Message::AskRemove(id) => {
                self.confirm_remove = Some(id);
                Task::none()
            }
            Message::CancelRemove => {
                self.confirm_remove = None;
                Task::none()
            }
            Message::ConfirmRemove(id) => {
                // Only the library whose confirmation is showing.
                if self.confirm_remove.take() != Some(id) {
                    return Task::none();
                }
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                Task::perform(
                    async move { engine.remove_library(id).await.map_err(Arc::new) },
                    Message::LibraryChanged,
                )
            }
            Message::StartRename(id) => {
                let name = self
                    .library(id)
                    .map(|l| l.display_name.clone())
                    .unwrap_or_default();
                self.renaming = Some((id, name));
                Task::batch([
                    operation::focus(rename_id()),
                    operation::select_all(rename_id()),
                ])
            }
            Message::RenameInput(name) => {
                if let Some((_, current)) = &mut self.renaming {
                    *current = name;
                }
                Task::none()
            }
            Message::CancelRename => {
                self.renaming = None;
                Task::none()
            }
            Message::CommitRename => {
                let Some((id, name)) = self.renaming.take() else {
                    return Task::none();
                };
                if name.trim().is_empty()
                    || self.library(id).map(|l| l.display_name.as_str()) == Some(name.trim())
                {
                    return Task::none();
                }
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        engine
                            .rename_library(id, &name)
                            .await
                            .map(|_| ())
                            .map_err(Arc::new)
                    },
                    Message::LibraryChanged,
                )
            }
            Message::LibraryChanged(Ok(())) => Task::none(),
            Message::LibraryChanged(Err(e)) => {
                self.show_error(&e);
                Task::none()
            }
            Message::RescanLibrary(id) => {
                if self.scans.contains_key(&id) {
                    return Task::none();
                }
                self.check_status(id, true)
            }
            Message::Status(id, Ok(LibraryStatus::Offline), _) => {
                self.mark_offline(id);
                Task::none()
            }
            Message::Status(id, Ok(LibraryStatus::Online), scan) => {
                self.offline.remove(&id);
                if scan && let std::collections::hash_map::Entry::Vacant(e) = self.scans.entry(id) {
                    e.insert(scan_starting());
                    return self.start_scan(id);
                }
                Task::none()
            }
            Message::Status(_, Err(e), _) => {
                self.show_error(&e);
                Task::none()
            }
            Message::ToggleFilterMenu => {
                self.filter_menu = !self.filter_menu;
                Task::none()
            }
            Message::ClearChips => {
                self.chips.clear();
                let filter = filters::to_filter(&[], &[]);
                match self.search.update(|q| q.filter = filter) {
                    Some(ticket) => self.run_search(ticket),
                    None => Task::none(),
                }
            }
            Message::ToggleChip(chip) => {
                filters::toggle(&mut self.chips, chip);
                if self.chips.contains(&chip) {
                    self.motion.chip_added(chip, std::time::Instant::now());
                }
                let filter = filters::to_filter(&self.chips, &self.fit_printers());
                match self.search.update(|q| q.filter = filter) {
                    Some(ticket) => self.run_search(ticket),
                    None => Task::none(),
                }
            }
            Message::OpenSelected if self.files.dialog.is_some() => {
                self.update(Message::Files(crate::files::Fx::Confirm))
            }
            // Enter opens only a single selection.
            Message::OpenSelected if self.files.picked.len() > 1 => Task::none(),
            Message::OpenSelected => match (self.screen, self.selected) {
                (Screen::Library, Some(id)) => self.update(Message::OpenModel(id)),
                _ => Task::none(),
            },
            Message::OpenModel(id) => {
                self.selected = Some(id);
                self.screen = Screen::Model(id);
                self.model = Some(ModelView::Loading(id));
                self.org.cancel_edits();
                self.prints.reset();
                if self.org.data.as_ref().is_some_and(|(m, _)| *m != id) {
                    self.org.data = None;
                    self.org.notes_md.clear();
                }
                if self.restore.model.model != Some(id) {
                    self.restore.model = crate::restore_ui::ModelRestore::default();
                }
                Task::batch([
                    self.load_model(id),
                    self.load_data(id),
                    self.load_page_entry(id),
                ])
            }
            Message::ModelLoaded(id, result) => {
                // A load for a model that is no longer on screen is stale.
                if self.model.as_ref().map(ModelView::id) != Some(id) {
                    return Task::none();
                }
                let part = match &self.model {
                    Some(ModelView::Loaded { part, .. }) => *part,
                    _ => 0,
                };
                self.model = Some(match result {
                    Ok(Some(detail)) => {
                        let part = part.min(detail.parts.len().saturating_sub(1));
                        ModelView::Loaded { detail, part }
                    }
                    Ok(None) => {
                        // Gone: keep the notice, drop the selection.
                        self.forget_selection(id);
                        ModelView::Missing(id)
                    }
                    Err(e) => {
                        self.show_error(&e);
                        ModelView::Missing(id)
                    }
                });
                Task::none()
            }
            Message::SelectPart(index) => {
                if let Some(ModelView::Loaded { detail, part }) = &mut self.model
                    && index < detail.parts.len()
                {
                    self.motion
                        .part_changed(*part, index, std::time::Instant::now());
                    *part = index;
                }
                Task::none()
            }
            Message::OpenPart if matches!(self.screen, Screen::Model(_)) => self.open_part(),
            Message::OpenPart => Task::none(),
            Message::OpenUrl(url) => {
                if url.starts_with("https://") || url.starts_with("http://") {
                    launch(move || opener::open_browser(url))
                } else {
                    Task::none()
                }
            }
            Message::OpenFile(path) => launch(move || opener::open(&path)),
            Message::ShowInFolder(path) => launch(move || opener::reveal(&path)),
            Message::ShowWhereItWas(path) => launch(move || opener::open(nearest_existing(&path))),
            Message::Launched(Ok(())) => Task::none(),
            Message::Launched(Err(e)) => {
                tracing::warn!(error = %e, "could not hand the file to the OS");
                self.error = Some(t("error-launch"));
                Task::none()
            }
            Message::CrashNotice(ux) => match ux {
                CrashUx::Show => match self.crash.as_ref().map(|c| c.path.clone()) {
                    Some(path) => launch(move || opener::reveal(&path)),
                    None => Task::none(),
                },
                CrashUx::Report => {
                    self.screen = Screen::Settings;
                    self.settings_section = SettingsSection::About;
                    Task::none()
                }
                CrashUx::Dismiss => {
                    let log_dir = diagnostics::log_dir(&self.options.data_dir);
                    if let Err(e) = diagnostics::mark_crashes_seen(&log_dir) {
                        tracing::warn!(error = %e, "could not remember the crash was seen");
                    }
                    self.crash = None;
                    Task::none()
                }
            },
            Message::DismissBootNote => {
                self.boot_note = None;
                Task::none()
            }
            Message::DismissTaskStopped(task) => {
                self.stopped.retain(|t| *t != task);
                Task::none()
            }
            Message::DismissDiskFull => {
                self.disk_full = None;
                Task::none()
            }
            Message::Report(ux) => self.on_report(ux),
            Message::OpenSettings => {
                self.screen = Screen::Settings;
                Task::none()
            }
            Message::MouseBack => match &self.search.query.scope {
                _ if self.screen != Screen::Library => self.update(Message::Escape),
                Scope::Folder(lib, path) => {
                    let up = match path.rsplit_once('/') {
                        Some((parent, _)) => Scope::Folder(*lib, parent.to_owned()),
                        None => Scope::Library(*lib),
                    };
                    self.update(Message::SelectScope(up))
                }
                _ => Task::none(),
            },
            Message::Back => {
                // A log started from the queue goes back to it.
                let to = self
                    .prints
                    .return_to
                    .take()
                    .or(self.prints.back_to.take())
                    .unwrap_or(Screen::Library);
                self.leave_model(to)
            }
            Message::SettingsChanged(settings) => {
                let mut old = self.settings;
                self.fade_palette(|app| old = std::mem::replace(&mut app.settings, settings));
                self.motion.reduce = settings.reduce_motion;
                if old.presets_enabled != settings.presets_enabled
                    && let Some(engine) = &self.engine
                {
                    engine.set_presets_enabled(settings.presets_enabled);
                }
                if old.measure_in_background != settings.measure_in_background
                    && let Some(engine) = &self.engine
                {
                    engine.set_background_measuring(settings.measure_in_background);
                    if !settings.measure_in_background {
                        self.measuring_left = 0;
                    }
                }
                if old.view != settings.view {
                    // The other layout starts at the top.
                    self.viewport = None;
                }
                let search = if old.sort == settings.sort
                    && old.group_by_folder == settings.group_by_folder
                {
                    Task::none()
                } else {
                    let grouping =
                        grouping_for(&settings, &self.search.query.scope, self.search.query.sort);
                    let in_collection_order = self.search.query.sort == SortOrder::Collection;
                    match self.search.update(|q| {
                        if !in_collection_order {
                            q.sort = settings.sort;
                        }
                        q.grouping = grouping;
                    }) {
                        Some(ticket) => {
                            // A new order or sections: start at the top.
                            self.viewport =
                                self.viewport.map(|v| GridViewport { offset: 0.0, ..v });
                            let scroll = operation::snap_to(grid_id(), RelativeOffset::START);
                            Task::batch([self.run_search(ticket), scroll])
                        }
                        None => Task::none(),
                    }
                };
                let title_bar = if old.own_title_bar == settings.own_title_bar {
                    Task::none()
                } else {
                    self.switch_title_bar()
                };
                let cache = if old.cache_mb == settings.cache_mb {
                    Task::none()
                } else {
                    self.apply_cache_limit()
                };
                Task::batch([search, cache, title_bar, self.save_settings()])
            }
            Message::Viewer(msg) => {
                // The GPU viewer glides: a model that just loaded turns into
                // place, Reset swings back. The CPU picture (no GPU) would
                // have to render every step, so it doesn't.
                let now = std::time::Instant::now();
                let before = self.viewer.view;
                let was_ready = matches!(self.viewer.load, viewer::Load::Ready(_));
                let kind = match &msg {
                    viewer::Msg::Reset => Some(true),
                    viewer::Msg::Orbit(..) | viewer::Msg::Pan(..) | viewer::Msg::Zoom(_) => {
                        Some(false)
                    }
                    _ => None,
                };
                let task = self
                    .viewer
                    .update(self.engine.as_ref(), msg)
                    .map(Message::Viewer);
                // A first load, not the full-detail swap of the same part.
                let ready = matches!(
                    &self.viewer.load,
                    viewer::Load::Ready(l) if l.detail == printdex_core::Detail::Preview
                );
                if self.viewer.software || kind == Some(false) {
                    self.motion.camera_stop();
                } else if kind == Some(true) {
                    self.motion.camera_glide(before, now);
                } else if ready && !was_ready && !self.viewer.touched {
                    self.motion.camera_settle(self.viewer.view, now);
                }
                task
            }
            Message::SettingsSaved(Ok(())) => Task::none(),
            Message::SettingsSaved(Err(e)) => {
                tracing::warn!(error = %e, "could not save settings");
                self.error = Some(t("error-settings-save"));
                Task::none()
            }
        }
    }

    fn mark_offline(&mut self, id: LibraryId) {
        self.offline
            .entry(id)
            .or_insert_with(|| jiff::ZonedDateTime::now().strftime("%H:%M").to_string());
    }

    fn check_status(&self, id: LibraryId, scan: bool) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { engine.library_status(id).await.map_err(Arc::new) },
            move |r| Message::Status(id, r, scan),
        )
    }

    /// The part selected in the model view.
    /// Absolute path of the open model's current part.
    pub fn current_part_path(&self) -> Option<PathBuf> {
        let rel = self.current_part()?.rel_path.clone();
        self.model_path(&rel)
    }

    pub fn current_part(&self) -> Option<&PartInfo> {
        match &self.model {
            Some(ModelView::Loaded { detail, part }) => detail.parts.get(*part),
            _ => None,
        }
    }

    /// Absolute path of a file of the open model (`rel` is library-relative).
    pub fn model_path(&self, rel: &str) -> Option<PathBuf> {
        let Some(ModelView::Loaded { detail, .. }) = &self.model else {
            return None;
        };
        let lib = self.library(detail.library_id)?;
        Some(rel.split('/').fold(lib.path.clone(), |p, seg| p.join(seg)))
    }

    fn step_part(&mut self, mv: Move) {
        if let Some(ModelView::Loaded { detail, part }) = &mut self.model {
            let n = detail.parts.len();
            if n == 0 {
                return;
            }
            let next = match mv {
                Move::Left => part.saturating_sub(1),
                Move::Right => (*part + 1).min(n - 1),
                Move::Home => 0,
                Move::End => n - 1,
                Move::Up | Move::Down => *part,
            };
            self.motion
                .part_changed(*part, next, std::time::Instant::now());
            *part = next;
        }
    }

    /// Schedules the refresh for gathered model changes, unless one is
    /// already scheduled.
    fn arm_changes(&mut self) -> Task<Message> {
        if self.changes.armed {
            return Task::none();
        }
        self.changes.armed = true;
        // The timer starts when the task first runs (it needs the runtime).
        Task::perform(async { tokio::time::sleep(CHANGE_WINDOW).await }, |()| {
            Message::ChangesSettled
        })
    }

    /// Shows the model changes gathered in [`CHANGE_WINDOW`] at once: one
    /// search (tags and recipes change what cards show and what matches),
    /// one list load (tag counts, smart filters), previews asked again
    /// (material), and the open model's data reloaded if it changed. After
    /// lost events, everything is refreshed.
    fn refresh_changes(&mut self) -> Task<Message> {
        let PendingChanges {
            ids, everything, ..
        } = std::mem::take(&mut self.changes);
        if ids.is_empty() && !everything {
            return Task::none();
        }
        let ticket = self.search.refresh();
        let mut targets: Vec<ThumbTarget> = ids.iter().map(|&id| ThumbTarget::Model(id)).collect();
        if everything {
            self.thumbs.refresh_all();
        }
        let mut tasks = vec![self.run_search(ticket), self.load_lists()];
        let open = self.model.as_ref().map(ModelView::id);
        let reloaded = open.filter(|id| everything || ids.contains(id));
        if let Some(id) = reloaded {
            // The preview material may have changed.
            targets.push(ThumbTarget::Model(id));
            if let Some(ModelView::Loaded { detail, .. }) = &self.model {
                targets.extend(detail.parts.iter().map(|p| ThumbTarget::Part(p.id)));
            }
            tasks.push(self.load_data(id));
            if everything {
                tasks.push(self.load_model(id));
            }
        }
        if everything {
            tasks.push(self.load_libraries());
        }
        self.thumbs.refresh(targets);
        #[cfg(test)]
        self.change_refreshes.push(ChangeRefresh {
            models: ids.len(),
            reloaded,
            everything,
        });
        Task::batch(tasks)
    }

    /// Leaves the model view for `to`.
    pub(crate) fn leave_model(&mut self, to: Screen) -> Task<Message> {
        self.screen = to;
        self.model = None;
        self.org.cancel_edits();
        self.prints.reset();
        self.queue.popover = None;
        // The queue page reads itself again when it comes back, with its
        // table rebuilt at the top.
        if to == Screen::Queue {
            self.queue.board.scroll = (0.0, 0.0);
            return self.load_board();
        }
        Task::none()
    }

    pub(crate) fn load_model(&self, id: ModelId) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { engine.model(id).await.map_err(Arc::new) },
            move |r| Message::ModelLoaded(id, r),
        )
    }

    /// Hands the cache limit to the engine, which trims the cache to it,
    /// then measures the cache.
    fn apply_cache_limit(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let limit = self.settings.cache_bytes();
        Task::perform(
            async move {
                let thumbs = engine.thumbnails();
                thumbs.set_cache_limit(limit).await;
                thumbs.cache_usage().await
            },
            Message::CacheUsage,
        )
    }

    fn measure_cache(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { engine.thumbnails().cache_usage().await },
            Message::CacheUsage,
        )
    }

    /// Writes the settings file off the UI thread.
    pub(crate) fn save_settings(&self) -> Task<Message> {
        if self.settings_kept {
            tracing::warn!("settings.toml is kept (unreadable, or restored); not saving settings");
            return Task::none();
        }
        let Some(dir) = self.options.config_dir.clone() else {
            return Task::none();
        };
        let settings = self.settings;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || settings.save(&dir))
                    .await
                    .unwrap_or_else(|e| Err(std::io::Error::other(e)))
                    .map_err(Arc::new)
            },
            Message::SettingsSaved,
        )
    }

    /// The printers that count for fit (kept on the Printers page).
    pub fn fit_printers(&self) -> Vec<printdex_core::maintenance::Printer> {
        self.printers
            .page
            .printers
            .iter()
            .map(|v| v.printer.clone())
            .collect()
    }

    /// With a "Fits on" chip, counts the models of the results that still
    /// wait to be measured; without one there is nothing to count.
    fn load_unmeasured(&mut self) -> Task<Message> {
        let query = self.search.query.clone();
        if query.filter.fits_on.is_empty() {
            self.unmeasured_here = 0;
            self.unmeasured_for = None;
            return Task::none();
        }
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let generation = self.count_gate.start(std::time::Instant::now());
        Task::perform(
            async move {
                let n = engine
                    .unmeasured_in(&query.scope, &query.text, &query.filter)
                    .await
                    .unwrap_or(0);
                (query, n)
            },
            move |(query, n)| Message::Unmeasured(query, generation, n),
        )
    }

    /// Acts on a [`crate::filters::CountPlan`].
    fn plan_count(&mut self, plan: crate::filters::CountPlan) -> Task<Message> {
        use crate::filters::CountPlan;
        match plan {
            CountPlan::Skip | CountPlan::Queued => Task::none(),
            CountPlan::Now => self.load_unmeasured(),
            CountPlan::Later(wait) => {
                Task::perform(tokio::time::sleep(wait), |()| Message::UnmeasuredDue)
            }
        }
    }

    fn on_engine_event(&mut self, event: EngineEvent) -> Task<Message> {
        match event {
            EngineEvent::LibraryAdded(_) => Task::none(),
            EngineEvent::LibraryRenamed(lib) => {
                if let Some(l) = self.libraries.iter_mut().find(|l| l.id == lib.id) {
                    *l = lib;
                }
                self.sync_picked();
                let ticket = self.search.refresh();
                Task::batch([self.load_libraries(), self.run_search(ticket)])
            }
            EngineEvent::LibraryRemoved(id) => {
                // A model of that library is gone with it: leave its view
                // rather than show it as missing (#165).
                let open_there = matches!(
                    &self.model,
                    Some(ModelView::Loaded { detail, .. }) if detail.library_id == id
                );
                if open_there && matches!(self.screen, Screen::Model(_)) {
                    let _ = self.update(Message::Back);
                }
                self.libraries.retain(|l| l.id != id);
                self.sync_picked();
                self.counts.remove(&id);
                self.skips.remove(&id);
                if self.skips_open == Some(id) {
                    self.skips_open = None;
                }
                let selected_there = self
                    .selected_index()
                    .and_then(|i| self.search.refs().get(i));
                if selected_there.is_some_and(|r| r.library_id == id) {
                    self.set_selected(None);
                }
                let ticket = self.search.refresh();
                Task::batch([self.load_libraries(), self.run_search(ticket)])
            }
            EngineEvent::Measured { models, left } => {
                self.measuring_left = if self.settings.measure_in_background {
                    left
                } else {
                    0
                };
                // Their sizes are new: cards on screen are read again.
                self.search.drop_cards(&models);
                self.ai.forget_checks(&models);
                let plan = self.count_gate.on_measured(
                    std::time::Instant::now(),
                    models.is_empty(),
                    !self.search.query.filter.fits_on.is_empty(),
                );
                Task::batch([self.request_cards(), self.plan_count(plan)])
            }
            EngineEvent::ScanStarted { library } => {
                self.scans.insert(library, scan_starting());
                Task::none()
            }
            EngineEvent::ScanProgress {
                library,
                phase,
                done,
                total,
            } => {
                // The bar glides between progress reports instead of
                // jumping in steps.
                let ratio = |s: &ScanState| {
                    if s.total == 0 {
                        0.0
                    } else {
                        s.done as f64 / s.total as f64
                    }
                };
                let new = ScanState { phase, done, total };
                if let Some(old) = self.scans.get(&library)
                    && old.total == total
                    && ratio(old) < ratio(&new)
                {
                    self.motion.value_changed(
                        crate::motion::value_key("scan", library),
                        ratio(old),
                        std::time::Instant::now(),
                    );
                }
                self.scans.insert(library, new);
                Task::none()
            }
            EngineEvent::ScanFinished { library, summary } => {
                self.scans.remove(&library);
                if summary.fingerprinted > 0 {
                    // Files changed: Model check findings may be stale.
                    self.ai.checks.clear();
                }
                if summary.fingerprinted > 0 {
                    // New or changed files: their thumbnails are new.
                    self.thumbs.clear();
                }
                let ticket = self.search.refresh();
                let model = match &self.model {
                    Some(m) => Task::batch([self.load_model(m.id()), self.load_data(m.id())]),
                    None => Task::none(),
                };
                Task::batch([
                    self.load_libraries(),
                    self.run_search(ticket),
                    model,
                    self.load_lists(),
                    // A watcher rescan may have fixed or found skipped paths.
                    self.load_skips(library),
                ])
            }
            EngineEvent::ModelDataChanged(id) => {
                // A bulk edit sends one per model: gather them.
                self.changes.ids.insert(id);
                self.arm_changes()
            }
            EngineEvent::FileOpDone(op) => {
                let toast = self.file_op_done(op);
                // Names and paths changed: reload what shows them.
                let ticket = self.search.refresh();
                let model = match &self.model {
                    Some(m) => Task::batch([self.load_model(m.id()), self.load_data(m.id())]),
                    None => Task::none(),
                };
                Task::batch([
                    toast,
                    self.load_libraries(),
                    self.run_search(ticket),
                    model,
                    self.load_lists(),
                ])
            }
            EngineEvent::LibraryOffline(id) => {
                self.mark_offline(id);
                Task::none()
            }
            EngineEvent::LibraryOnline(id) => {
                self.offline.remove(&id);
                Task::none()
            }
            EngineEvent::ModelForgotten(id) => {
                if self.model.as_ref().map(ModelView::id) == Some(id) {
                    self.model = None;
                    self.org.cancel_edits();
                    self.prints.reset();
                }
                if self.selected == Some(id) {
                    self.selected = None;
                }
                let ticket = self.search.refresh();
                // Its entry went with it.
                let board = if self.screen == Screen::Queue || self.drawer_shown() {
                    self.load_board()
                } else {
                    Task::none()
                };
                Task::batch([
                    self.load_libraries(),
                    self.run_search(ticket),
                    self.load_lists(),
                    board,
                ])
            }
            EngineEvent::OrganizeChanged => {
                let ticket = self.search.refresh();
                Task::batch([self.load_lists(), self.run_search(ticket)])
            }
            EngineEvent::FilamentChanged => self.load_filament(),
            EngineEvent::PrintersChanged => {
                Task::batch([self.load_printers_page(), self.check_newly_due()])
            }
            EngineEvent::PresetsChanged => self.presets_changed(),
            EngineEvent::PresetAlert(a) => self.on_presets(crate::presets_ui::Pm::Alerted(a)),
            // Badges, stars and the Favourites count follow the queue.
            EngineEvent::QueueChanged => {
                let ticket = self.search.refresh();
                let page = match self.screen {
                    Screen::Model(id) => self.load_page_entry(id),
                    Screen::Queue => self.load_board(),
                    Screen::Library if self.drawer_shown() => self.load_board(),
                    _ => Task::none(),
                };
                Task::batch([
                    self.run_search(ticket),
                    self.load_lists(),
                    page,
                    self.reload_queue_line(),
                ])
            }
            EngineEvent::SidecarForeign { library } => {
                let name = self
                    .library(library)
                    .map(|l| l.display_name.clone())
                    .unwrap_or_default();
                self.org.notice = Some(t_args(
                    "notice-sidecar-foreign",
                    &[("library", Arg::str(name))],
                ));
                Task::none()
            }
            EngineEvent::LibraryChanged(lib) => {
                if let Some(l) = self.libraries.iter_mut().find(|l| l.id == lib.id) {
                    *l = lib;
                }
                self.sync_picked();
                Task::none()
            }
            EngineEvent::ThumbnailReady {
                target,
                source,
                kind,
                print_in,
            } => {
                if let Some(top) = print_in {
                    self.motion.print_in(target, top, std::time::Instant::now());
                }
                self.thumbs.ready(target, source, kind);
                Task::none()
            }
            EngineEvent::DiskFull { path } => {
                // One toast at most; the newest folder replaces the path.
                self.disk_full = Some(path);
                Task::none()
            }
            EngineEvent::ThumbnailFailed { target, reason } => {
                self.thumbs.failed(target, reason);
                Task::none()
            }
            EngineEvent::ScanFailed { library, error } => {
                self.scans.remove(&library);
                match *error {
                    CoreError::Cancelled => {}
                    CoreError::LibraryOffline(_) => self.mark_offline(library),
                    _ => self.show_error(&error),
                }
                Task::none()
            }
            event @ (EngineEvent::BackupStarted { .. }
            | EngineEvent::BackupProgress { .. }
            | EngineEvent::BackupFinished { .. }
            | EngineEvent::BackupFailed { .. }
            | EngineEvent::BackupNeedsAttention(_)) => self.on_backup_event(event),
            event @ (EngineEvent::SyncStarted { .. }
            | EngineEvent::SyncFinished { .. }
            | EngineEvent::SyncFailed { .. }
            | EngineEvent::SyncParked { .. }) => self.on_sync_event(event),
            EngineEvent::TaskStopped(task) => {
                if !self.stopped.contains(&task) {
                    self.stopped.push(task);
                }
                Task::none()
            }
        }
    }

    pub(crate) fn set_scope(&mut self, scope: Scope) -> Task<Message> {
        self.org.collection_edit = None;
        self.viewport = self.viewport.map(|v| GridViewport { offset: 0.0, ..v });
        let scroll = operation::snap_to(grid_id(), RelativeOffset::START);
        // A collection keeps its own order; elsewhere the saved sort applies.
        let sort = if matches!(scope, Scope::Collection(_)) {
            SortOrder::Collection
        } else {
            self.settings.sort
        };
        let grouping = grouping_for(&self.settings, &scope, sort);
        match self.search.update(|q| {
            q.scope = scope;
            q.sort = sort;
            q.grouping = grouping;
        }) {
            Some(ticket) => Task::batch([self.run_search(ticket), scroll]),
            None => Task::none(),
        }
    }

    fn navigate(&mut self, mv: Move) -> Task<Message> {
        let layout = self.layout();
        let Some(index) = nav::step_in(&layout, self.selected_index(), mv) else {
            return Task::none();
        };
        let Some(id) = self.search.id(index) else {
            return Task::none();
        };
        self.set_selected(Some(id));
        let Some(row) = layout.row_of_item(index) else {
            return Task::none();
        };
        let (pad, row_height) = match self.settings.view {
            ViewMode::Grid => (GRID_PAD_Y, self.metrics().row_height),
            ViewMode::List => (0.0, crate::list::ROW_HEIGHT),
        };
        let vp = self.grid_viewport();
        let target =
            crate::sections::scroll_target(&layout, row, pad, row_height, vp.offset, vp.height);
        match target {
            Some(y) => operation::scroll_to(grid_id(), AbsoluteOffset { x: 0.0, y }),
            None => Task::none(),
        }
    }

    fn redactor(&self) -> diagnostics::Redactor {
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
        let roots: Vec<PathBuf> = self.libraries.iter().map(|l| l.path.clone()).collect();
        diagnostics::Redactor::new(home.as_deref(), &roots)
    }

    fn system_summary(&self) -> String {
        let backend = std::env::var("ICED_BACKEND").ok();
        let renderer = crate::report::renderer_label(self.viewer.software, backend.as_deref());
        diagnostics::system_summary(env!("CARGO_PKG_VERSION"), renderer)
    }

    fn on_report(&mut self, ux: ReportUx) -> Task<Message> {
        match ux {
            ReportUx::OpenIssue => {
                // The record from startup, which Dismiss doesn't clear.
                let url = crate::report::issue_url(
                    &self.system_summary(),
                    self.options.crash.as_ref(),
                    &self.redactor(),
                );
                launch(move || opener::open_browser(url))
            }
            ReportUx::SaveDiagnostics => {
                let log_dir = diagnostics::log_dir(&self.options.data_dir);
                let summary = self.system_summary();
                let redactor = self.redactor();
                let name =
                    crate::report::bundle_name(&jiff::ZonedDateTime::now().date().to_string());
                // Looked up here: the strings are per thread.
                let filter = t("report-zip-filter");
                Task::perform(
                    async move {
                        let dest = rfd::AsyncFileDialog::new()
                            .set_file_name(name)
                            .add_filter(filter, &["zip"])
                            .save_file()
                            .await?
                            .path()
                            .to_path_buf();
                        let out = dest.clone();
                        let done = tokio::task::spawn_blocking(move || {
                            diagnostics::save_bundle(&log_dir, &dest, &summary, &redactor)
                        })
                        .await;
                        Some(match done {
                            Ok(Ok(())) => Ok(out),
                            Ok(Err(e)) => Err(e.to_string()),
                            Err(e) => Err(e.to_string()),
                        })
                    },
                    |r| match r {
                        Some(r) => Message::Report(ReportUx::Saved(r)),
                        None => Message::Launched(Ok(())),
                    },
                )
            }
            ReportUx::Saved(Ok(_)) => self.show_info(t("report-saved")),
            ReportUx::Saved(Err(e)) => {
                tracing::warn!(error = %e, "could not save diagnostics");
                self.show_info(t_args("report-save-failed", &[("error", Arg::str(e))]))
            }
        }
    }

    fn on_boot_action(&mut self, ux: BootUx) -> Task<Message> {
        match ux {
            BootUx::SetAside => {
                self.boot = Boot::Opening;
                Task::future(set_aside(self.options.data_dir.clone()))
            }
            BootUx::Retry => self.reopen(),
            BootUx::ShowFolder => {
                let dir = self.options.data_dir.clone();
                launch(move || opener::open(&dir))
            }
            BootUx::Report => self.on_report(ReportUx::OpenIssue),
        }
    }

    /// Opens the engine again after a failed start.
    fn reopen(&mut self) -> Task<Message> {
        self.boot = Boot::Opening;
        Task::future(open_engine(
            self.options.data_dir.clone(),
            self.options.cache_dir.clone(),
        ))
    }

    /// A short success note, bottom centre, in the undo toast's place.
    pub(crate) fn show_info(&mut self, text: String) -> Task<Message> {
        if self.files.toast.is_some() {
            // An undo offer outranks a note.
            return Task::none();
        }
        self.files.note = None;
        self.files.info = Some(text);
        self.files.toast_seq += 1;
        let seq = self.files.toast_seq;
        Task::perform(tokio::time::sleep(SCAN_NOTE), move |()| {
            Message::Files(crate::files::Fx::HideToast(seq))
        })
    }

    pub(crate) fn show_error(&mut self, e: &CoreError) {
        tracing::warn!(error = %e, "engine error");
        self.error = Some(error_text(e));
    }

    /// Reads the paths scans skipped in library `id`.
    fn load_skips(&self, id: LibraryId) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { engine.skipped_files(id, SKIPS_SHOWN).await },
            move |r| match r {
                Ok(list) => Message::Skips(id, Box::new(list)),
                Err(e) => {
                    tracing::warn!(error = %e, "could not read the skipped files");
                    Message::Skips(id, Box::new((0, Vec::new())))
                }
            },
        )
    }

    pub(crate) fn load_libraries(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                let libraries = engine.libraries().await?;
                let counts = engine.library_counts().await?;
                Ok((libraries, counts))
            },
            |r: Result<_, CoreError>| Message::Libraries(r.map_err(Arc::new)),
        )
    }

    /// Runs typed text once typing rests for
    /// [`crate::search::SEARCH_DEBOUNCE`]; a later keystroke supersedes it.
    fn debounce_search(&mut self, ticket: Ticket) -> Task<Message> {
        let generation = ticket.generation;
        self.search.debounce(ticket);
        // The timer starts when the task first runs (it needs the runtime).
        Task::perform(
            async { tokio::time::sleep(crate::search::SEARCH_DEBOUNCE).await },
            move |()| Message::SearchSettled(generation),
        )
    }

    pub(crate) fn run_search(&mut self, ticket: Ticket) -> Task<Message> {
        #[cfg(test)]
        self.search_runs.push(ticket.query.text.clone());
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        // The first page, and the pages on screen now: a refresh keeps its
        // place, so its cards show without a blank frame.
        let mut wanted = vec![0];
        if self.screen == Screen::Library {
            let items: Vec<usize> = self.visible_items().collect();
            if let (Some(&a), Some(&b)) = (items.first(), items.last()) {
                wanted.extend(crate::search::pages_of(a..b + 1));
            }
        }
        wanted.sort_unstable();
        wanted.dedup();
        Task::perform(
            async move {
                let result = async {
                    let q = &ticket.query;
                    let refs = engine
                        .search_refs(&q.scope, &q.text, &q.filter, q.sort, q.grouping)
                        .await?;
                    let last = refs.refs.len().div_ceil(PAGE);
                    let pages: Vec<usize> = wanted.into_iter().filter(|&p| p < last).collect();
                    let ids: Vec<ModelId> = pages
                        .iter()
                        .flat_map(|&p| refs.refs.iter().skip(p * PAGE).take(PAGE))
                        .map(|r| r.id)
                        .collect();
                    let cards = engine
                        .hits_for(&ids, filters::fits_scope(&q.filter).as_deref())
                        .await?;
                    Ok::<_, CoreError>(Found { refs, pages, cards })
                }
                .await;
                (ticket, result.map_err(Arc::new))
            },
            |(ticket, result)| Message::Results(ticket, result),
        )
    }

    fn start_scan(&self, id: LibraryId) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let cancel = self.cancel.child_token();
        Task::perform(
            async move { engine.rescan(id, cancel).await.map_err(Arc::new) },
            move |r| Message::ScanDone(id, r),
        )
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            event::listen_with(on_event),
            iced::system::theme_changes().map(Message::SystemMode),
        ];
        if self.settings.update_checks == Some(true) && self.updates.available() {
            subs.push(
                iced::time::every(std::time::Duration::from_secs(3600))
                    .map(|_| Message::Updates(crate::updates::Ux::Tick)),
            );
        }
        // Judged at the last frame drawn, not the wall clock: on a slow
        // renderer the clock can pass a cue's end before a frame shows it,
        // and the screen would stay part-faded until the next event.
        if self.motion.animating(self.motion.now) {
            subs.push(window::frames().map(Message::Frame));
        }
        // A row drag ends however the button goes up, even off the page.
        if let Some(d) = self.queue.board.drag {
            subs.push(
                event::listen_with(crate::queue_ui::drag_event)
                    .with(d.token)
                    .map(|(token, p)| crate::queue_ui::PageMsg::DragPointer(token, p).into()),
            );
        }
        // A card pressed with the drawer open: follow the pointer.
        if let Some(c) = &self.queue.drawer.card {
            subs.push(
                event::listen_with(crate::drawer::card_event)
                    .with(c.token)
                    .map(|(token, p)| crate::drawer::DrawerMsg::Card(token, p).into()),
            );
        }
        // Restore waits for the slicer to close: check while the page shows.
        if self.screen == Screen::Presets {
            subs.push(
                iced::time::every(crate::presets_ui::RUNNING_POLL)
                    .map(|_| Message::Presets(crate::presets_ui::Pm::Tick)),
            );
        }
        if let Some(engine) = &self.engine {
            subs.push(Subscription::run_with(
                EngineSub(engine.clone()),
                engine_events,
            ));
        }
        Subscription::batch(subs)
    }
}

/// `path`, or its closest ancestor that still exists (a missing model's
/// folder is gone; its parent usually is not).
pub(crate) fn nearest_existing(path: &std::path::Path) -> PathBuf {
    let mut p = path.to_path_buf();
    while !p.exists() && p.pop() {}
    p
}

/// Runs an OS hand-off (open, reveal) off the UI thread.
pub(crate) fn launch(
    f: impl FnOnce() -> Result<(), opener::OpenError> + Send + 'static,
) -> Task<Message> {
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || f().map_err(std::io::Error::other))
                .await
                .unwrap_or_else(|e| Err(std::io::Error::other(e)))
                .map_err(Arc::new)
        },
        Message::Launched,
    )
}

/// How many skipped paths Settings lists per library.
pub const SKIPS_SHOWN: u32 = 50;

/// How long the scan summary stays.
const SCAN_NOTE: std::time::Duration = std::time::Duration::from_secs(6);

/// "Found 1,204 models in Workshop in 2.1 s", or for a rescan what
/// changed: "Workshop rescanned in 0.4 s: 3 new, 2 moved with everything
/// you wrote". Real numbers only; speed is the feature, so the time shows.
pub fn scan_summary_text(library: &str, s: &ScanSummary, first: bool) -> String {
    let text = scan_summary_base(library, s, first);
    if s.skipped == 0 {
        return text;
    }
    let skipped = t_args(
        "scan-skipped",
        &[
            ("count", Arg::count(s.skipped)),
            ("n", Arg::str(crate::format::group(s.skipped))),
        ],
    );
    format!("{text} {skipped}")
}

fn scan_summary_base(library: &str, s: &ScanSummary, first: bool) -> String {
    let time = scan_time(s.duration_ms);
    let lib = || Arg::str(library.to_owned());
    if first {
        return t_args(
            "scan-done-first",
            &[
                ("count", Arg::count(s.models_added)),
                ("n", Arg::str(crate::format::group(s.models_added))),
                ("library", lib()),
                ("time", Arg::str(time)),
            ],
        );
    }
    let mut changes = Vec::new();
    for (key, n) in [
        ("scan-change-new", s.models_added),
        ("scan-change-moved", s.models_moved),
        ("scan-change-back", s.models_returned),
        ("scan-change-missing", s.models_missing),
    ] {
        if n > 0 {
            changes.push(t_args(
                key,
                &[
                    ("count", Arg::count(n)),
                    ("n", Arg::str(crate::format::group(n))),
                ],
            ));
        }
    }
    if changes.is_empty() {
        t_args(
            "scan-done-same",
            &[
                ("library", lib()),
                ("count", Arg::count(s.files_seen)),
                ("n", Arg::str(crate::format::group(s.files_seen))),
                ("time", Arg::str(time)),
            ],
        )
    } else {
        t_args(
            "scan-done-changed",
            &[
                ("library", lib()),
                ("time", Arg::str(time)),
                ("changes", Arg::str(changes.join(", "))),
            ],
        )
    }
}

/// 12 ms, 2.1 s, 38 s, 3 min 12 s.
fn scan_time(ms: u64) -> String {
    match ms {
        0..1_000 => format!("{ms} ms"),
        1_000..10_000 => format!("{:.1} s", ms as f64 / 1000.0),
        10_000..60_000 => format!("{} s", ms / 1000),
        _ => format!("{} min {} s", ms / 60_000, ms % 60_000 / 1000),
    }
}

fn scan_starting() -> ScanState {
    ScanState {
        phase: ScanPhase::Walking,
        done: 0,
        total: 0,
    }
}

/// A translated sentence for an engine error.
pub fn error_text(e: &CoreError) -> String {
    match e {
        CoreError::LibraryOverlaps { existing } => t_args(
            "error-library-overlaps",
            &[("path", Arg::str(existing.display().to_string()))],
        ),
        CoreError::LibraryPathInvalid(_) => t("error-library-invalid"),
        CoreError::LibraryOffline(path) => t_args(
            "error-library-offline",
            &[("path", Arg::str(path.display().to_string()))],
        ),
        CoreError::AlreadyScanning(_) => t("error-already-scanning"),
        CoreError::TagInvalid => t("error-tag-invalid"),
        CoreError::SourceInvalid => t("error-source-invalid"),
        CoreError::CollectionExists => t("error-collection-exists"),
        CoreError::CollectionNameInvalid => t("error-collection-name"),
        CoreError::TextTooLong => t("error-text-too-long"),
        e @ CoreError::PhotoTooLarge { .. } => {
            crate::log_form::error_message(e).map_or_else(|| t("error-other"), |(_, text)| text)
        }
        CoreError::DiskFull(path) => t_args(
            "error-disk-full",
            &[("path", Arg::str(path.display().to_string()))],
        ),
        CoreError::Backup(b) => crate::backup_ui::backup_error_text(b),
        CoreError::Sync(s) => crate::sync_ui::sync_error_text(s),
        CoreError::Place(e) => crate::places_ui::place_error_text(e),
        _ => t("error-other"),
    }
}

/// Maps window and keyboard events to messages.
fn on_event(event: Event, status: event::Status, _window: window::Id) -> Option<Message> {
    match event {
        Event::Window(window::Event::Resized(size)) => Some(Message::WindowResized(size)),
        Event::Window(window::Event::FileDropped(path)) => {
            Some(Message::Prints(Pr::FileDropped(path)))
        }
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Back)) => Some(Message::MouseBack),
        Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
            Some(Message::Files(crate::files::Fx::Modifiers(m)))
        }
        // By what the keys type, not where they are: "?" and "/" need
        // Shift on many layouts.
        Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: keyboard::Key::Character(c),
            modifiers,
            ..
        }) if status == event::Status::Ignored
            && !modifiers.command()
            && matches!(c.as_str(), "?" | "/") =>
        {
            Some(if c.as_str() == "?" {
                Message::Shortcuts(true)
            } else {
                Message::FocusSearch
            })
        }
        Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
            let free = status == event::Status::Ignored;
            use crate::files::Fx;
            match key.as_ref() {
                keyboard::Key::Named(key::Named::Escape) => Some(Message::Escape),
                keyboard::Key::Named(key::Named::Tab) if !modifiers.command() => {
                    Some(Message::FocusMove(!modifiers.shift()))
                }
                keyboard::Key::Named(key::Named::F2) if free => Some(Message::Files(Fx::AskRename)),
                keyboard::Key::Named(key::Named::Delete) if free => {
                    Some(Message::Files(Fx::AskTrash))
                }
                keyboard::Key::Character("a") if free && modifiers.command() => {
                    Some(Message::Files(Fx::SelectAll))
                }
                keyboard::Key::Character("z") if free && modifiers.command() => {
                    Some(Message::Files(Fx::UndoLast))
                }

                keyboard::Key::Character(",") if modifiers.command() => Some(Message::OpenSettings),
                keyboard::Key::Named(key::Named::Enter) if modifiers.command() => {
                    Some(Message::SaveShortcut)
                }
                keyboard::Key::Named(key::Named::Enter) if free => Some(Message::OpenSelected),
                keyboard::Key::Character("o") if free && !modifiers.command() => {
                    Some(Message::OpenPart)
                }
                keyboard::Key::Character("f") if modifiers.command() => Some(Message::FocusSearch),
                keyboard::Key::Character("t") if free && !modifiers.command() => {
                    Some(Message::Org(Org::StartTag))
                }
                keyboard::Key::Character("n") if free && !modifiers.command() => {
                    Some(Message::Org(Org::StartNotes))
                }
                keyboard::Key::Character("l") if free && !modifiers.command() => {
                    Some(Message::Prints(Pr::OpenLog))
                }
                // Log a print: the outcome by its first letter (ignored
                // when no form is open).
                keyboard::Key::Character(c @ ("s" | "p"))
                    if free && !modifiers.command() && !modifiers.alt() =>
                {
                    let o = match c {
                        "s" => AttemptResult::Success,
                        _ => AttemptResult::Partial,
                    };
                    Some(Message::Prints(Pr::Outcome(o)))
                }
                // F is Failed while the form is open, else favourite
                // (`App::route_key` decides; Shift+F too, so the bulk star
                // works with Shift still held from picking); Q queues,
                // Shift+Q asks how.
                keyboard::Key::Character(c @ ("f" | "q"))
                    if free && !modifiers.command() && !modifiers.alt() =>
                {
                    use crate::queue_ui::{QKey, Qu};
                    let k = match c {
                        "f" => QKey::Favourite,
                        _ if modifiers.shift() => QKey::Options,
                        _ => QKey::Queue,
                    };
                    Some(Message::Queue(Qu::Key(k)))
                }
                // Alt+↑/↓ reorder the queue page (and move elsewhere).
                keyboard::Key::Named(k @ (key::Named::ArrowUp | key::Named::ArrowDown))
                    if free && modifiers.alt() =>
                {
                    use crate::queue_ui::{QKey, Qu};
                    Some(Message::Queue(Qu::Key(if k == key::Named::ArrowUp {
                        QKey::MoveUp
                    } else {
                        QKey::MoveDown
                    })))
                }
                keyboard::Key::Named(named) if free => match named {
                    key::Named::ArrowLeft => Some(Message::Nav(Move::Left)),
                    key::Named::ArrowRight => Some(Message::Nav(Move::Right)),
                    key::Named::ArrowUp => Some(Message::Nav(Move::Up)),
                    key::Named::ArrowDown => Some(Message::Nav(Move::Down)),
                    key::Named::Home => Some(Message::Nav(Move::Home)),
                    key::Named::End => Some(Message::Nav(Move::End)),
                    _ => None,
                },
                _ => None,
            }
        }
        _ => None,
    }
}

/// Subscription identity for the engine event stream (one engine per app).
struct EngineSub(Engine);

impl Hash for EngineSub {
    fn hash<H: Hasher>(&self, state: &mut H) {
        "printdex-engine-events".hash(state);
    }
}

fn engine_events(sub: &EngineSub) -> impl Stream<Item = Message> + use<> {
    event_stream(sub.0.subscribe())
}

/// Engine events as messages. Events lost because the app fell behind
/// become [`Message::EventsLagged`], so the app refreshes everything once.
fn event_stream(rx: tokio::sync::broadcast::Receiver<EngineEvent>) -> impl Stream<Item = Message> {
    stream::unfold(rx, |mut rx| async move {
        match rx.recv().await {
            Ok(event) => Some((Message::Engine(event), rx)),
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                Some((Message::EventsLagged(n), rx))
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => None,
        }
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sections::LayoutRow;

    fn summary(added: u64, moved: u64, missing: u64, ms: u64) -> ScanSummary {
        ScanSummary {
            files_seen: 4210,
            fingerprinted: 0,
            skipped: 0,
            models_added: added,
            models_missing: missing,
            models_returned: 0,
            models_moved: moved,
            sidecars_imported: 0,
            duration_ms: ms,
            partial: false,
        }
    }

    #[test]
    fn scan_summary_mentions_skipped() {
        let mut s = summary(0, 0, 0, 380);
        let plain = scan_summary_text("Workshop", &s, false);
        s.skipped = 3;
        let text = scan_summary_text("Workshop", &s, false);
        assert!(text.starts_with(&plain), "{text}");
        assert!(text.ends_with("3 files skipped."), "{text}");
        s.skipped = 1;
        assert!(scan_summary_text("Workshop", &s, true).ends_with("1 file skipped."));
    }

    #[test]
    fn scan_summary_says_what_was_found_and_how_fast() {
        assert_eq!(
            scan_summary_text("Workshop", &summary(1204, 0, 0, 2140), true),
            "Found 1,204 models in Workshop in 2.1 s"
        );
        assert_eq!(
            scan_summary_text("Workshop", &summary(0, 0, 0, 380), false),
            "Workshop is up to date. Checked 4,210 files in 380 ms."
        );
        assert_eq!(
            scan_summary_text("Workshop", &summary(3, 1, 2, 75_000), false),
            "Workshop rescanned in 1 min 15 s: 3 new, 1 moved with everything you wrote, 2 missing"
        );
        assert!(scan_summary_text("Empty", &summary(0, 0, 0, 10), true).starts_with("No models"));
    }
    use printdex_core::ModelKind;

    fn crash_report(dir: &std::path::Path) -> CrashReport {
        CrashReport {
            path: dir.join("crash-1.txt"),
            at_ms: 1,
            message: "boom".into(),
            location: "x.rs:1:1".into(),
        }
    }

    #[tokio::test]
    async fn report_saved_and_failed_show_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = App::new(Options::in_memory(dir.path().to_path_buf()));
        let _ = a.update(Message::Report(ReportUx::Saved(Ok(dir
            .path()
            .join("d.zip")))));
        assert_eq!(a.files.info.as_deref(), Some("Diagnostics saved"));
        a.files.info = None;
        let _ = a.update(Message::Report(ReportUx::Saved(Err("disk full".into()))));
        assert!(a.files.info.as_deref().unwrap().contains("disk full"));
    }

    #[test]
    fn kept_broken_settings_block_saving_and_say_so() {
        let tmp = tempfile::tempdir().unwrap();
        let a = App::new(Options {
            settings_status: crate::settings::ConfigStatus::BrokenKept,
            ..Options::in_memory(tmp.path().to_path_buf())
        });
        assert!(a.settings_kept);
        assert!(!a.apps_kept);
        assert_eq!(a.config_notice, Some(t("settings-broken-kept")));
        let b = App::new(Options {
            settings_status: crate::settings::ConfigStatus::SetAside("x".into()),
            ..Options::in_memory(tmp.path().to_path_buf())
        });
        assert!(!b.settings_kept);
        assert_eq!(b.config_notice, Some(t("settings-broken")));
        let c = App::new(Options {
            settings_status: crate::settings::ConfigStatus::Unreadable,
            ..Options::in_memory(tmp.path().to_path_buf())
        });
        assert!(c.settings_kept);
        assert_eq!(c.config_notice, Some(t("settings-unreadable")));
    }

    /// Both config files broken at once: the notice names both (#154).
    #[test]
    fn two_broken_config_files_are_both_named() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("apps.toml"), "x = = 1").unwrap();
        let a = App::new(Options {
            settings_status: crate::settings::ConfigStatus::SetAside("x".into()),
            config_dir: Some(tmp.path().to_path_buf()),
            ..Options::in_memory(tmp.path().to_path_buf())
        });
        let notice = a.config_notice.unwrap();
        assert!(notice.contains(&t("settings-broken")), "{notice}");
        assert!(notice.contains(&t("apps-broken")), "{notice}");
    }

    #[test]
    fn crash_notice_shows_once() {
        let tmp = tempfile::tempdir().unwrap();
        let logs = diagnostics::log_dir(tmp.path());
        std::fs::create_dir_all(&logs).unwrap();
        let mut a = App::new(Options {
            crash: Some(crash_report(&logs)),
            ..Options::in_memory(tmp.path().to_path_buf())
        });
        assert!(a.crash.is_some());
        assert!(
            crate::view::crash_notice(
                &a,
                Palette::new(ColorTheme::default(), Mode::Light, Surface::Solid)
            )
            .is_some()
        );
        let _ = a.update(Message::CrashNotice(CrashUx::Report));
        assert_eq!(a.screen, Screen::Settings);
        assert_eq!(a.settings_section, SettingsSection::About);
        assert!(a.crash.is_some());
        let _ = a.update(Message::CrashNotice(CrashUx::Dismiss));
        assert!(a.crash.is_none());
        assert!(logs.join(".crash-seen").exists());
    }

    #[test]
    fn task_stopped_shows_toast() {
        let mut a = app();
        let palette = || Palette::new(ColorTheme::default(), Mode::Light, Surface::Solid);
        assert!(crate::view::task_stopped(&a, palette()).is_none());
        let _ = a.update(Message::Engine(EngineEvent::TaskStopped(
            TaskName::Thumbnails,
        )));
        let _ = a.update(Message::Engine(EngineEvent::TaskStopped(
            TaskName::Thumbnails,
        )));
        assert_eq!(a.stopped, [TaskName::Thumbnails], "one toast per task");
        assert_eq!(
            task_stopped_text(TaskName::Thumbnails, &[]),
            "Thumbnail rendering stopped after repeated errors. Restart Printdex to try again."
        );
        assert!(crate::view::task_stopped(&a, palette()).is_some());
        // The crash notice's "Report a bug", and the toast stays.
        let _ = a.update(Message::CrashNotice(CrashUx::Report));
        assert_eq!(a.screen, Screen::Settings);
        assert_eq!(a.settings_section, SettingsSection::About);
        assert_eq!(a.stopped, [TaskName::Thumbnails]);
        let _ = a.update(Message::DismissTaskStopped(TaskName::Thumbnails));
        assert!(a.stopped.is_empty());
        assert!(crate::view::task_stopped(&a, palette()).is_none());
    }

    #[test]
    fn disk_full_shows_one_persistent_toast() {
        let mut a = app();
        let palette = || Palette::new(ColorTheme::default(), Mode::Light, Surface::Solid);
        let lib = PathBuf::from("/models");
        let cache = PathBuf::from("/cache/thumbs");
        for _ in 0..2 {
            let _ = a.update(Message::Engine(EngineEvent::DiskFull { path: lib.clone() }));
        }
        assert_eq!(a.disk_full.as_ref(), Some(&lib));
        assert_eq!(
            disk_full_text(&lib),
            "The disk holding /models is full. Printdex will keep your changes and finish writing once there is space."
        );
        // Another folder (the engine throttles per folder) replaces the
        // path: still one toast.
        let _ = a.update(Message::Engine(EngineEvent::DiskFull {
            path: cache.clone(),
        }));
        assert_eq!(a.disk_full.as_ref(), Some(&cache), "one toast at most");
        assert!(crate::view::task_stopped(&a, palette()).is_some());
        // It stays until dismissed.
        let _ = a.update(Message::Engine(EngineEvent::OrganizeChanged));
        assert_eq!(a.disk_full.as_ref(), Some(&cache));
        let _ = a.update(Message::DismissDiskFull);
        assert!(a.disk_full.is_none());
        assert!(crate::view::task_stopped(&a, palette()).is_none());
    }

    #[test]
    fn no_crash_no_notice() {
        let a = app();
        assert!(
            crate::view::crash_notice(
                &a,
                Palette::new(ColorTheme::default(), Mode::Light, Surface::Solid)
            )
            .is_none()
        );
    }

    pub(crate) fn app() -> App {
        App::new(Options::in_memory(PathBuf::from("/nonexistent")))
    }

    #[test]
    fn overview_groups_by_folder_by_default() {
        let a = app();
        assert_eq!(a.search.query.grouping, Grouping::Folder);
    }

    #[test]
    fn collection_order_stays_flat() {
        let mut a = app();
        let _ = a.update(Message::SelectScope(Scope::Collection(CollectionId::new())));
        assert_eq!(a.search.query.sort, SortOrder::Collection);
        assert_eq!(a.search.query.grouping, Grouping::Flat);
        let _ = a.update(Message::QuerySort(SortOrder::Name));
        assert_eq!(a.search.query.grouping, Grouping::Folder);
        let _ = a.update(Message::SelectScope(Scope::All));
        assert_eq!(a.search.query.grouping, Grouping::Folder);
    }

    #[test]
    fn switching_grouping_off_runs_a_flat_search() {
        let mut a = app();
        let settings = Settings {
            group_by_folder: false,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(settings));
        assert_eq!(a.search.query.grouping, Grouping::Flat);
        assert!(
            a.layout()
                .rows()
                .iter()
                .all(|r| !matches!(r, LayoutRow::Heading(_)))
        );
    }

    fn hit_at(lib: LibraryId, rel_path: &str) -> ModelHit {
        let mut h = hit(rel_path);
        h.library_id = lib;
        h
    }

    #[test]
    fn results_split_into_sections() {
        let mut a = app();
        let l = LibraryId::new();
        let hits = vec![
            hit_at(l, "Vase"),
            hit_at(l, "A/x"),
            hit_at(l, "A/y"),
            hit_at(l, "B/z"),
        ];
        deliver(&mut a, hits);
        let paths: Vec<_> = a
            .search
            .sections
            .iter()
            .map(|s| s.key.path.as_str())
            .collect();
        assert_eq!(paths, ["", "A", "B"]);
        assert!(matches!(a.layout().rows()[0], LayoutRow::Heading(0)));
    }

    #[test]
    fn folding_the_selected_models_section_clears_the_selection() {
        let mut a = app();
        let l = LibraryId::new();
        let hits = vec![hit_at(l, "A/x"), hit_at(l, "B/y")];
        let (x, y) = (hits[0].id, hits[1].id);
        deliver(&mut a, hits);
        a.selected = Some(x);
        let a_key = a.search.sections[0].key.clone();
        let _ = a.update(Message::ToggleSection(a_key.clone()));
        assert!(a.folded.contains(&a_key));
        assert_eq!(a.selected, None);
        let _ = a.update(Message::Nav(Move::Down));
        assert_eq!(a.selected, Some(y), "the folded section is skipped");
        let _ = a.update(Message::ToggleSection(a_key.clone()));
        assert!(!a.folded.contains(&a_key));
    }

    pub(crate) fn hit(name: &str) -> ModelHit {
        ModelHit {
            id: ModelId::new(),
            library_id: LibraryId::new(),
            name: name.into(),
            rel_path: name.into(),
            kind: ModelKind::Folder,
            number: None,
            part_count: 1,
            missing: false,
            created_at: 0,
            material: None,
            preview_material: Default::default(),
            recipe: None,
            last_print: None,
            favourite: false,
            queue_place: None,
            fit: printdex_core::FitState::Unknown,
            fit_largest: None,
        }
    }

    /// Delivers `hits` as the results of a fresh run of the current query.
    pub(crate) fn deliver(app: &mut App, hits: Vec<ModelHit>) {
        let ticket = app.search.refresh();
        let found = Found::of(hits, &ticket.query);
        let _ = app.update(Message::Results(ticket, Ok(found)));
    }

    fn four(a: &mut App) -> Vec<ModelId> {
        let hits: Vec<ModelHit> = ["a", "b", "c", "d"].into_iter().map(hit).collect();
        let ids = hits.iter().map(|h| h.id).collect();
        deliver(a, hits);
        ids
    }

    /// The multi-selection, in click order.
    fn picked(a: &App) -> Vec<ModelId> {
        a.files.picked.iter().copied().collect()
    }

    fn with_mods(a: &mut App, m: keyboard::Modifiers) {
        let _ = a.update(Message::Files(crate::files::Fx::Modifiers(m)));
    }

    /// Sections A (2), B (2), C (1) of one library, B folded.
    fn folded_middle(a: &mut App) -> Vec<ModelId> {
        let l = LibraryId::new();
        let hits: Vec<_> = ["A/1", "A/2", "B/3", "B/4", "C/5"]
            .iter()
            .map(|p| hit_at(l, p))
            .collect();
        let ids = hits.iter().map(|h| h.id).collect();
        deliver(a, hits);
        let b = a.search.sections[1].key.clone();
        let _ = a.update(Message::ToggleSection(b));
        ids
    }

    #[test]
    fn shift_click_skips_folded_sections() {
        let mut a = app();
        let ids = folded_middle(&mut a);
        let _ = a.update(Message::Select(ids[0]));
        with_mods(&mut a, keyboard::Modifiers::SHIFT);
        let _ = a.update(Message::Select(ids[4]));
        assert_eq!(picked(&a), [ids[0], ids[1], ids[4]]);
    }

    #[test]
    fn thumbnails_follow_the_sectioned_layout() {
        let mut a = app();
        let ids = folded_middle(&mut a);
        let shown: Vec<_> = a.visible_thumbnails();
        for (i, id) in ids.iter().enumerate() {
            let wanted = i != 2 && i != 3;
            assert_eq!(
                shown.contains(&ThumbTarget::Model(*id)),
                wanted,
                "model {i}"
            );
        }
    }

    #[test]
    fn a_settings_change_that_runs_no_search_keeps_the_viewport() {
        let mut a = app();
        let _ = a.update(Message::SelectScope(Scope::Collection(CollectionId::new())));
        deliver(&mut a, vec![hit("m")]);
        a.viewport = Some(GridViewport {
            offset: 500.0,
            height: 600.0,
        });
        let settings = Settings {
            sort: SortOrder::RecentlyAdded,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(settings));
        assert_eq!(a.viewport.map(|v| v.offset), Some(500.0));
    }

    /// Results of `n` models in library `lib` whose cards weren't read.
    fn deliver_bare(a: &mut App, lib: LibraryId, n: usize) -> Vec<ModelId> {
        let ticket = a.search.refresh();
        let refs: Vec<printdex_core::ModelRef> = (0..n)
            .map(|_| printdex_core::ModelRef {
                id: ModelId::new(),
                library_id: lib,
            })
            .collect();
        let ids = refs.iter().map(|r| r.id).collect();
        let found = Found {
            refs: printdex_core::SearchRefs {
                refs,
                sections: Vec::new(),
            },
            ..Found::default()
        };
        let _ = a.update(Message::Results(ticket, Ok(found)));
        ids
    }

    #[test]
    fn select_all_picks_every_match_not_only_read_cards() {
        let mut a = app();
        let mut lib = library("Big");
        lib.read_only = true;
        a.libraries.push(lib.clone());
        let ids = deliver_bare(&mut a, lib.id, 12_000);
        assert_eq!(a.search.len(), 12_000);
        assert!(a.search.card(11_999).is_none());
        let _ = a.update(Message::Files(crate::files::Fx::SelectAll));
        assert_eq!(a.files.picked.len(), 12_000);
        assert_eq!(a.action_targets().last(), Some(&ids[11_999]));
        // The library is known from the ids alone.
        assert!(a.targets_read_only());
        // Not starred as far as the screen knows: the action stars them.
        assert!(!a.picked_all_favourite());
    }

    #[test]
    fn arrows_move_over_cards_not_read_yet() {
        let mut a = app();
        a.search.query.grouping = Grouping::Flat;
        let ids = deliver_bare(&mut a, LibraryId::new(), 500);
        a.set_selected(Some(ids[0]));
        let _ = a.update(Message::Nav(Move::Down));
        assert!(a.selected_index().is_some_and(|i| i > 0));
    }

    #[test]
    fn ctrl_click_toggles_selection() {
        let mut a = app();
        let ids = four(&mut a);
        // The card under the cursor is not picked along.
        let _ = a.update(Message::Select(ids[1]));
        assert!(a.files.picked.is_empty(), "a plain click picks nothing");
        with_mods(&mut a, keyboard::Modifiers::COMMAND);
        let _ = a.update(Message::Select(ids[0]));
        let _ = a.update(Message::Select(ids[2]));
        assert_eq!(picked(&a), [ids[0], ids[2]]);
        let _ = a.update(Message::Select(ids[0]));
        assert_eq!(picked(&a), [ids[2]]);
        // Letting go after a Ctrl-click opens nothing.
        let _ = a.update(Message::Released(ids[0]));
        assert_eq!(a.screen, Screen::Library);
    }

    #[test]
    fn one_click_opens_a_card_and_keeps_the_selection() {
        let mut a = app();
        let ids = four(&mut a);
        let _ = a.update(Message::Files(crate::files::Fx::Toggle(ids[0])));
        let _ = a.update(Message::Select(ids[3]));
        assert_eq!(a.screen, Screen::Library, "opens when let go");
        let _ = a.update(Message::Released(ids[3]));
        assert_eq!(a.screen, Screen::Model(ids[3]));
        assert_eq!(a.action_targets(), [ids[3]]);
        assert_eq!(picked(&a), [ids[0]]);
    }

    #[test]
    fn a_press_that_leaves_the_card_opens_nothing() {
        let mut a = app();
        let ids = four(&mut a);
        let _ = a.update(Message::Hover(Some(ids[0])));
        let _ = a.update(Message::Select(ids[0]));
        let _ = a.update(Message::Hover(None));
        let _ = a.update(Message::Hover(Some(ids[0])));
        let _ = a.update(Message::Released(ids[0]));
        assert_eq!(a.screen, Screen::Library);
        // Let go without a press of its own (the folder link took it).
        let _ = a.update(Message::Released(ids[1]));
        assert_eq!(a.screen, Screen::Library);
    }

    #[test]
    fn the_checkbox_toggles_and_shift_extends() {
        let mut a = app();
        let ids = four(&mut a);
        let toggle = |a: &mut App, i: usize| {
            let _ = a.update(Message::Files(crate::files::Fx::Toggle(ids[i])));
        };
        toggle(&mut a, 1);
        assert_eq!(picked(&a), [ids[1]]);
        with_mods(&mut a, keyboard::Modifiers::SHIFT);
        toggle(&mut a, 3);
        assert_eq!(picked(&a), &ids[1..=3]);
        with_mods(&mut a, keyboard::Modifiers::empty());
        toggle(&mut a, 2);
        assert_eq!(picked(&a), [ids[1], ids[3]]);
    }

    #[test]
    fn shift_click_extends_selection() {
        let mut a = app();
        let ids = four(&mut a);
        let _ = a.update(Message::Select(ids[1]));
        with_mods(&mut a, keyboard::Modifiers::SHIFT);
        let _ = a.update(Message::Select(ids[3]));
        assert_eq!(picked(&a), &ids[1..=3]);
        // Back past the anchor.
        let _ = a.update(Message::Select(ids[0]));
        assert_eq!(picked(&a), &ids[0..=1]);
        // Enter does not open a multi-selection; Esc clears it.
        let _ = a.update(Message::OpenSelected);
        assert_eq!(a.screen, Screen::Library);
        let _ = a.update(Message::Escape);
        assert!(a.files.picked.is_empty());
        let _ = a.update(Message::Files(crate::files::Fx::SelectAll));
        assert_eq!(picked(&a), ids);
    }

    #[test]
    fn question_mark_opens_the_shortcuts_and_esc_closes_them() {
        // "?" and "/" by what is typed: Shift+ß and Shift+7 on a German
        // keyboard.
        let typed = |plain: &str, c: &str| {
            on_event(
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Character(plain.into()),
                    modified_key: keyboard::Key::Character(c.into()),
                    physical_key: key::Physical::Code(key::Code::Minus),
                    location: keyboard::Location::Standard,
                    modifiers: keyboard::Modifiers::SHIFT,
                    text: Some(c.into()),
                    repeat: false,
                }),
                event::Status::Ignored,
                window::Id::unique(),
            )
        };
        assert!(matches!(typed("7", "/"), Some(Message::FocusSearch)));
        let mut a = app();
        let _ = a.update(typed("ß", "?").unwrap());
        assert!(a.shortcuts);
        let _ = a.update(Message::Escape);
        assert!(!a.shortcuts);
    }

    #[test]
    fn delete_key_asks_before_trashing() {
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(key::Named::Delete),
            modified_key: keyboard::Key::Named(key::Named::Delete),
            physical_key: key::Physical::Code(key::Code::Delete),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        });
        let msg = on_event(event, event::Status::Ignored, window::Id::unique()).unwrap();
        let mut a = app();
        let ids = four(&mut a);
        let _ = a.update(Message::Select(ids[1]));
        let _ = a.update(msg);
        assert!(matches!(
            &a.files.dialog,
            Some(crate::files::Dialog::Trash { ids: t, names, .. }) if *t == [ids[1]] && names[0] == "b"
        ));
        // Esc cancels without touching anything.
        let _ = a.update(Message::Escape);
        assert!(a.files.dialog.is_none());
    }

    fn done_op(id: i64) -> printdex_core::OpSummary {
        printdex_core::OpSummary {
            id,
            kind: printdex_core::OpKind::Rename,
            state: printdex_core::OpState::Done,
            names: vec!["Wall hook".into()],
            planned: 1,
            undoable: true,
        }
    }

    #[tokio::test]
    async fn partial_action_toast_says_what_went_and_offers_undo() {
        let mut a = app();
        let op = printdex_core::OpSummary {
            id: 9,
            kind: printdex_core::OpKind::Move,
            state: printdex_core::OpState::Partial,
            names: vec!["a".into(), "b".into(), "c".into()],
            planned: 5,
            undoable: true,
        };
        let _ = a.update(Message::Engine(EngineEvent::FileOpDone(op)));
        let (op, _) = a.files.toast.clone().unwrap();
        assert_eq!(
            crate::files::toast_text(&op),
            "Moved 3 of 5 models before it stopped. The rest stayed where they were."
        );
        assert!(op.undoable);
        let _ = a.update(Message::Files(crate::files::Fx::Undo(9)));
        assert!(a.files.toast.is_none());
    }

    #[tokio::test]
    async fn undo_toast_undoes_last_action() {
        let mut a = app();
        let _ = a.update(Message::Engine(EngineEvent::FileOpDone(done_op(7))));
        let (op, seq) = a.files.toast.clone().unwrap();
        assert_eq!(crate::files::toast_text(&op), "Renamed to Wall hook");
        let _ = a.update(Message::Files(crate::files::Fx::Undo(7)));
        assert!(a.files.toast.is_none(), "the toast goes once undo starts");
        // An old timer does not hide a newer toast.
        let _ = a.update(Message::Engine(EngineEvent::FileOpDone(done_op(8))));
        let _ = a.update(Message::Files(crate::files::Fx::HideToast(seq)));
        assert!(a.files.toast.is_some());
    }

    #[tokio::test]
    async fn ctrl_z_undoes_last_file_action() {
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("z".into()),
            modified_key: keyboard::Key::Character("z".into()),
            physical_key: key::Physical::Code(key::Code::KeyZ),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::COMMAND,
            text: None,
            repeat: false,
        });
        let msg = on_event(event, event::Status::Ignored, window::Id::unique());
        assert!(matches!(
            msg,
            Some(Message::Files(crate::files::Fx::UndoLast))
        ));
        let mut a = app();
        let _ = a.update(Message::Engine(EngineEvent::FileOpDone(done_op(3))));
        let _ = a.update(msg.unwrap());
        assert!(a.files.toast.is_none(), "undid the toast's action");
    }

    #[test]
    fn rename_dialog_shows_name_taken_error() {
        let mut a = app();
        let ids = four(&mut a);
        let _ = a.update(Message::Select(ids[0]));
        let _ = a.update(Message::Files(crate::files::Fx::AskRename));
        let _ = a.update(Message::Files(crate::files::Fx::RenameInput("b".into())));
        let _ = a.update(Message::Files(crate::files::Fx::Done(Err(Arc::new(
            CoreError::NameTaken("b".into()),
        )))));
        match &a.files.dialog {
            Some(crate::files::Dialog::Rename { name, error, .. }) => {
                assert_eq!(name, "b");
                assert_eq!(
                    error.as_deref(),
                    Some("Something named b is already there.")
                );
            }
            other => panic!("{other:?}"),
        }
        // Typing clears the error.
        let _ = a.update(Message::Files(crate::files::Fx::RenameInput("b2".into())));
        assert!(matches!(
            &a.files.dialog,
            Some(crate::files::Dialog::Rename { error: None, .. })
        ));
    }

    #[tokio::test]
    async fn boot_without_libraries_shows_empty_state() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path()).await.unwrap();
        let mut a = app();
        assert_eq!(a.boot, Boot::Opening);
        let _ = a.update(Message::Booted(Ok(engine)));
        assert_eq!(a.boot, Boot::Ready);
        assert!(a.search.loading);
        let _ = a.update(Message::Libraries(Ok((vec![], HashMap::new()))));
        assert!(a.libraries.is_empty());
        assert_eq!(a.total_models(), 0);
    }

    #[test]
    fn boot_failure_is_reported() {
        let mut a = app();
        let _ = a.update(Message::Booted(Err(Arc::new(CoreError::Cancelled))));
        assert_eq!(
            a.boot,
            Boot::Failed {
                dir: PathBuf::from("/nonexistent"),
                reason: BootFailure::Other,
            }
        );
    }

    #[test]
    fn boot_failure_reasons() {
        let db = PathBuf::from("/nonexistent/printdex.db");
        let cases = [
            (CoreError::DataTooNew(db.clone()), BootFailure::TooNew),
            (CoreError::DataCorrupt(db.clone()), BootFailure::Corrupt),
            (CoreError::DataReadOnly(db.clone()), BootFailure::ReadOnly),
            (CoreError::DiskFull(db.clone()), BootFailure::DiskFull),
            (
                CoreError::AlreadyRunning(db.clone()),
                BootFailure::AlreadyRunning,
            ),
            (CoreError::Cancelled, BootFailure::Other),
        ];
        for (e, reason) in cases {
            let mut a = app();
            let _ = a.update(Message::Booted(Err(Arc::new(e))));
            assert_eq!(
                a.boot,
                Boot::Failed {
                    dir: PathBuf::from("/nonexistent"),
                    reason,
                }
            );
        }
    }

    /// Each reason's screen draws with its own explanation.
    #[test]
    fn boot_failure_texts_differ() {
        let dir = PathBuf::from("/data");
        let texts: Vec<String> = [
            BootFailure::TooNew,
            BootFailure::Corrupt,
            BootFailure::ReadOnly,
            BootFailure::DiskFull,
            BootFailure::AlreadyRunning,
            BootFailure::Other,
        ]
        .into_iter()
        .map(|r| boot_failure_text(r, &dir).1)
        .collect();
        for (i, a) in texts.iter().enumerate() {
            assert!(!a.is_empty());
            for b in &texts[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert!(texts[1].contains("/data"), "{}", texts[1]);
    }

    #[tokio::test]
    async fn set_aside_reboots() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("printdex.db"), [0xAB; 4096]).unwrap();
        let mut a = App::new(Options::in_memory(data.clone()));

        let msg = open_engine(data.clone(), data.join("cache")).await;
        let _ = a.update(msg);
        assert_eq!(
            a.boot,
            Boot::Failed {
                dir: data.clone(),
                reason: BootFailure::Corrupt,
            }
        );

        let _ = a.update(Message::BootAction(BootUx::SetAside));
        assert_eq!(a.boot, Boot::Opening);
        let msg = set_aside(data.clone()).await;
        let Message::SetAside(Ok(old)) = &msg else {
            panic!("set aside failed: {msg:?}");
        };
        assert_eq!(std::fs::read(old).unwrap(), [0xAB; 4096]);
        let old = old.clone();
        let _ = a.update(msg);
        assert_eq!(a.boot, Boot::Opening);

        let msg = open_engine(data.clone(), data.join("cache")).await;
        let _ = a.update(msg);
        assert_eq!(a.boot, Boot::Ready);
        let note = a
            .boot_note
            .clone()
            .expect("a note says where the old file is");
        assert!(note.contains(&old.display().to_string()), "{note}");
        // It stays past the usual toast time, until dismissed.
        let seq = a.files.toast_seq;
        let _ = a.update(Message::Files(crate::files::Fx::HideToast(seq)));
        assert_eq!(a.boot_note.as_ref(), Some(&note));
        let p = Palette::new(ColorTheme::default(), Mode::Light, Surface::Solid);
        assert!(
            crate::view::task_stopped(&a, p).is_some(),
            "the note is drawn"
        );
        let _ = a.update(Message::DismissBootNote);
        assert!(a.boot_note.is_none());
        assert!(crate::view::task_stopped(&a, p).is_none());
    }

    #[tokio::test]
    async fn disk_full_try_again_reboots() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = App::new(Options::in_memory(dir.path().to_path_buf()));
        let db = dir.path().join("printdex.db");
        let _ = a.update(Message::Booted(Err(Arc::new(CoreError::DiskFull(db)))));
        let _ = a.update(Message::BootAction(BootUx::Retry));
        assert_eq!(a.boot, Boot::Opening);
        let msg = open_engine(dir.path().to_path_buf(), dir.path().join("cache")).await;
        let _ = a.update(msg);
        assert_eq!(a.boot, Boot::Ready);
    }

    #[tokio::test]
    async fn already_running_shows_try_again() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let first = open_engine(data.clone(), data.join("cache")).await;
        let mut a = App::new(Options::in_memory(data.clone()));
        let _ = a.update(first);
        assert_eq!(a.boot, Boot::Ready);
        let mut b = App::new(Options::in_memory(data.clone()));
        let msg = open_engine(data.clone(), data.join("cache")).await;
        let _ = b.update(msg);
        assert_eq!(
            b.boot,
            Boot::Failed {
                dir: data.clone(),
                reason: BootFailure::AlreadyRunning,
            }
        );
        let _ = crate::view::view(&b);
        let _ = b.update(Message::BootAction(BootUx::Retry));
        assert_eq!(b.boot, Boot::Opening);
    }

    #[test]
    fn search_input_starts_query() {
        let mut a = app();
        let _ = a.update(Message::SearchChanged("dra".into()));
        assert_eq!(a.search.query.text, "dra");
        assert!(a.search.loading);
    }

    #[test]
    fn typing_debounces_search() {
        let mut a = app();
        let mut gens = Vec::new();
        for text in ["d", "dr", "dra"] {
            let _ = a.update(Message::SearchChanged(text.into()));
            gens.push(a.search.generation());
        }
        // Nothing runs while typing.
        assert!(a.search_runs.is_empty());
        assert!(a.search.loading);
        // The timers of the earlier keystrokes find their ticket superseded.
        for &g in &gens[..2] {
            let _ = a.update(Message::SearchSettled(g));
        }
        assert!(a.search_runs.is_empty());
        let _ = a.update(Message::SearchSettled(gens[2]));
        assert_eq!(a.search_runs, ["dra"]);
        // A late duplicate timer runs nothing more.
        let _ = a.update(Message::SearchSettled(gens[2]));
        assert_eq!(a.search_runs, ["dra"]);
    }

    #[test]
    fn debounced_search_yields_to_a_refresh() {
        let mut a = app();
        let _ = a.update(Message::SearchChanged("orc".into()));
        let typed = a.search.generation();
        // A refresh in the window runs the typed text at once ...
        let _ = a.update(Message::SelectScope(Scope::Smart(
            printdex_core::Smart::NeverPrinted,
        )));
        assert_eq!(a.search_runs, ["orc"]);
        // ... so the keystroke's timer has nothing left to run.
        let _ = a.update(Message::SearchSettled(typed));
        assert_eq!(a.search_runs, ["orc"]);
    }

    #[test]
    fn clearing_search_runs_at_once() {
        let mut a = app();
        let _ = a.update(Message::SearchChanged("orc".into()));
        let _ = a.update(Message::SearchSettled(a.search.generation()));
        deliver(&mut a, vec![]);
        let typed = a.search.generation();
        // Escape (and the empty state's "Clear search") don't wait.
        let _ = a.update(Message::Escape);
        assert_eq!(a.search.query.text, "");
        assert_eq!(a.search_runs, ["orc", ""]);
        let _ = a.update(Message::SearchChanged("x".into()));
        let _ = a.update(Message::ClearSearch);
        assert_eq!(a.search_runs, ["orc", "", ""]);
        // Typing's timers find nothing left to run.
        let _ = a.update(Message::SearchSettled(typed + 1));
        let _ = a.update(Message::SearchSettled(a.search.generation()));
        assert_eq!(a.search_runs, ["orc", "", ""]);
    }

    #[test]
    fn superseded_search_results_are_dropped() {
        let mut a = app();
        let _ = a.update(Message::SearchChanged("d".into()));
        let old = Ticket {
            generation: a.search.generation(),
            query: a.search.query.clone(),
        };
        let _ = a.update(Message::SearchSettled(old.generation));
        let _ = a.update(Message::SearchChanged("dr".into()));
        let found = Found::of(vec![hit("Dog"), hit("Dragon")], &old.query);
        let _ = a.update(Message::Results(old.clone(), Ok(found)));
        assert!(a.search.is_empty());
        assert!(a.search.loading);
        // A stale failure neither shows nor stops the newer query.
        let _ = a.update(Message::Results(
            old,
            Err(Arc::new(CoreError::ModelNotFound)),
        ));
        assert!(a.error.is_none());
        assert!(a.search.loading);
    }

    #[test]
    fn scan_progress_updates_sidebar() {
        let mut a = app();
        let lib = LibraryId::new();
        let _ = a.update(Message::Engine(EngineEvent::ScanProgress {
            library: lib,
            phase: ScanPhase::Fingerprinting,
            done: 3,
            total: 10,
        }));
        assert_eq!(a.scans[&lib].done, 3);
        let _ = a.update(Message::Engine(EngineEvent::ScanFinished {
            library: lib,
            summary: ScanSummary::default(),
        }));
        assert!(a.scans.is_empty());
    }

    #[test]
    fn measured_event_sets_progress_until_zero() {
        let mut a = app();
        let _ = a.update(Message::Engine(EngineEvent::Measured {
            models: vec![],
            left: 40,
        }));
        assert_eq!(a.measuring_left, 40);
        let _ = a.update(Message::Engine(EngineEvent::Measured {
            models: vec![],
            left: 0,
        }));
        assert_eq!(a.measuring_left, 0);
    }

    #[test]
    fn measured_event_refreshes_cached_cards() {
        let mut a = app();
        let ids = four(&mut a);
        assert!(a.search.card_of(ids[0]).is_some());
        let _ = a.update(Message::Engine(EngineEvent::Measured {
            models: vec![ids[0]],
            left: 3,
        }));
        // The old card stays shown (no placeholder flash) while it re-reads.
        assert!(a.search.card_of(ids[0]).is_some());
        assert!(a.search.card_of(ids[1]).is_some(), "others stay");
    }

    #[test]
    fn measured_events_skip_the_count_unless_a_fits_chip_has_models() {
        let mut a = app();
        let ids = four(&mut a);
        let measured =
            |models: Vec<ModelId>| Message::Engine(EngineEvent::Measured { models, left: 1 });
        // No fits chip: nothing counted.
        let _ = a.update(measured(vec![ids[0]]));
        assert!(a.count_gate.is_current(0));
        // A fits chip, but an empty event: still nothing.
        a.search.query.filter.fits_on = vec![(
            printdex_core::PrinterId::new(),
            printdex_core::Volume([250, 210, 220]),
        )];
        let _ = a.update(measured(vec![]));
        assert!(a.count_gate.is_current(0));
    }

    #[tokio::test]
    async fn settings_switch_calls_engine() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app();
        a.engine = Some(printdex_core::Engine::open(dir.path()).await.unwrap());
        a.measuring_left = 5;
        let off = Settings {
            measure_in_background: false,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(off));
        assert!(!a.settings.measure_in_background);
        // Switching off drops the progress line at once.
        assert_eq!(a.measuring_left, 0);
        // A late event doesn't bring it back while off.
        let _ = a.update(Message::Engine(EngineEvent::Measured {
            models: vec![],
            left: 3,
        }));
        assert_eq!(a.measuring_left, 0);
        let on = Settings {
            measure_in_background: true,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(on));
        assert!(a.settings.measure_in_background);
    }

    #[tokio::test]
    async fn scan_finished_reloads_skipped_files_and_removal_forgets_them() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app();
        a.engine = Some(printdex_core::Engine::open(dir.path()).await.unwrap());
        let lib = LibraryId::new();
        let finished = || {
            Message::Engine(EngineEvent::ScanFinished {
                library: lib,
                summary: ScanSummary::default(),
            })
        };
        // Everything the arm starts, counted without the skips reload.
        let ticket = a.search.refresh();
        let others =
            a.load_libraries().units() + a.run_search(ticket).units() + a.load_lists().units();
        let with_skips = a.update(finished()).units();
        assert_eq!(with_skips, others + a.load_skips(lib).units());
        let skipped = printdex_core::SkippedFile {
            path: "x".into(),
            reason: printdex_core::SkipReason::NonUtf8,
        };
        let _ = a.update(Message::Skips(lib, Box::new((1, vec![skipped]))));
        // Unknown library: nothing stored.
        assert!(a.skips.is_empty());
        a.skips.insert(lib, (1, Vec::new()));
        a.skips_open = Some(lib);
        let _ = a.update(Message::Engine(EngineEvent::LibraryRemoved(lib)));
        assert!(a.skips.is_empty() && a.skips_open.is_none());
    }

    /// A lost ScanFinished doesn't leave the progress line up (#222).
    #[tokio::test]
    async fn lag_drops_progress_of_scans_that_ended() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app();
        a.engine = Some(printdex_core::Engine::open(dir.path()).await.unwrap());
        let lib = LibraryId::new();
        let _ = a.update(Message::Engine(EngineEvent::ScanStarted { library: lib }));
        assert!(a.scans.contains_key(&lib));
        let _ = a.update(Message::EventsLagged(3));
        assert!(a.scans.is_empty());
    }

    #[test]
    fn scan_finished_reruns_current_query() {
        let mut a = app();
        let lib = LibraryId::new();
        let _ = a.update(Message::SearchChanged("orc".into()));
        deliver(&mut a, vec![hit("Orc")]);
        let _ = a.update(Message::SelectScope(Scope::Library(lib)));
        deliver(&mut a, vec![]);
        assert!(!a.search.loading);
        let _ = a.update(Message::Engine(EngineEvent::ScanFinished {
            library: lib,
            summary: ScanSummary::default(),
        }));
        assert!(a.search.loading);
        assert_eq!(
            (a.search.query.text.as_str(), &a.search.query.scope),
            ("orc", &Scope::Library(lib))
        );
    }

    #[test]
    fn selection_survives_refresh() {
        let mut a = app();
        let (x, y) = (hit("x"), hit("y"));
        deliver(&mut a, vec![x.clone(), y.clone()]);
        let _ = a.update(Message::Select(y.id));
        deliver(&mut a, vec![y.clone()]);
        assert_eq!(a.selected, Some(y.id));
        deliver(&mut a, vec![x]);
        assert_eq!(a.selected, None);
    }

    #[test]
    fn mouse_back_goes_up_a_folder() {
        let mut a = app();
        let lib = LibraryId::new();
        let _ = a.update(Message::SelectScope(Scope::Folder(
            lib,
            "Minis/Dragons".into(),
        )));
        let _ = a.update(Message::MouseBack);
        assert_eq!(a.search.query.scope, Scope::Folder(lib, "Minis".into()));
        let _ = a.update(Message::MouseBack);
        assert_eq!(a.search.query.scope, Scope::Library(lib));
        let _ = a.update(Message::MouseBack);
        assert_eq!(a.search.query.scope, Scope::Library(lib));
    }

    #[test]
    fn add_library_error_is_shown() {
        let mut a = app();
        let _ = a.update(Message::LibraryPicked(None));
        assert_eq!(a.error, None);
        let _ = a.update(Message::LibraryAdded(Err(Arc::new(
            CoreError::LibraryOverlaps {
                existing: PathBuf::from("/srv/models"),
            },
        ))));
        let e = a.error.clone().unwrap();
        assert!(e.contains("/srv/models"), "{e}");
        let _ = a.update(Message::DismissError);
        assert_eq!(a.error, None);
    }

    #[test]
    fn selecting_library_scopes_search() {
        let mut a = app();
        let lib = LibraryId::new();
        deliver(&mut a, vec![]);
        let _ = a.update(Message::SelectScope(Scope::Library(lib)));
        assert_eq!(a.search.query.scope, Scope::Library(lib));
        assert!(a.search.loading);
    }

    #[test]
    fn removed_scope_falls_back_to_all() {
        let mut a = app();
        let _ = a.update(Message::SelectScope(Scope::Library(LibraryId::new())));
        deliver(&mut a, vec![]);
        let _ = a.update(Message::Libraries(Ok((vec![], HashMap::new()))));
        assert_eq!(a.search.query.scope, Scope::All);
    }

    #[test]
    fn arrows_move_selection_through_the_grid() {
        let mut a = app();
        // One library's loose models: one section.
        let lib = LibraryId::new();
        let hits: Vec<_> = (0..12).map(|i| hit_at(lib, &format!("m{i}"))).collect();
        deliver(&mut a, hits.clone());
        assert_eq!(a.metrics().columns, 5);
        let _ = a.update(Message::Nav(Move::Right));
        assert_eq!(a.selected, Some(hits[0].id));
        let _ = a.update(Message::Nav(Move::Down));
        assert_eq!(a.selected, Some(hits[5].id));
        let _ = a.update(Message::Nav(Move::End));
        assert_eq!(a.selected, Some(hits[11].id));
    }

    #[test]
    fn escape_clears_search_then_selection() {
        let mut a = app();
        let h = hit("orc");
        let _ = a.update(Message::SearchChanged("orc".into()));
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::Select(h.id));
        let _ = a.update(Message::Escape);
        assert_eq!(a.search.query.text, "");
        deliver(&mut a, vec![h.clone()]);
        assert_eq!(a.selected, Some(h.id));
        let _ = a.update(Message::Escape);
        assert_eq!(a.selected, None);
    }

    #[test]
    fn follows_system_dark_mode() {
        let mut a = app();
        let _ = a.update(Message::SystemMode(iced::theme::Mode::Dark));
        assert_eq!(a.mode(), Mode::Dark);
        let _ = a.update(Message::SystemMode(iced::theme::Mode::Light));
        assert_eq!(a.mode(), Mode::Light);
    }

    #[test]
    fn fixed_mode_ignores_system() {
        let mut a = App::new(Options {
            mode: Some(Mode::Dark),
            ..Options::in_memory(PathBuf::from("/nonexistent"))
        });
        let _ = a.update(Message::SystemMode(iced::theme::Mode::Light));
        assert_eq!(a.mode(), Mode::Dark);
        // The override is not a setting.
        assert_eq!(a.settings.mode, ThemeMode::System);
    }

    #[test]
    fn enter_opens_selected_model() {
        let mut a = app();
        let h = hit("orc");
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::OpenSelected);
        assert_eq!(a.screen, Screen::Library);
        let _ = a.update(Message::Select(h.id));
        let _ = a.update(Message::OpenSelected);
        assert_eq!(a.screen, Screen::Model(h.id));
    }

    #[test]
    fn escape_returns_to_library() {
        let mut a = app();
        let h = hit("orc");
        let _ = a.update(Message::SearchChanged("orc".into()));
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::OpenModel(h.id));
        let _ = a.update(Message::Escape);
        assert_eq!(a.screen, Screen::Library);
        // Back keeps the search and the selection.
        assert_eq!(a.search.query.text, "orc");
        assert_eq!(a.selected, Some(h.id));
        let _ = a.update(Message::OpenSettings);
        let _ = a.update(Message::Escape);
        assert_eq!(a.screen, Screen::Library);
    }

    use crate::org::{CollectionEdit, Lists};
    use printdex_core::{CollectionId, CollectionInfo, ModelData, SortOrder, TagCount};

    /// Opens a model and delivers its data.
    fn open_with_data(a: &mut App, data: ModelData) -> ModelId {
        let h = hit("orc");
        deliver(a, vec![h.clone()]);
        let _ = a.update(Message::OpenModel(h.id));
        let _ = a.update(Message::Org(Org::DataLoaded(
            h.id,
            Ok(Some(Box::new(data))),
        )));
        h.id
    }

    #[test]
    fn selecting_collection_scopes_search_in_collection_order() {
        let mut a = app();
        deliver(&mut a, vec![]);
        let c = CollectionId::new();
        let _ = a.update(Message::SelectScope(Scope::Collection(c)));
        assert_eq!(a.search.query.scope, Scope::Collection(c));
        assert_eq!(a.search.query.sort, SortOrder::Collection);
        assert!(a.search.loading);
        // Elsewhere the saved sort applies again.
        deliver(&mut a, vec![]);
        let _ = a.update(Message::SelectScope(Scope::All));
        assert_eq!(a.search.query.sort, a.settings.sort);
    }

    #[test]
    fn selecting_tag_scopes_search() {
        let mut a = app();
        deliver(&mut a, vec![]);
        let _ = a.update(Message::SelectScope(Scope::Tag("pla".into())));
        assert_eq!(a.search.query.scope, Scope::Tag("pla".into()));
        assert!(a.search.loading);
    }

    #[test]
    fn deleted_collection_scope_falls_back_to_all() {
        let mut a = app();
        let c = CollectionId::new();
        let _ = a.update(Message::SelectScope(Scope::Collection(c)));
        deliver(&mut a, vec![]);
        let _ = a.update(Message::Org(Org::Lists(Ok(Lists::default()))));
        assert_eq!(a.search.query.scope, Scope::All);
    }

    #[test]
    fn model_data_changed_reloads_open_model() {
        let mut a = app();
        let id = open_with_data(&mut a, ModelData::default());
        a.thumbs.ready(
            ThumbTarget::Model(id),
            printdex_core::ThumbSource::File("/x/a.png".into()),
            printdex_core::ThumbKind::Render,
        );
        let _ = a.update(Message::Engine(EngineEvent::ModelDataChanged(id)));
        let _ = a.update(Message::ChangesSettled);
        // Cards rerun (tags match) and the preview is asked again (material).
        assert!(a.search.loading);
        assert!(a.thumbs.pending(ThumbTarget::Model(id)));
        assert!(a.thumbs.get(ThumbTarget::Model(id)).is_some());
    }

    #[test]
    fn burst_of_model_changes_refreshes_once() {
        let mut a = app();
        deliver(&mut a, vec![]);
        let ids: Vec<ModelId> = (0..1_000).map(|_| ModelId::new()).collect();
        for &id in &ids {
            let _ = a.update(Message::Engine(EngineEvent::ModelDataChanged(id)));
        }
        // Nothing runs until the window closes.
        assert!(!a.search.loading);
        assert!(a.change_refreshes.is_empty());
        assert!(a.changes.armed);
        assert_eq!(a.changes.ids.len(), 1_000);
        let _ = a.update(Message::ChangesSettled);
        assert!(a.search.loading);
        assert_eq!(
            a.change_refreshes,
            [ChangeRefresh {
                models: 1_000,
                reloaded: None,
                everything: false,
            }]
        );
        assert!(
            ids.iter()
                .all(|&id| a.thumbs.pending(ThumbTarget::Model(id)))
        );
        // The window is spent: a late timer does nothing, a new change
        // arms a new one.
        let _ = a.update(Message::ChangesSettled);
        assert_eq!(a.change_refreshes.len(), 1);
        assert!(!a.changes.armed);
        let _ = a.update(Message::Engine(EngineEvent::ModelDataChanged(ids[0])));
        assert!(a.changes.armed);
    }

    #[test]
    fn open_model_change_in_burst_reloads_detail() {
        let mut a = app();
        let open = open_with_data(&mut a, ModelData::default());
        for _ in 0..500 {
            let _ = a.update(Message::Engine(EngineEvent::ModelDataChanged(
                ModelId::new(),
            )));
        }
        let _ = a.update(Message::Engine(EngineEvent::ModelDataChanged(open)));
        let _ = a.update(Message::Engine(EngineEvent::ModelDataChanged(open)));
        let _ = a.update(Message::ChangesSettled);
        assert_eq!(a.change_refreshes.len(), 1);
        assert_eq!(a.change_refreshes[0].models, 501);
        assert_eq!(a.change_refreshes[0].reloaded, Some(open));
        assert!(a.thumbs.pending(ThumbTarget::Model(open)));

        // A burst without the open model leaves its data alone.
        let _ = a.update(Message::Engine(EngineEvent::ModelDataChanged(
            ModelId::new(),
        )));
        let _ = a.update(Message::ChangesSettled);
        assert_eq!(a.change_refreshes[1].reloaded, None);
    }

    #[test]
    fn lost_events_refresh_everything_once() {
        let mut a = app();
        let open = open_with_data(&mut a, ModelData::default());
        let _ = a.update(Message::EventsLagged(40));
        let _ = a.update(Message::EventsLagged(7));
        let _ = a.update(Message::Engine(EngineEvent::ModelDataChanged(
            ModelId::new(),
        )));
        assert!(a.change_refreshes.is_empty());
        let _ = a.update(Message::ChangesSettled);
        assert_eq!(
            a.change_refreshes,
            [ChangeRefresh {
                models: 1,
                reloaded: Some(open),
                everything: true,
            }]
        );
        assert!(a.search.loading);
    }

    #[tokio::test]
    async fn lagged_subscription_becomes_a_message() {
        use iced::futures::StreamExt;
        let (tx, rx) = tokio::sync::broadcast::channel(2);
        for _ in 0..5 {
            tx.send(EngineEvent::OrganizeChanged).unwrap();
        }
        drop(tx);
        let got: Vec<Message> = event_stream(rx).collect().await;
        assert!(matches!(got[0], Message::EventsLagged(3)), "{got:?}");
        assert_eq!(got.len(), 3);
        assert!(
            got[1..]
                .iter()
                .all(|m| matches!(m, Message::Engine(EngineEvent::OrganizeChanged)))
        );
    }

    #[test]
    fn data_for_another_model_is_ignored() {
        let mut a = app();
        let id = open_with_data(&mut a, ModelData::default());
        let other = ModelId::new();
        let data = ModelData {
            notes: "other".into(),
            ..ModelData::default()
        };
        let _ = a.update(Message::Org(Org::DataLoaded(
            other,
            Ok(Some(Box::new(data))),
        )));
        assert_eq!(a.org.data_for(id).map(|d| d.notes.as_str()), Some(""));
    }

    #[test]
    fn t_opens_tag_input_only_in_model_view() {
        let mut a = app();
        let _ = a.update(Message::Org(Org::StartTag));
        assert_eq!(a.org.tag_input, None);
        open_with_data(&mut a, ModelData::default());
        let _ = a.update(Message::Org(Org::StartTag));
        assert_eq!(a.org.tag_input.as_deref(), Some(""));
        // Enter with text keeps the field open for the next tag.
        let _ = a.update(Message::Org(Org::TagInput("pla".into())));
        let _ = a.update(Message::Org(Org::SubmitTag));
        assert_eq!(a.org.tag_input.as_deref(), Some(""));
        // Enter on an empty field closes it.
        let _ = a.update(Message::Org(Org::SubmitTag));
        assert_eq!(a.org.tag_input, None);
    }

    #[test]
    fn n_starts_editing_notes_and_save_shows_them() {
        let mut a = app();
        let data = ModelData {
            notes: "Print *flat*".into(),
            ..ModelData::default()
        };
        let id = open_with_data(&mut a, data);
        assert!(!a.org.notes_md.is_empty());
        let _ = a.update(Message::Org(Org::StartNotes));
        let text = a.org.notes_edit.as_ref().map(text_editor_text);
        assert_eq!(text.as_deref(), Some("Print *flat*"));
        a.org.notes_edit = Some(iced::widget::text_editor::Content::with_text("Brim\n"));
        let _ = a.update(Message::Org(Org::SaveNotes));
        assert!(a.org.notes_edit.is_none());
        assert_eq!(a.org.data_for(id).map(|d| d.notes.as_str()), Some("Brim"));
    }

    fn text_editor_text(c: &iced::widget::text_editor::Content) -> String {
        c.text().trim_end_matches('\n').to_owned()
    }

    #[test]
    fn escape_cancels_editing_before_leaving() {
        let mut a = app();
        open_with_data(&mut a, ModelData::default());
        let _ = a.update(Message::Org(Org::StartNotes));
        let _ = a.update(Message::Escape);
        assert!(a.org.notes_edit.is_none());
        assert!(
            matches!(a.screen, Screen::Model(_)),
            "first Esc only cancels"
        );
        let _ = a.update(Message::Escape);
        assert_eq!(a.screen, Screen::Library);
    }

    #[test]
    fn invalid_source_is_refused_in_words() {
        let mut a = app();
        open_with_data(&mut a, ModelData::default());
        let _ = a.update(Message::Org(Org::StartSource));
        let _ = a.update(Message::Org(Org::SourceInput("ftp://x".into())));
        let _ = a.update(Message::Org(Org::SaveSource));
        assert!(a.error.is_some());
        assert!(
            a.org.source_edit.is_some(),
            "the field stays open to fix it"
        );
    }

    #[test]
    fn collection_delete_needs_confirmation() {
        let mut a = app();
        let c = CollectionId::new();
        let _ = a.update(Message::Org(Org::Lists(Ok(Lists {
            collections: vec![CollectionInfo {
                id: c,
                name: "Desk".into(),
                count: 2,
            }],
            tags: vec![TagCount {
                name: "pla".into(),
                count: 1,
            }],
            ..Lists::default()
        }))));
        let _ = a.update(Message::SelectScope(Scope::Collection(c)));
        // A stray confirm does nothing.
        let _ = a.update(Message::Org(Org::ConfirmDeleteCollection(c)));
        assert_eq!(a.org.collection_edit, None);
        let _ = a.update(Message::Org(Org::AskDeleteCollection(c)));
        assert_eq!(
            a.org.collection_edit,
            Some(CollectionEdit::ConfirmDelete(c))
        );
        let _ = a.update(Message::Escape);
        assert_eq!(a.org.collection_edit, None);
    }

    pub(crate) fn detail(id: ModelId, parts: &[&str]) -> ModelDetail {
        ModelDetail {
            id,
            library_id: LibraryId::new(),
            name: "Bin".into(),
            rel_path: "bins/bin".into(),
            kind: ModelKind::Folder,
            number: Some(1),
            created_at: 0,
            missing_since: None,
            parts: parts
                .iter()
                .map(|p| PartInfo {
                    id: printdex_core::PartId::new(),
                    rel_path: format!("bins/bin/{p}"),
                    format: printdex_core::PrintableFormat::Stl,
                    size: 10,
                    dims: None,
                    triangles: None,
                    material: None,
                    fit: None,
                    too_big_for: vec![],
                })
                .collect(),
            assets: vec![],
            fit: vec![],
        }
    }

    fn library(name: &str) -> Library {
        Library {
            id: LibraryId::new(),
            path: PathBuf::from("/srv").join(name),
            display_name: name.into(),
            kind: printdex_core::LibraryKind::Local,
            change_mode: printdex_core::ChangeMode::Auto,
            sidecar_enabled: false,
            last_full_scan_at: None,
            read_only: false,
            folder_count: None,
        }
    }

    /// One library's watcher stopping names that library, not the whole
    /// monitor (#165).
    #[test]
    fn library_watcher_stop_names_the_library() {
        let lib = library("Bins");
        let text = task_stopped_text(TaskName::LibraryWatcher(lib.id), &[lib]);
        assert!(
            text.starts_with("Watching Bins for changes stopped"),
            "{text}"
        );
        let gone = task_stopped_text(TaskName::LibraryWatcher(LibraryId::new()), &[]);
        assert!(gone.contains("a removed library"), "{gone}");
    }

    /// Moving into a library the last scan found read-only says so in
    /// the dialog, with Move off, before anything is tried (#198).
    #[test]
    fn move_into_read_only_library_is_refused_in_the_dialog() {
        use crate::files::{Dialog, Fx};
        let mut a = app();
        let lib = Library {
            read_only: true,
            ..library("NAS")
        };
        a.libraries.push(lib.clone());
        let h = hit("orc");
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::Select(h.id));
        let _ = a.update(Message::Files(Fx::MovePicked(Some(lib.path.join("Bins")))));
        match &a.files.dialog {
            Some(Dialog::Move { error, folder, .. }) => {
                assert_eq!(folder, "Bins");
                assert_eq!(error.as_deref(), Some(t("files-error-read-only").as_str()));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn selection_view_is_linear() {
        let mut a = app();
        let hits: Vec<ModelHit> = (0..5_000).map(|i| hit(&format!("m{i:04}"))).collect();
        deliver(&mut a, hits.clone());
        let _ = a.update(Message::Files(crate::files::Fx::SelectAll));
        assert_eq!(a.files.picked.len(), 5_000);
        // What the grid and the selection bar ask on each frame. With a
        // linear `picked` this was 20 x 12.5M comparisons.
        let start = std::time::Instant::now();
        for _ in 0..20 {
            assert!(!a.targets_read_only());
            assert!(hits.iter().all(|h| a.picked(h.id)));
        }
        let took = start.elapsed();
        assert!(took < std::time::Duration::from_millis(250), "{took:?}");
    }

    #[test]
    fn selection_read_only_is_stored_and_follows_changes() {
        let mut a = app();
        let (mut ro, rw) = (library("Locked"), library("Open"));
        ro.read_only = true;
        let ro_id = ro.id;
        let _ = a.update(Message::Libraries(Ok((
            vec![ro.clone(), rw.clone()],
            Default::default(),
        ))));
        let mut hits: Vec<ModelHit> = ["a", "b", "c"].into_iter().map(hit).collect();
        for h in &mut hits {
            h.library_id = rw.id;
        }
        hits[2].library_id = ro.id;
        deliver(&mut a, hits.clone());
        let _ = a.update(Message::Select(hits[0].id));
        with_mods(&mut a, keyboard::Modifiers::COMMAND);
        let _ = a.update(Message::Select(hits[1].id));
        assert!(!a.files.picked_read_only);
        // A read-only library's model joins the selection ...
        let _ = a.update(Message::Select(hits[2].id));
        assert!(a.files.picked_read_only);
        assert!(a.targets_read_only());
        // ... and leaves it.
        let _ = a.update(Message::Select(hits[2].id));
        assert!(!a.files.picked_read_only);
        // The library's state changes under the selection.
        let mut locked = rw.clone();
        locked.read_only = true;
        let _ = a.update(Message::Engine(EngineEvent::LibraryChanged(locked)));
        assert!(a.files.picked_read_only);
        let _ = a.update(Message::Engine(EngineEvent::LibraryChanged(rw.clone())));
        assert!(!a.files.picked_read_only);
        // New results move a picked model into the read-only library.
        let _ = a.update(Message::Files(crate::files::Fx::SelectAll));
        assert!(a.files.picked_read_only);
        hits[2].library_id = rw.id;
        deliver(&mut a, hits.clone());
        assert!(!a.files.picked_read_only);
        hits[0].library_id = ro_id;
        deliver(&mut a, hits);
        assert!(a.files.picked_read_only);
        let _ = a.update(Message::Files(crate::files::Fx::ClearSelection));
        assert!(!a.files.picked_read_only);
    }

    #[test]
    fn read_only_library_turns_file_actions_off() {
        let mut a = app();
        let (mut ro, rw) = (library("Locked"), library("Open"));
        ro.read_only = true;
        let (mut in_ro, mut in_rw) = (hit("a"), hit("b"));
        in_ro.library_id = ro.id;
        in_rw.library_id = rw.id;
        a.libraries = vec![ro, rw];
        deliver(&mut a, vec![in_ro.clone(), in_rw.clone()]);
        a.selected = Some(in_rw.id);
        assert!(!a.targets_read_only());
        a.selected = Some(in_ro.id);
        assert!(a.targets_read_only());
        // One model in a read-only library is enough.
        a.set_picked([in_rw.id, in_ro.id]);
        assert!(a.targets_read_only());
        a.set_picked([in_rw.id]);
        assert!(!a.targets_read_only());
        // And the actions do nothing there.
        a.set_picked([in_ro.id]);
        let _ = a.update(Message::Files(crate::files::Fx::AskTrash));
        assert!(a.files.dialog.is_none());
    }

    #[test]
    fn monitor_events_mark_libraries_offline_and_back() {
        let mut a = app();
        let lib = library("NAS");
        a.libraries.push(lib.clone());
        let _ = a.update(Message::Engine(EngineEvent::LibraryOffline(lib.id)));
        assert!(a.offline.contains_key(&lib.id));
        let _ = a.update(Message::Engine(EngineEvent::LibraryOnline(lib.id)));
        assert!(!a.offline.contains_key(&lib.id));
    }

    #[test]
    fn offline_library_is_marked_and_kept() {
        let mut a = app();
        let lib = library("NAS");
        let h = ModelHit {
            library_id: lib.id,
            ..hit("orc")
        };
        a.libraries.push(lib.clone());
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::Status(lib.id, Ok(LibraryStatus::Offline), true));
        assert!(a.offline.contains_key(&lib.id));
        assert!(a.scans.is_empty(), "no scan of an offline library");
        assert_eq!(a.libraries.len(), 1);
        assert_eq!(a.search.cards(), vec![&h]);
        assert_eq!(a.error, None);
    }

    #[test]
    fn rescan_of_offline_library_shows_offline_not_error() {
        let mut a = app();
        let lib = library("NAS");
        a.libraries.push(lib.clone());
        let _ = a.update(Message::ScanDone(
            lib.id,
            Err(Arc::new(CoreError::LibraryOffline(lib.path.clone()))),
        ));
        assert_eq!(a.error, None);
        assert!(a.offline.contains_key(&lib.id));
        let other = library("USB");
        a.libraries.push(other.clone());
        let _ = a.update(Message::Engine(EngineEvent::ScanFailed {
            library: other.id,
            error: Arc::new(CoreError::LibraryOffline(other.path.clone())),
        }));
        assert_eq!(a.error, None);
        assert!(a.offline.contains_key(&other.id));
    }

    #[test]
    fn retry_brings_library_back() {
        let mut a = app();
        let lib = library("NAS");
        a.libraries.push(lib.clone());
        let _ = a.update(Message::Status(lib.id, Ok(LibraryStatus::Offline), false));
        let since = a.offline[&lib.id].clone();
        // A second offline report keeps the first time.
        let _ = a.update(Message::Status(lib.id, Ok(LibraryStatus::Offline), false));
        assert_eq!(a.offline[&lib.id], since);
        let _ = a.update(Message::Status(lib.id, Ok(LibraryStatus::Online), true));
        assert!(!a.offline.contains_key(&lib.id));
        assert!(a.scans.contains_key(&lib.id));
    }

    #[test]
    fn remove_requires_confirmation() {
        let mut a = app();
        let lib = library("NAS");
        a.libraries.push(lib.clone());
        // Without the confirmation showing, nothing is removed.
        let task = a.update(Message::ConfirmRemove(lib.id));
        assert_eq!(task.units(), 0);
        let _ = a.update(Message::AskRemove(lib.id));
        assert_eq!(a.confirm_remove, Some(lib.id));
        let _ = a.update(Message::Escape);
        assert_eq!(a.confirm_remove, None);
        assert_eq!(a.screen, Screen::Library);
        let _ = a.update(Message::AskRemove(lib.id));
        let _ = a.update(Message::ConfirmRemove(LibraryId::new()));
        assert_eq!(a.confirm_remove, None);
        // The engine's event drops it from the sidebar.
        let _ = a.update(Message::Engine(EngineEvent::LibraryRemoved(lib.id)));
        assert!(a.libraries.is_empty());
    }

    #[test]
    fn rename_library_updates_sidebar() {
        let mut a = app();
        let lib = library("NAS");
        a.libraries.push(lib.clone());
        let _ = a.update(Message::StartRename(lib.id));
        assert_eq!(a.renaming, Some((lib.id, "NAS".into())));
        let _ = a.update(Message::RenameInput("NAS prints".into()));
        let _ = a.update(Message::CommitRename);
        assert_eq!(a.renaming, None);
        let renamed = Library {
            display_name: "NAS prints".into(),
            ..lib.clone()
        };
        let _ = a.update(Message::Engine(EngineEvent::LibraryRenamed(renamed)));
        assert_eq!(a.library(lib.id).unwrap().display_name, "NAS prints");
    }

    #[test]
    fn changing_colour_theme_saves_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = App::new(Options {
            config_dir: Some(dir.path().to_path_buf()),
            ..Options::in_memory(PathBuf::from("/nonexistent"))
        });
        let s = Settings {
            color_theme: ColorTheme::Cobalt,
            ..a.settings
        };
        let task = a.update(Message::SettingsChanged(s));
        assert_eq!(a.color_theme(), ColorTheme::Cobalt);
        assert_eq!(
            a.target_palette(),
            Palette::new(ColorTheme::Cobalt, a.mode(), Surface::Solid)
        );
        assert!(task.units() > 0, "a save was started");
        // Without a config folder nothing is written.
        let mut b = app();
        assert_eq!(b.update(Message::SettingsChanged(s)).units(), 0);
    }

    #[test]
    fn system_mode_follows_os() {
        let mut a = app();
        let s = Settings {
            mode: ThemeMode::Dark,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(s));
        let _ = a.update(Message::SystemMode(iced::theme::Mode::Light));
        assert_eq!(a.mode(), Mode::Dark);
        let s = Settings {
            mode: ThemeMode::System,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(s));
        assert_eq!(a.mode(), Mode::Light);
        let _ = a.update(Message::SystemMode(iced::theme::Mode::Dark));
        assert_eq!(a.mode(), Mode::Dark);
    }

    #[test]
    fn whatever_appears_gets_its_entrance() {
        use crate::motion::Cue;
        let mut a = app();
        let t0 = std::time::Instant::now();
        let _ = a.update(Message::SelectScope(Scope::Smart(
            printdex_core::Smart::NeverPrinted,
        )));
        assert!(a.motion.animating(t0), "the sidebar wash cross-fades");
        let _ = a.update(Message::ToggleFilterMenu);
        assert!(a.filter_menu);
        assert!(
            a.motion.appear(Cue::FilterBar) < 1.0,
            "the filter bar fades in"
        );
        let _ = a.update(Message::Frame(t0 + std::time::Duration::from_secs(1)));
        assert_eq!(a.motion.appear(Cue::FilterBar), 1.0);
        assert!(
            !a.motion.animating(a.motion.now),
            "and then stops asking for frames"
        );
    }

    #[test]
    fn chips_combine_with_text() {
        let mut a = app();
        let _ = a.update(Message::SearchChanged("bin".into()));
        let _ = a.update(Message::ToggleChip(Chip::Format(
            printdex_core::PrintableFormat::ThreeMf,
        )));
        assert_eq!(a.search.query.text, "bin");
        assert_eq!(
            a.search.query.filter.formats,
            vec![printdex_core::PrintableFormat::ThreeMf]
        );
        assert!(a.search.loading);
        let _ = a.update(Message::ToggleChip(Chip::Format(
            printdex_core::PrintableFormat::ThreeMf,
        )));
        assert!(a.search.query.filter.is_empty());
    }

    #[test]
    fn chips_survive_scope_change() {
        let mut a = app();
        let _ = a.update(Message::ToggleChip(Chip::MultiPart(true)));
        let _ = a.update(Message::SelectScope(Scope::Library(LibraryId::new())));
        assert_eq!(a.chips, vec![Chip::MultiPart(true)]);
        assert_eq!(a.search.query.filter.multi_part, Some(true));
    }

    #[test]
    fn theme_change_cross_fades() {
        let mut a = app();
        let before = a.palette();
        let s = Settings {
            color_theme: ColorTheme::Iris,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(s));
        // Right after the change the old colours still show...
        assert_eq!(a.palette().t.accent, before.t.accent);
        assert!(a.motion.animating(a.motion.now));
        // ...and the new ones once the fade is over.
        let _ = a.update(Message::Frame(a.motion.now + crate::motion::THEME));
        assert_eq!(a.palette(), a.target_palette());
    }

    #[test]
    fn list_mode_moves_by_row() {
        let mut a = app();
        let hits: Vec<_> = (0..12).map(|i| hit(&format!("m{i}"))).collect();
        deliver(&mut a, hits.clone());
        let s = Settings {
            view: ViewMode::List,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(s));
        let _ = a.update(Message::Nav(Move::Down));
        let _ = a.update(Message::Nav(Move::Down));
        assert_eq!(a.selected, Some(hits[1].id));
        let _ = a.update(Message::OpenSelected);
        assert_eq!(a.screen, Screen::Model(hits[1].id));
    }

    #[test]
    fn scroll_requests_visible_models() {
        let mut a = app();
        // One library's loose models: one section.
        let lib = LibraryId::new();
        let hits: Vec<ModelHit> = (0..300).map(|i| hit_at(lib, &format!("m{i:03}"))).collect();
        deliver(&mut a, hits.clone());
        let first = ThumbTarget::Model(hits[0].id);
        let last = ThumbTarget::Model(hits[299].id);
        let seen = a.visible_thumbnails();
        assert_eq!(seen.first(), Some(&first), "reading order");
        assert!(!seen.contains(&last));
        // Scrolled to the end.
        let _ = a.update(Message::Scrolled(GridViewport {
            offset: a.layout().height() + 2.0 * GRID_PAD_Y - 600.0,
            height: 600.0,
        }));
        let seen = a.visible_thumbnails();
        assert!(seen.contains(&last));
        assert!(!seen.contains(&first));
        assert!(seen.len() < 60, "only what is on screen ({})", seen.len());
    }

    #[test]
    fn ready_event_swaps_placeholder() {
        let mut a = app();
        let hits = vec![hit("a"), hit("b")];
        deliver(&mut a, hits.clone());
        let t = ThumbTarget::Model(hits[0].id);
        assert!(a.thumbs.pending(t));
        let _ = a.update(Message::Engine(EngineEvent::ThumbnailReady {
            target: t,
            source: printdex_core::ThumbSource::File("/cache/p00.png".into()),
            kind: printdex_core::ThumbKind::Render,
            print_in: None,
        }));
        assert!(matches!(
            a.thumbs.get(t),
            Some(crate::thumbs::Thumb::Ready { .. })
        ));
        let wanted = a.thumbs.request_for(a.visible_thumbnails());
        assert_eq!(wanted, Some(vec![ThumbTarget::Model(hits[1].id)]));
    }

    #[test]
    fn missing_thumb_keeps_placeholder() {
        let mut a = app();
        let hits = vec![hit("a")];
        deliver(&mut a, hits.clone());
        let t = ThumbTarget::Model(hits[0].id);
        let _ = a.update(Message::Engine(EngineEvent::ThumbnailFailed {
            target: t,
            reason: printdex_core::ThumbFailure::TooLarge,
        }));
        assert!(matches!(
            a.thumbs.get(t),
            Some(crate::thumbs::Thumb::Failed(
                printdex_core::ThumbFailure::TooLarge
            ))
        ));
        assert!(!a.thumbs.pending(t), "not asked for again");
    }

    #[test]
    fn model_view_requests_parts() {
        let mut a = app();
        let id = ModelId::new();
        let _ = a.update(Message::OpenModel(id));
        assert!(a.visible_thumbnails().is_empty());
        let d = detail(id, &["a.stl", "b.stl", "c.stl"]);
        let parts: Vec<ThumbTarget> = d.parts.iter().map(|p| ThumbTarget::Part(p.id)).collect();
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(d))));
        let _ = a.update(Message::SelectPart(2));
        let seen = a.visible_thumbnails();
        assert_eq!(seen[0], parts[2], "selected part first");
        for p in &parts {
            assert!(seen.contains(p));
        }
    }

    #[test]
    fn forget_requires_confirmation() {
        let mut a = app();
        let id = ModelId::new();
        let _ = a.update(Message::OpenModel(id));
        let d = ModelDetail {
            missing_since: Some(1),
            ..detail(id, &["a.stl"])
        };
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(d))));
        // Without asking first, Forget does nothing.
        let _ = a.update(Message::Org(Org::ConfirmForget(id)));
        assert!(!a.org.confirm_forget);
        let _ = a.update(Message::Org(Org::AskForget));
        assert!(a.org.confirm_forget);
        // Esc backs out of the question, not out of the model.
        let _ = a.update(Message::Escape);
        assert!(!a.org.confirm_forget);
        assert!(matches!(a.model, Some(ModelView::Loaded { .. })));
        let _ = a.update(Message::Org(Org::AskForget));
        let _ = a.update(Message::Org(Org::ConfirmForget(id)));
        assert!(!a.org.confirm_forget, "asked once, done");
    }

    /// Builds the whole window, as iced does every frame.
    fn build_view(a: &App) {
        let _ = crate::view::view(a);
    }

    #[test]
    fn deleted_selected_model_clears_selection() {
        // The model's detail comes back empty.
        let mut a = app();
        a.boot = Boot::Ready;
        let h = hit("orc");
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::Select(h.id));
        let _ = a.update(Message::OpenModel(h.id));
        let _ = a.update(Message::ModelLoaded(h.id, Ok(None)));
        assert_eq!(a.selected, None);
        assert_eq!(a.model, Some(ModelView::Missing(h.id)), "notice stays");
        build_view(&a);
        let _ = a.update(Message::Escape);
        assert_eq!(a.selected, None);
        build_view(&a);

        // Its data comes back empty.
        let mut a = app();
        a.boot = Boot::Ready;
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::Select(h.id));
        let _ = a.update(Message::OpenModel(h.id));
        let _ = a.update(Message::Org(Org::DataLoaded(h.id, Ok(None))));
        assert_eq!(a.selected, None);
        build_view(&a);

        // Its library is removed.
        let mut a = app();
        a.boot = Boot::Ready;
        let lib = Library {
            id: h.library_id,
            ..library("NAS")
        };
        a.libraries.push(lib.clone());
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::Select(h.id));
        let _ = a.update(Message::Engine(EngineEvent::LibraryRemoved(lib.id)));
        assert_eq!(a.selected, None);
        build_view(&a);

        // Removing another library keeps it.
        let mut a = app();
        a.boot = Boot::Ready;
        a.libraries.push(lib.clone());
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::Select(h.id));
        let _ = a.update(Message::Engine(EngineEvent::LibraryRemoved(
            LibraryId::new(),
        )));
        assert_eq!(a.selected, Some(h.id));

        // An empty result for a model that is not selected changes nothing.
        let other = hit("goblin");
        let _ = a.update(Message::OpenModel(other.id));
        let _ = a.update(Message::Select(h.id));
        let _ = a.update(Message::ModelLoaded(other.id, Ok(None)));
        assert_eq!(a.selected, Some(h.id));
    }

    /// Removing the library of the open model leaves the model view
    /// (#165); removing another one doesn't.
    #[test]
    fn removing_the_open_models_library_closes_it() {
        let mut a = app();
        a.boot = Boot::Ready;
        let id = ModelId::new();
        let d = detail(id, &[]);
        let lib = d.library_id;
        let _ = a.update(Message::OpenModel(id));
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(d))));
        let _ = a.update(Message::Engine(EngineEvent::LibraryRemoved(
            LibraryId::new(),
        )));
        assert!(matches!(a.screen, Screen::Model(_)));
        let _ = a.update(Message::Engine(EngineEvent::LibraryRemoved(lib)));
        assert_eq!(a.screen, Screen::Library);
        assert!(a.model.is_none());
    }

    #[test]
    fn view_builds_for_odd_states() {
        // No libraries at all.
        let mut a = app();
        a.boot = Boot::Ready;
        assert!(a.libraries.is_empty());
        build_view(&a);
        deliver(&mut a, vec![]);
        build_view(&a);
        // A model with no parts.
        let id = ModelId::new();
        let _ = a.update(Message::OpenModel(id));
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(detail(id, &[])))));
        assert!(matches!(a.model, Some(ModelView::Loaded { part: 0, .. })));
        build_view(&a);
        let _ = a.update(Message::SelectPart(0));
        let _ = a.update(Message::Nav(Move::Right));
        let _ = a.update(Message::OpenPart);
        build_view(&a);
        // A window shrunk to one pixel, on each screen.
        let _ = a.update(Message::WindowResized(Size::new(1.0, 1.0)));
        build_view(&a);
        let _ = a.update(Message::Back);
        deliver(&mut a, vec![hit("a"), hit("b")]);
        let _ = a.update(Message::Nav(Move::Down));
        build_view(&a);
        let _ = a.update(Message::OpenSettings);
        build_view(&a);
        let _ = a.update(Message::WindowResized(Size::new(0.0, 0.0)));
        build_view(&a);
    }

    #[test]
    fn forgotten_model_closes_its_view() {
        let mut a = app();
        let id = ModelId::new();
        let _ = a.update(Message::OpenModel(id));
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(detail(id, &["a.stl"])))));
        let _ = a.update(Message::Engine(EngineEvent::ModelForgotten(id)));
        assert!(a.model.is_none());
    }

    #[test]
    fn change_mode_saved_per_library() {
        let mut a = app();
        let lib = library("NAS");
        let other = library("Desk");
        a.libraries.push(lib.clone());
        a.libraries.push(other.clone());
        let changed = Library {
            change_mode: printdex_core::ChangeMode::Every(60),
            kind: printdex_core::LibraryKind::Network,
            ..lib.clone()
        };
        let _ = a.update(Message::Engine(EngineEvent::LibraryChanged(changed)));
        assert_eq!(
            a.libraries[0].change_mode,
            printdex_core::ChangeMode::Every(60)
        );
        assert_eq!(a.libraries[1].change_mode, printdex_core::ChangeMode::Auto);
        assert_eq!(
            crate::view::settings::change_summary(&a.libraries[0], &a.libraries),
            "Network share, checked every 60 minutes"
        );
        assert_eq!(
            crate::view::settings::change_summary(&a.libraries[1], &a.libraries),
            "Local folder, watched for changes"
        );
        let shares = Library {
            kind: printdex_core::LibraryKind::Network,
            ..other
        };
        assert_eq!(
            crate::view::settings::change_summary(&shares, std::slice::from_ref(&shares)),
            "Network share, checked every 15 minutes"
        );
        assert_eq!(
            crate::view::settings::summary_for(
                &a.libraries[1],
                printdex_core::WatchMode::TooManyFolders {
                    folders: 900,
                    limit: 1000
                }
            ),
            "Local folder, checking every 15 minutes (too many folders to watch)"
        );
        assert_eq!(crate::view::settings::mode_choices().len(), 6);
    }

    #[test]
    fn opening_model_loads_detail() {
        let mut a = app();
        let id = ModelId::new();
        let _ = a.update(Message::OpenModel(id));
        assert_eq!(a.model, Some(ModelView::Loading(id)));
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(detail(id, &["a.stl"])))));
        assert!(matches!(a.model, Some(ModelView::Loaded { part: 0, .. })));
    }

    #[test]
    fn detail_for_other_model_is_ignored() {
        let mut a = app();
        let (first, second) = (ModelId::new(), ModelId::new());
        let _ = a.update(Message::OpenModel(first));
        let _ = a.update(Message::OpenModel(second));
        let _ = a.update(Message::ModelLoaded(
            first,
            Ok(Some(detail(first, &["a.stl"]))),
        ));
        assert_eq!(a.model, Some(ModelView::Loading(second)));
    }

    #[test]
    fn missing_model_shows_notice() {
        let mut a = app();
        let id = ModelId::new();
        let _ = a.update(Message::OpenModel(id));
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(detail(id, &["a.stl"])))));
        // A rescan removed it while it was on screen.
        let _ = a.update(Message::ModelLoaded(id, Ok(None)));
        assert_eq!(a.model, Some(ModelView::Missing(id)));
        let _ = a.update(Message::Escape);
        assert_eq!(a.screen, Screen::Library);
        assert_eq!(a.model, None);
    }

    #[test]
    fn selecting_part_updates_caption() {
        let mut a = app();
        let id = ModelId::new();
        let _ = a.update(Message::OpenModel(id));
        let _ = a.update(Message::ModelLoaded(
            id,
            Ok(Some(detail(id, &["a.stl", "b.stl", "c.stl"]))),
        ));
        assert_eq!(a.current_part().unwrap().rel_path, "bins/bin/a.stl");
        let _ = a.update(Message::SelectPart(2));
        assert_eq!(a.current_part().unwrap().rel_path, "bins/bin/c.stl");
        let _ = a.update(Message::Nav(Move::Left));
        assert_eq!(a.current_part().unwrap().rel_path, "bins/bin/b.stl");
        let _ = a.update(Message::SelectPart(9));
        assert_eq!(a.current_part().unwrap().rel_path, "bins/bin/b.stl");
        // A reload keeps the selected part.
        let _ = a.update(Message::ModelLoaded(
            id,
            Ok(Some(detail(id, &["a.stl", "b.stl", "c.stl"]))),
        ));
        assert_eq!(a.current_part().unwrap().rel_path, "bins/bin/b.stl");
    }

    #[test]
    fn ctrl_comma_opens_settings() {
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character(",".into()),
            modified_key: keyboard::Key::Character(",".into()),
            physical_key: key::Physical::Code(key::Code::Comma),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::COMMAND,
            text: None,
            repeat: false,
        });
        let msg = on_event(event, event::Status::Ignored, window::Id::unique());
        assert!(matches!(msg, Some(Message::OpenSettings)));
    }

    #[test]
    fn settings_mode_wins_over_system() {
        let mut a = app();
        let _ = a.update(Message::SystemMode(iced::theme::Mode::Dark));
        let s = Settings {
            mode: ThemeMode::Light,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(s));
        assert_eq!(a.mode(), Mode::Light);
    }

    #[test]
    fn changing_sort_reruns_search() {
        let mut a = app();
        deliver(&mut a, vec![]);
        let s = Settings {
            sort: printdex_core::SortOrder::RecentlyAdded,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(s));
        assert!(a.search.loading);
        assert_eq!(a.search.query.sort, printdex_core::SortOrder::RecentlyAdded);
    }

    #[test]
    fn glass_needs_transparent_window_and_translucency() {
        let mut a = App::new(Options {
            glass_window: true,
            ..Options::in_memory(PathBuf::from("/nonexistent"))
        });
        assert_eq!(a.surface(), Surface::Glass);
        let s = Settings {
            translucency: Translucency::Off,
            ..a.settings
        };
        let _ = a.update(Message::SettingsChanged(s));
        assert_eq!(a.surface(), Surface::Solid);
        assert_eq!(app().surface(), Surface::Solid);
    }

    pub(crate) fn key(c: &str, modifiers: keyboard::Modifiers) -> Option<Message> {
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character(c.into()),
            modified_key: keyboard::Key::Character(c.into()),
            physical_key: key::Physical::Code(key::Code::KeyL),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        });
        on_event(event, event::Status::Ignored, window::Id::unique())
    }

    pub(crate) fn petg_data() -> printdex_core::ModelData {
        use printdex_core::{Material, PrintSettings, Recipe};
        printdex_core::ModelData {
            recipe: Some(Recipe {
                settings: PrintSettings {
                    material: Some(Material::Petg),
                    layer_mm: Some(0.2),
                    printer: Some("Prusa MK4".into()),
                    ..PrintSettings::default()
                },
                ..Recipe::default()
            }),
            ..printdex_core::ModelData::default()
        }
    }

    /// An app showing a model whose recipe is PETG at 0.20 mm.
    pub(crate) fn model_open(a: &mut App) -> ModelId {
        let id = ModelId::new();
        let _ = a.update(Message::OpenModel(id));
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(detail(id, &["a.stl"])))));
        let _ = a.update(Message::Org(crate::org::Org::DataLoaded(
            id,
            Ok(Some(Box::new(petg_data()))),
        )));
        id
    }

    #[test]
    fn l_opens_log_form() {
        assert!(matches!(
            key("l", keyboard::Modifiers::empty()),
            Some(Message::Prints(Pr::OpenLog))
        ));
        let mut a = app();
        model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let f = a.prints.form.as_ref().expect("form open");
        assert_eq!(f.mode, crate::log_form::FormMode::Log);
        assert!(f.prefilled);
        assert_eq!(f.material, "PETG");
        assert_eq!(f.layer, "0.20");
    }

    #[test]
    fn l_does_nothing_in_the_library() {
        let mut a = app();
        let _ = a.update(Message::Prints(Pr::OpenLog));
        assert!(a.prints.form.is_none());
    }

    #[test]
    fn cancel_discards() {
        let mut a = app();
        model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let _ = a.update(Message::Prints(Pr::Input(
            crate::prints::Input::Printer,
            "Voron".into(),
        )));
        // Esc closes the form first, and stays in the model view.
        let _ = a.update(Message::Escape);
        assert!(a.prints.form.is_none());
        assert!(matches!(a.screen, Screen::Model(_)));
        let _ = a.update(Message::Prints(Pr::OpenLog));
        assert_eq!(a.prints.form.as_ref().unwrap().printer, "Prusa MK4");
    }

    #[tokio::test]
    async fn ctrl_enter_saves_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path()).await.unwrap();
        let mut a = app();
        let _ = a.update(Message::Booted(Ok(engine)));
        model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        // No outcome picked yet: Save names the missing choice.
        let _ = a.update(Message::SaveShortcut);
        assert!(!a.prints.saving);
        let f = a.prints.form.as_ref().unwrap();
        assert!(crate::prints::has_error(f, crate::log_form::Field::Outcome));
        let _ = a.update(Message::Prints(Pr::Outcome(AttemptResult::Failed)));
        assert!(a.prints.form.as_ref().unwrap().error.is_none());
        let _ = a.update(Message::SaveShortcut);
        assert!(a.prints.saving, "save dispatched");
        // A second Ctrl+Enter while saving does nothing.
        let _ = a.update(Message::SaveShortcut);
        assert!(a.prints.saving);
    }

    #[tokio::test]
    async fn invalid_form_shows_error_and_stays_open() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path()).await.unwrap();
        let mut a = app();
        let _ = a.update(Message::Booted(Ok(engine)));
        model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let _ = a.update(Message::Prints(Pr::Outcome(AttemptResult::Success)));
        let _ = a.update(Message::Prints(Pr::Input(
            crate::prints::Input::Bed,
            "180".into(),
        )));
        let _ = a.update(Message::SaveShortcut);
        assert!(!a.prints.saving);
        let f = a.prints.form.as_ref().unwrap();
        assert!(crate::prints::has_error(f, crate::log_form::Field::Bed));
        assert!(!f.settings_folded(), "a setting in error is shown");
    }

    #[tokio::test]
    async fn save_closes_form_and_reloads() {
        let mut a = app();
        model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let attempt = printdex_core::AttemptId::new();
        let _ = a.update(Message::Prints(Pr::Saved(Ok(Some((
            attempt,
            "Attempt 4 saved".into(),
        ))))));
        assert!(a.prints.form.is_none());
        assert_eq!(a.prints.fresh, Some(attempt));
        assert_eq!(a.prints.toast.as_deref(), Some("Attempt 4 saved"));
    }

    #[tokio::test]
    async fn log_from_another_screen_returns_there_after_save() {
        let mut a = app();
        let id = ModelId::new();
        let _ = a.update(Message::Prints(Pr::LogFrom(id, Screen::Filament)));
        assert_eq!(a.screen, Screen::Model(id));
        assert!(a.prints.form.is_none(), "waits for the model's data");
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(detail(id, &["a.stl"])))));
        let _ = a.update(Message::Org(crate::org::Org::DataLoaded(
            id,
            Ok(Some(Box::new(petg_data()))),
        )));
        let f = a.prints.form.as_ref().expect("the log opens");
        assert_eq!(f.material, "PETG", "prefilled from the recipe");
        let attempt = printdex_core::AttemptId::new();
        let _ = a.update(Message::Prints(Pr::Saved(Ok(Some((
            attempt,
            "Attempt 1 saved".into(),
        ))))));
        assert_eq!(a.screen, Screen::Filament, "back where it started");
        // Logged from the model page itself: it stays.
        let mut a = app();
        model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let _ = a.update(Message::Prints(Pr::Saved(Ok(Some((
            attempt,
            "Attempt 1 saved".into(),
        ))))));
        assert!(matches!(a.screen, Screen::Model(_)));
    }

    #[tokio::test]
    async fn log_from_queue_page_comes_back_with_its_toast() {
        use crate::queue_ui::{PageData, PageMsg, Qu};
        let mut a = app();
        let h = hit("bin");
        let id = h.id;
        let _ = a.update(Message::OpenQueue);
        let seq = a.queue.board.seq;
        let item = printdex_core::QueueItem {
            entry: printdex_core::QueueEntry {
                model: id,
                wanted: 2,
                position: 1.0,
                parts: vec![],
                note: String::new(),
                added_at: 0,
                done_at: None,
                updated_at: 0,
            },
            place: 1,
            left: 2,
            counted: 0,
            hit: h,
            offline: false,
            minutes_per_print: Some(15),
            grams_per_print: None,
        };
        let data = PageData {
            items: vec![item],
            stock: vec![],
            done: vec![],
            printed_week: 0,
        };
        let _ = a.update(Qu::Page(PageMsg::Loaded(seq, Ok(data))).into());
        // L logs the cursor's entry.
        let _ = a.update(Message::Nav(Move::Down));
        assert_eq!(a.queue.board.cursor, Some(id));
        let _ = a.update(Message::Prints(Pr::OpenLog));
        assert_eq!(a.screen, Screen::Model(id));
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(detail(id, &["a.stl"])))));
        let _ = a.update(Message::Org(crate::org::Org::DataLoaded(
            id,
            Ok(Some(Box::new(petg_data()))),
        )));
        assert!(a.prints.form.is_some(), "the log opens");
        let attempt = printdex_core::AttemptId::new();
        let _ = a.update(Message::Prints(Pr::Saved(Ok(Some((
            attempt,
            "Attempt 1 saved".into(),
        ))))));
        assert_eq!(a.screen, Screen::Queue, "back on the queue");
        assert_eq!(a.prints.toast.as_deref(), Some("Attempt 1 saved"));
        let _ = crate::view::view(&a);
    }

    #[tokio::test]
    async fn opened_from_queue_back_returns_but_a_save_stays() {
        let mut a = app();
        let id = ModelId::new();
        let _ = a.update(Message::OpenQueue);
        let _ = a.update(crate::queue_ui::PageMsg::Open(id).into());
        assert_eq!(a.screen, Screen::Model(id));
        let _ = a.update(Message::ModelLoaded(id, Ok(Some(detail(id, &["a.stl"])))));
        let _ = a.update(Message::Org(crate::org::Org::DataLoaded(
            id,
            Ok(Some(Box::new(petg_data()))),
        )));
        let _ = a.update(Message::Prints(Pr::OpenLog));
        assert!(a.prints.form.is_some());
        let _ = a.update(Message::Prints(Pr::Saved(Ok(Some((
            printdex_core::AttemptId::new(),
            "Attempt 1 saved".into(),
        ))))));
        assert_eq!(a.screen, Screen::Model(id), "a log saved here stays here");
        let _ = a.update(Message::Back);
        assert_eq!(a.screen, Screen::Queue, "Back still returns to the queue");
    }

    #[test]
    fn alt_arrows_reorder_on_the_queue_page() {
        use crate::queue_ui::{QKey, Qu};
        let event = Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(key::Named::ArrowUp),
            modified_key: keyboard::Key::Named(key::Named::ArrowUp),
            physical_key: key::Physical::Code(key::Code::ArrowUp),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::ALT,
            text: None,
            repeat: false,
        });
        let msg = on_event(event, event::Status::Ignored, window::Id::unique());
        assert!(matches!(msg, Some(Message::Queue(Qu::Key(QKey::MoveUp)))));
        // Elsewhere it moves the cursor as ↑ does.
        let a = app();
        assert!(matches!(
            a.route_key(QKey::MoveUp),
            Some(Message::Nav(Move::Up))
        ));
    }

    #[test]
    fn dropped_image_attaches_photo() {
        let mut a = app();
        model_open(&mut a);
        // Nothing to attach to without the form.
        let _ = a.update(Message::Prints(Pr::FileDropped("/tmp/a.png".into())));
        assert!(a.prints.form.is_none());
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let _ = a.update(Message::Prints(Pr::FileDropped("/tmp/a.png".into())));
        let _ = a.update(Message::Prints(Pr::FileDropped("/tmp/model.stl".into())));
        // The pick is checked off the UI thread; what passes is attached.
        let _ = a.update(Message::Prints(Pr::PhotosChecked(
            vec![PathBuf::from("/tmp/a.png")],
            None,
        )));
        assert_eq!(
            a.prints.form.as_ref().unwrap().photos,
            vec![PathBuf::from("/tmp/a.png")]
        );
        // A refused photo is named at once (#208).
        let _ = a.update(Message::Prints(Pr::PhotosChecked(
            Vec::new(),
            Some(Arc::new(printdex_core::CoreError::PhotoTooLarge {
                width: 30_000,
                height: 30_000,
            })),
        )));
        let f = a.prints.form.as_ref().unwrap();
        assert_eq!(f.photos.len(), 1);
        assert!(
            f.error.as_ref().unwrap().1.contains("30000"),
            "{:?}",
            f.error
        );
    }

    fn lib_source(name: &str, mtime_ms: i64) -> printdex_core::SlicedSource {
        printdex_core::SlicedSource {
            path: printdex_core::SourcePath::Library(LibraryId::new(), format!("bins/{name}")),
            file_name: name.into(),
            kind: printdex_mesh::SlicedKind::GcodeThreeMf,
            mtime_ms,
            info: None,
        }
    }

    #[test]
    fn dropping_gcode_picks_it() {
        use printdex_core::{SlicedChoice, SourcePath};
        let mut a = app();
        let id = model_open(&mut a);
        // Nothing to pick for without the form.
        let _ = a.update(Message::Prints(Pr::FileDropped(
            "/tmp/Benchy.gcode.3mf".into(),
        )));
        assert!(a.prints.form.is_none());
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let _ = a.update(Message::Prints(Pr::FileDropped(
            "/tmp/Benchy.GCODE.3mf".into(),
        )));
        let choice = SlicedChoice {
            source: SourcePath::External(PathBuf::from("/tmp/Benchy.GCODE.3mf")),
            plate: None,
        };
        let f = a.prints.form.as_ref().unwrap();
        assert_eq!(f.choice.as_ref(), Some(&choice));
        assert_eq!(f.sliced.len(), 1);
        assert!(f.photos.is_empty());
        // Its read fills the untouched fields.
        let read = printdex_mesh::SlicedSettings {
            layer_mm: Some(0.16),
            ..printdex_mesh::SlicedSettings::default()
        };
        let _ = a.update(Message::Prints(Pr::SlicedRead(
            choice.clone(),
            Ok((read.clone(), None)),
        )));
        let f = a.prints.form.as_ref().unwrap();
        assert_eq!(f.layer, "0.16");
        assert!(f.from_slicer.contains(&crate::log_form::Field::Layer));
        // Other files are neither photos nor sliced files.
        let _ = a.update(Message::Prints(Pr::FileDropped("/tmp/model.stl".into())));
        assert_eq!(
            a.prints.form.as_ref().unwrap().choice.as_ref(),
            Some(&choice)
        );
        // The model's own files arriving later don't undo the drop.
        let _ = a.update(Message::Prints(Pr::SlicedLoaded(
            id,
            vec![lib_source("Benchy.gcode.3mf", 5)],
        )));
        let f = a.prints.form.as_ref().unwrap();
        assert_eq!(f.choice.as_ref(), Some(&choice));
        assert_eq!(f.sliced.len(), 2);
        assert_eq!(f.sliced[0].path, choice.source, "the dropped file first");
        // A read for an earlier pick is dropped.
        let _ = a.update(Message::Prints(Pr::SlicedRead(
            SlicedChoice {
                source: SourcePath::External(PathBuf::from("/tmp/old.gcode")),
                plate: None,
            },
            Ok((
                printdex_mesh::SlicedSettings {
                    layer_mm: Some(0.28),
                    ..read
                },
                None,
            )),
        )));
        assert_eq!(a.prints.form.as_ref().unwrap().layer, "0.16");
    }

    #[test]
    fn dropping_image_still_adds_photo() {
        let mut a = app();
        model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let _ = a.update(Message::Prints(Pr::FileDropped("/tmp/a.png".into())));
        let f = a.prints.form.as_ref().unwrap();
        assert!(f.choice.is_none(), "an image is not a sliced file");
        assert!(f.sliced.is_empty());
        let _ = a.update(Message::Prints(Pr::PhotosChecked(
            vec![PathBuf::from("/tmp/a.png")],
            None,
        )));
        assert_eq!(
            a.prints.form.as_ref().unwrap().photos,
            vec![PathBuf::from("/tmp/a.png")]
        );
    }

    #[test]
    fn sliced_files_preselect_and_none_restores_the_recipe() {
        use crate::log_form::Field;
        let mut a = app();
        let id = model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let newest = lib_source("new.gcode.3mf", 300);
        let _ = a.update(Message::Prints(Pr::SlicedLoaded(
            id,
            vec![newest.clone(), lib_source("old.gcode.3mf", 100)],
        )));
        let f = a.prints.form.as_ref().unwrap();
        let choice = f.choice.clone().expect("the newest is picked");
        assert_eq!(choice.source, newest.path);
        let read = printdex_mesh::SlicedSettings {
            layer_mm: Some(0.16),
            bed_temp: Some(80),
            material: Some("PLA".into()),
            ..printdex_mesh::SlicedSettings::default()
        };
        let _ = a.update(Message::Prints(Pr::SlicedRead(choice, Ok((read, None)))));
        let _ = a.update(Message::Prints(Pr::Input(
            crate::prints::Input::Bed,
            "75".into(),
        )));
        let f = a.prints.form.as_ref().unwrap();
        assert_eq!((f.layer.as_str(), f.material.as_str()), ("0.16", "PLA"));
        assert!(
            !f.from_slicer.contains(&Field::Bed),
            "typed: not the slicer's"
        );
        let _ = crate::view::view(&a);
        let _ = a.update(Message::Prints(Pr::PickSliced(None)));
        let f = a.prints.form.as_ref().unwrap();
        assert_eq!(f.layer, "0.20", "back to the recipe");
        assert_eq!(f.material, "PETG");
        assert_eq!(f.bed, "75", "typed stays");
        assert!(f.choice.is_none() && f.from_slicer.is_empty());
        let _ = crate::view::view(&a);
    }

    #[test]
    fn reopened_draft_drops_a_pick_whose_file_is_gone() {
        use crate::log_form::Field;
        let mut a = app();
        let id = model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let file = lib_source("Benchy.gcode.3mf", 300);
        let _ = a.update(Message::Prints(Pr::SlicedLoaded(id, vec![file.clone()])));
        let choice = a.prints.form.as_ref().unwrap().choice.clone().unwrap();
        let read = printdex_mesh::SlicedSettings {
            layer_mm: Some(0.16),
            ..printdex_mesh::SlicedSettings::default()
        };
        let _ = a.update(Message::Prints(Pr::SlicedRead(choice, Ok((read, None)))));
        a.prints.form.as_mut().unwrap().outcome = Some(AttemptResult::Success);
        assert!(a.prints.close_form(), "kept as a draft");

        // Its file still there: the pick stays.
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let _ = a.update(Message::Prints(Pr::SlicedLoaded(id, vec![file.clone()])));
        let f = a.prints.form.as_ref().unwrap();
        assert_eq!(f.choice.as_ref().map(|c| &c.source), Some(&file.path));
        assert!(a.prints.close_form());

        // Gone (moved or deleted): the pick and what it filled go too.
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let _ = a.update(Message::Prints(Pr::SlicedLoaded(id, Vec::new())));
        let f = a.prints.form.as_ref().unwrap();
        assert!(f.choice.is_none(), "no stale pick");
        assert!(f.sliced_read.is_none());
        assert!(!f.from_slicer.contains(&Field::Layer));
        assert_eq!(f.layer, "0.20", "back to the recipe");
        assert_eq!(f.outcome, Some(AttemptResult::Success), "the draft stays");
    }

    #[test]
    fn material_chip_filters() {
        use crate::filters::MatChip;
        let mut a = app();
        let _ = a.update(Message::ToggleChip(Chip::Material(MatChip::Petg)));
        assert_eq!(
            a.search.query.filter.materials,
            vec![printdex_core::Material::Petg]
        );
        assert!(a.search.loading);
    }
}
