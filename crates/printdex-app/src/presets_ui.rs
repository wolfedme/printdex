//! The Presets page: every slicer preset Printdex keeps history for,
//! grouped slicer › account › kind, with a version panel, alert banners
//! and Settings › Presets (slicer presets design §10, layout A "List with
//! history panel").

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use iced::Task;
use printdex_core::CoreError;
use printdex_core::db::presets::{AlertKind, AlertRow, PresetFilter, PresetListRow};
use printdex_core::ids::{PresetAlertId, PresetId, PresetRootId, PresetVersionId};
use printdex_core::presets::{PresetKind, Slicer};
use printdex_core::presets_api::{
    PresetRootView, PresetVersionView, RestoreOutcome, RestoreTarget, RestoreUndo,
};

use crate::app::{App, Message, Screen};
use crate::i18n::{Arg, t, t_args};

/// How often the page checks whether a slicer runs, while it shows.
pub const RUNNING_POLL: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Debug)]
pub struct PageData {
    pub rows: Vec<PresetListRow>,
    pub alerts: Vec<AlertRow>,
    pub roots: Vec<PresetRootView>,
}

#[derive(Clone, Debug)]
pub struct SettingsData {
    pub roots: Vec<PresetRootView>,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub enum Pm {
    Load,
    Loaded(u64, Result<PageData, Arc<CoreError>>),
    Slicer(Option<Slicer>),
    Kind(Option<PresetKind>),
    /// Only deleted presets, or all of them.
    Deleted(bool),
    Search(String),
    /// Opens a preset's history in the panel.
    Select(PresetId),
    Close,
    History(PresetId, Result<Vec<PresetVersionView>, Arc<CoreError>>),
    /// Picks a version in the timeline.
    Version(PresetVersionId),
    /// Restores the picked version of the open preset.
    Restore,
    /// "Restore all N" on an alert.
    RestoreAlert(PresetAlertId),
    Restored(Result<RestoreOutcome, Arc<CoreError>>),
    Undo,
    HideToast(u64),
    Dismiss(PresetAlertId),
    Reveal,
    /// Checks which slicers run.
    Tick,
    Running(BTreeSet<Slicer>),
    /// The engine raised an alert: a toast points at the page.
    Alerted(AlertRow),
    /// The empty state's link to Settings › Presets.
    OpenSettings,
    // Settings › Presets.
    LoadSettings,
    SettingsLoaded(Result<SettingsData, Arc<CoreError>>),
    AddFolder,
    FolderPicked(Option<PathBuf>),
    /// The slicer of a picked folder whose name doesn't say.
    FolderSlicer(Slicer),
    RootEnabled(PresetRootId, bool),
    Choose(PresetRootId, PathBuf),
    Saved(Result<(), Arc<CoreError>>),
}

/// What the toast's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastAction {
    Undo,
    Review,
}

#[derive(Clone, Debug)]
pub struct PresetToast {
    pub text: String,
    pub action: Option<ToastAction>,
    pub alert: bool,
    pub seq: u64,
}

#[derive(Debug, Default)]
pub struct PresetsUi {
    pub loaded: bool,
    /// Ordered as the page shows them.
    pub rows: Vec<PresetListRow>,
    pub alerts: Vec<AlertRow>,
    pub roots: Vec<PresetRootView>,
    pub slicer: Option<Slicer>,
    pub kind: Option<PresetKind>,
    pub only_deleted: bool,
    pub query: String,
    /// Load ticket: older answers are dropped.
    pub ticket: u64,
    pub open: Option<PresetId>,
    /// Oldest first.
    pub history: Vec<PresetVersionView>,
    pub version: Option<PresetVersionId>,
    pub running: BTreeSet<Slicer>,
    pub busy: bool,
    pub error: Option<String>,
    pub toast: Option<PresetToast>,
    pub undo: Option<RestoreUndo>,
    // Settings › Presets.
    pub settings_roots: Vec<PresetRootView>,
    pub history_bytes: Option<u64>,
    /// A picked folder waiting for its slicer.
    pub pending_folder: Option<PathBuf>,
    pub settings_error: Option<String>,
}

/// "Not signed in", "Bambu Cloud account", "OrcaCloud account" or the
/// folder name, for an account folder under `user/`.
pub fn account_label(account: &str) -> String {
    if account == "default" {
        t("presets-account-default")
    } else if !account.is_empty() && account.chars().all(|c| c.is_ascii_digit()) {
        t("presets-account-bambu")
    } else if printdex_core::ids::Uuid::try_parse(account).is_ok() {
        t("presets-account-orca")
    } else {
        account.to_owned()
    }
}

pub fn kind_label(kind: PresetKind) -> String {
    match kind {
        PresetKind::Machine => t("presets-kind-machine"),
        PresetKind::Filament => t("presets-kind-filament"),
        PresetKind::Process => t("presets-kind-process"),
    }
}

impl PresetsUi {
    /// The query for the current filters. Without the Deleted filter the
    /// list has both, deleted ones struck through.
    pub fn filter(&self) -> PresetFilter {
        PresetFilter {
            slicer: self.slicer,
            kind: self.kind,
            deleted: self.only_deleted.then_some(true),
            search: self.query.trim().to_owned(),
            ids: None,
        }
    }

    pub fn row(&self, id: PresetId) -> Option<&PresetListRow> {
        self.rows.iter().find(|r| r.id == id)
    }

    pub fn deleted_count(&self) -> usize {
        self.rows.iter().filter(|r| r.deleted_at.is_some()).count()
    }

    pub fn root_slicer(&self, root: PresetRootId) -> Option<Slicer> {
        self.roots.iter().find(|r| r.id == root).map(|r| r.slicer)
    }

    /// The preset `step` rows from the open one (wrapping at neither end).
    pub fn step(&self, step: isize) -> Option<PresetId> {
        let at = self
            .open
            .and_then(|id| self.rows.iter().position(|r| r.id == id));
        let next = match at {
            None if step < 0 => self.rows.len().checked_sub(1)?,
            None => 0,
            Some(i) => i
                .saturating_add_signed(step)
                .min(self.rows.len().saturating_sub(1)),
        };
        self.rows.get(next).map(|r| r.id)
    }

    /// The version Restore acts on, and whether it can: the newest
    /// version of a preset that is still there is what it already holds.
    pub fn restorable(&self) -> Option<PresetVersionId> {
        let row = self.row(self.open?)?;
        let v = self.version?;
        // Its folder is gone: nothing to restore into.
        if self.roots.iter().any(|r| r.id == row.root && r.gone) {
            return None;
        }
        let newest = self.history.last().map(|h| h.id);
        (row.deleted_at.is_some() || newest != Some(v)).then_some(v)
    }

    /// The slicer that must close before the open preset can be restored.
    pub fn blocking(&self) -> Option<Slicer> {
        let row = self.row(self.open?)?;
        self.running.contains(&row.slicer).then_some(row.slicer)
    }

    /// Open alerts the sidebar dot counts.
    pub fn attention(&self) -> bool {
        !self.alerts.is_empty()
    }
}

/// The ordering the page uses: slicer, account, kind, then name.
pub fn sort_rows(rows: &mut [PresetListRow]) {
    rows.sort_by(|a, b| {
        (a.slicer, &a.root_path, &a.account, a.kind)
            .cmp(&(b.slicer, &b.root_path, &b.account, b.kind))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// "12 Bambu Studio presets were deleted" and the line under it.
pub fn alert_text(a: &AlertRow, slicer: Option<Slicer>) -> (String, String) {
    let slicer = slicer.map_or_else(String::new, |s| s.display().to_owned());
    let n = Arg::count(a.presets.len() as u64);
    let when = when(a.raised_at);
    match a.kind {
        AlertKind::Deleted => (
            t_args(
                "presets-alert-deleted",
                &[("n", n), ("slicer", Arg::str(slicer))],
            ),
            t_args(
                "presets-alert-deleted-body",
                &[
                    ("when", Arg::str(when)),
                    (
                        "account",
                        Arg::str(account_label(a.from_account.as_deref().unwrap_or(""))),
                    ),
                ],
            ),
        ),
        AlertKind::LeftBehind => (
            t_args(
                "presets-alert-left",
                &[
                    ("n", n),
                    (
                        "account",
                        Arg::str(account_label(a.from_account.as_deref().unwrap_or(""))),
                    ),
                ],
            ),
            t_args(
                "presets-alert-left-body",
                &[
                    ("slicer", Arg::str(slicer)),
                    (
                        "account",
                        Arg::str(account_label(a.to_account.as_deref().unwrap_or(""))),
                    ),
                ],
            ),
        ),
        AlertKind::RootGone => (
            t_args("presets-alert-gone", &[("slicer", Arg::str(slicer))]),
            t_args("presets-alert-gone-body", &[("when", Arg::str(when))]),
        ),
    }
}

/// "Today 13:40", "Yesterday 09:12" or "9 Dec 2026, 21:12".
pub fn when(unix_ms: i64) -> String {
    let tz = jiff::tz::TimeZone::system();
    let Ok(ts) = jiff::Timestamp::from_millisecond(unix_ms) else {
        return String::new();
    };
    let at = ts.to_zoned_datetime(tz.clone());
    let today = jiff::Timestamp::now().to_zoned_datetime(tz).date();
    let time = at.strftime("%H:%M").to_string();
    let day = at.date();
    if day == today {
        t_args("presets-today-at", &[("time", Arg::str(time))])
    } else if today.yesterday().ok() == Some(day) {
        t_args("presets-yesterday-at", &[("time", Arg::str(time))])
    } else {
        t_args(
            "presets-date-at",
            &[
                ("date", Arg::str(crate::view::widgets::date(unix_ms))),
                ("time", Arg::str(time)),
            ],
        )
    }
}

/// "today" or a short date, for the list.
pub fn changed(unix_ms: i64) -> String {
    let tz = jiff::tz::TimeZone::system();
    let day = jiff::Timestamp::from_millisecond(unix_ms)
        .map(|ts| ts.to_zoned_datetime(tz.clone()).date());
    let today = jiff::Timestamp::now().to_zoned_datetime(tz).date();
    if day.ok() == Some(today) {
        t("presets-today")
    } else {
        crate::view::widgets::date(unix_ms)
    }
}

fn arc<T>(r: Result<T, CoreError>) -> Result<T, Arc<CoreError>> {
    r.map_err(Arc::new)
}

impl App {
    pub fn open_presets(&mut self) -> Task<Message> {
        self.screen = Screen::Presets;
        Task::batch([self.on_presets(Pm::Load), self.on_presets(Pm::Tick)])
    }

    /// The page's rows and alerts (also at launch, for the sidebar dot).
    pub fn load_presets_page(&mut self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        self.presets.ticket += 1;
        let ticket = self.presets.ticket;
        let filter = self.presets.filter();
        Task::perform(
            async move {
                let rows = engine.presets(&filter).await?;
                let alerts = engine.preset_alerts().await?;
                let roots = engine.preset_roots().await?;
                Ok(PageData {
                    rows,
                    alerts,
                    roots,
                })
            },
            move |r| Message::Presets(Pm::Loaded(ticket, r.map_err(Arc::new))),
        )
    }

    fn load_preset_history(&self, id: PresetId) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { arc(engine.preset_history(id).await) },
            move |r| Message::Presets(Pm::History(id, r)),
        )
    }

    fn presets_toast(
        &mut self,
        text: String,
        action: Option<ToastAction>,
        alert: bool,
    ) -> Task<Message> {
        self.files.toast = None;
        self.files.note = None;
        self.files.info = None;
        self.files.toast_seq += 1;
        let seq = self.files.toast_seq;
        self.presets.toast = Some(PresetToast {
            text,
            action,
            alert,
            seq,
        });
        Task::perform(
            async { tokio::time::sleep(crate::files::TOAST).await },
            move |()| Message::Presets(Pm::HideToast(seq)),
        )
    }

    /// The presets toast, unless a newer toast took its place.
    pub fn visible_presets_toast(&self) -> Option<&PresetToast> {
        self.presets.toast.as_ref().filter(|q| {
            q.seq == self.files.toast_seq
                && self.files.toast.is_none()
                && self.files.note.is_none()
                && self.files.info.is_none()
        })
    }

    fn restore_task(
        &mut self,
        run: impl Future<Output = Result<RestoreOutcome, CoreError>> + Send + 'static,
    ) -> Task<Message> {
        self.presets.busy = true;
        self.presets.error = None;
        Task::perform(async move { arc(run.await) }, |r| {
            Message::Presets(Pm::Restored(r))
        })
    }

    pub fn on_presets(&mut self, msg: Pm) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let ui = &mut self.presets;
        match msg {
            Pm::Load => return self.load_presets_page(),
            Pm::Loaded(ticket, r) => {
                if ticket != ui.ticket {
                    return Task::none();
                }
                match r {
                    Ok(mut d) => {
                        sort_rows(&mut d.rows);
                        ui.rows = d.rows;
                        ui.alerts = d.alerts;
                        ui.roots = d.roots;
                        ui.loaded = true;
                        // The open preset's history may have grown.
                        if let Some(id) = ui.open {
                            return self.load_preset_history(id);
                        }
                    }
                    Err(e) => ui.error = Some(crate::app::error_text(&e)),
                }
            }
            Pm::Slicer(s) => {
                ui.slicer = s;
                return self.load_presets_page();
            }
            Pm::Kind(k) => {
                ui.kind = k;
                return self.load_presets_page();
            }
            Pm::Deleted(on) => {
                ui.only_deleted = on;
                return self.load_presets_page();
            }
            Pm::Search(q) => {
                ui.query = q;
                return self.load_presets_page();
            }
            Pm::Select(id) => {
                if ui.open != Some(id) {
                    ui.open = Some(id);
                    ui.history.clear();
                    ui.version = None;
                }
                return self.load_preset_history(id);
            }
            Pm::Close => {
                ui.open = None;
                ui.history.clear();
                ui.version = None;
            }
            Pm::History(id, r) => {
                if ui.open == Some(id) {
                    match r {
                        Ok(h) => {
                            let keep = ui.version.filter(|v| h.iter().any(|x| x.id == *v));
                            ui.version = keep.or_else(|| h.last().map(|x| x.id));
                            ui.history = h;
                        }
                        Err(e) => ui.error = Some(crate::app::error_text(&e)),
                    }
                }
            }
            Pm::Version(v) => ui.version = Some(v),
            Pm::Restore => {
                let Some(v) = ui.restorable() else {
                    return Task::none();
                };
                if ui.blocking().is_some() || ui.busy {
                    return Task::none();
                }
                return self.restore_task(async move {
                    engine
                        .restore_preset_version(v, RestoreTarget::Original)
                        .await
                });
            }
            Pm::RestoreAlert(id) => {
                let Some(a) = ui.alerts.iter().find(|a| a.id == id).cloned() else {
                    return Task::none();
                };
                if ui.busy {
                    return Task::none();
                }
                if let Some(s) = ui.root_slicer(a.root)
                    && ui.running.contains(&s)
                {
                    ui.error = Some(t_args(
                        "presets-close-slicer",
                        &[("slicer", Arg::str(s.display()))],
                    ));
                    return Task::none();
                }
                let target = match (a.kind, a.to_account) {
                    (AlertKind::LeftBehind, Some(to)) => RestoreTarget::Account(to),
                    _ => RestoreTarget::Original,
                };
                return self
                    .restore_task(async move { engine.restore_deleted(a.presets, target).await });
            }
            Pm::Restored(r) => {
                ui.busy = false;
                return match r {
                    Ok(out) => {
                        let n = out.written.len() as u64;
                        // The restored version is the newest now: show it.
                        self.presets.version = None;
                        self.presets.undo = Some(out.undo);
                        Task::batch([
                            self.load_presets_page(),
                            self.presets_toast(
                                t_args("presets-restored", &[("n", Arg::count(n))]),
                                Some(ToastAction::Undo),
                                false,
                            ),
                        ])
                    }
                    Err(e) => {
                        self.presets.error = Some(restore_error(&e));
                        Task::none()
                    }
                };
            }
            Pm::Undo => {
                ui.toast = None;
                let Some(undo) = ui.undo.take() else {
                    return Task::none();
                };
                return Task::perform(
                    async move { arc(engine.undo_preset_restore(undo).await) },
                    |r| Message::Presets(Pm::Saved(r)),
                );
            }
            Pm::HideToast(seq) => {
                if ui.toast.as_ref().is_some_and(|t| t.seq == seq) {
                    ui.toast = None;
                }
            }
            Pm::Dismiss(id) => {
                ui.alerts.retain(|a| a.id != id);
                return Task::perform(
                    async move { arc(engine.dismiss_preset_alert(id).await) },
                    |r| Message::Presets(Pm::Saved(r)),
                );
            }
            Pm::Reveal => {
                let Some(row) = ui.open.and_then(|id| ui.row(id)) else {
                    return Task::none();
                };
                let dir = row
                    .root_path
                    .join("user")
                    .join(&row.account)
                    .join(row.kind.dir());
                let file = dir.join(format!("{}.json", row.rel_path));
                return if file.exists() {
                    crate::app::launch(move || opener::reveal(&file))
                } else {
                    let dir = crate::app::nearest_existing(&dir);
                    crate::app::launch(move || opener::open(&dir))
                };
            }
            Pm::Tick => {
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || engine.running_slicers())
                            .await
                            .unwrap_or_default()
                    },
                    |s| Message::Presets(Pm::Running(s)),
                );
            }
            Pm::Running(s) => ui.running = s,
            Pm::Alerted(a) => {
                let slicer = ui.root_slicer(a.root);
                let (title, _) = alert_text(&a, slicer);
                if !ui.alerts.iter().any(|x| x.id == a.id) {
                    ui.alerts.push(a);
                }
                let action = (self.screen != Screen::Presets).then_some(ToastAction::Review);
                return Task::batch([
                    self.load_presets_page(),
                    self.presets_toast(title, action, true),
                ]);
            }
            Pm::OpenSettings => {
                let open = self.update(Message::OpenSettings);
                return Task::batch([
                    open,
                    self.update(Message::ShowSection(crate::app::SettingsSection::Presets)),
                ]);
            }
            Pm::LoadSettings => {
                return Task::perform(
                    async move {
                        let roots = engine.preset_roots().await?;
                        let bytes = engine.presets_history_bytes().await?;
                        Ok(SettingsData { roots, bytes })
                    },
                    |r| Message::Presets(Pm::SettingsLoaded(r.map_err(Arc::new))),
                );
            }
            Pm::SettingsLoaded(r) => match r {
                Ok(d) => {
                    ui.settings_roots = d.roots;
                    ui.history_bytes = Some(d.bytes);
                }
                Err(e) => ui.settings_error = Some(crate::app::error_text(&e)),
            },
            Pm::AddFolder => {
                ui.settings_error = None;
                return Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_title(t("presets-add-folder-title"))
                            .pick_folder()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    |p| Message::Presets(Pm::FolderPicked(p)),
                );
            }
            Pm::FolderPicked(None) => {}
            Pm::FolderPicked(Some(path)) => match printdex_core::presets::slicer_of_folder(&path) {
                Some(s) => return add_root(engine, path, s),
                None => ui.pending_folder = Some(path),
            },
            Pm::FolderSlicer(s) => {
                if let Some(path) = ui.pending_folder.take() {
                    return add_root(engine, path, s);
                }
            }
            Pm::RootEnabled(id, on) => {
                if let Some(r) = ui.settings_roots.iter_mut().find(|r| r.id == id) {
                    r.enabled = on;
                }
                return Task::perform(
                    async move { arc(engine.set_preset_root_enabled(id, on).await) },
                    |r| Message::Presets(Pm::Saved(r)),
                );
            }
            Pm::Choose(id, path) => {
                return Task::perform(
                    async move { arc(engine.choose_preset_root(id, path).await) },
                    |r| Message::Presets(Pm::Saved(r)),
                );
            }
            Pm::Saved(r) => {
                if let Err(e) = r {
                    let text = restore_error(&e);
                    if self.screen == Screen::Settings {
                        ui.settings_error = Some(text);
                    } else {
                        ui.error = Some(text);
                    }
                }
                return self.presets_changed();
            }
        }
        Task::none()
    }

    /// The engine changed presets: reload what shows.
    pub fn presets_changed(&mut self) -> Task<Message> {
        let page = self.load_presets_page();
        if self.screen == Screen::Settings
            && self.settings_section == crate::app::SettingsSection::Presets
        {
            Task::batch([page, self.on_presets(Pm::LoadSettings)])
        } else {
            page
        }
    }
}

fn add_root(engine: printdex_core::Engine, path: PathBuf, slicer: Slicer) -> Task<Message> {
    Task::perform(
        async move { arc(engine.add_preset_root(path, slicer).await) },
        |r| Message::Presets(Pm::Saved(r)),
    )
}

/// The restore errors people can act on, in words.
pub fn restore_error(e: &CoreError) -> String {
    match e {
        CoreError::SlicerRunning(s) => {
            t_args("presets-close-slicer", &[("slicer", Arg::str(s.display()))])
        }
        CoreError::PresetNotFound => t("presets-error-not-found"),
        CoreError::PresetFolderGone(path) => t_args(
            "presets-error-folder-gone",
            &[("path", Arg::str(path.display().to_string()))],
        ),
        CoreError::PresetInvalid(what) => {
            t_args("presets-error-invalid", &[("what", Arg::str(*what))])
        }
        e => crate::app::error_text(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_labels() {
        assert_eq!(account_label("default"), "Not signed in");
        assert_eq!(account_label("1509812367"), "Bambu Cloud account");
        assert_eq!(
            account_label("3f2c9a4e-8b1d-4c6f-9e2a-7d5b1c0e4f8a"),
            "OrcaCloud account"
        );
        assert_eq!(account_label("Workshop"), "Workshop");
        assert_eq!(account_label(""), "");
    }

    #[test]
    fn filters_map_to_the_query() {
        let mut ui = PresetsUi::default();
        let f = ui.filter();
        assert_eq!(
            (f.slicer, f.kind, f.deleted, f.search.as_str()),
            (None, None, None, ""),
            "everything, deleted ones too"
        );
        ui.slicer = Some(Slicer::OrcaSlicer);
        ui.kind = Some(PresetKind::Filament);
        ui.only_deleted = true;
        ui.query = "  petg ".into();
        let f = ui.filter();
        assert_eq!(f.slicer, Some(Slicer::OrcaSlicer));
        assert_eq!(f.kind, Some(PresetKind::Filament));
        assert_eq!(f.deleted, Some(true));
        assert_eq!(f.search, "petg");
        assert!(f.ids.is_none());
    }

    fn row(name: &str, slicer: Slicer, account: &str, kind: PresetKind) -> PresetListRow {
        PresetListRow {
            id: PresetId(printdex_core::ids::Uuid::now_v7()),
            slicer,
            root: PresetRootId(printdex_core::ids::Uuid::nil()),
            root_path: PathBuf::from("/c"),
            account: account.into(),
            kind,
            rel_path: name.into(),
            name: name.into(),
            inherits: None,
            last_changed: 0,
            versions: 1,
            deleted_at: None,
        }
    }

    #[test]
    fn rows_group_by_slicer_account_kind_then_name() {
        let mut rows = vec![
            row("b", Slicer::OrcaSlicer, "default", PresetKind::Machine),
            row("Zeta", Slicer::BambuStudio, "default", PresetKind::Process),
            row("alpha", Slicer::BambuStudio, "default", PresetKind::Process),
            row("x", Slicer::BambuStudio, "default", PresetKind::Filament),
        ];
        sort_rows(&mut rows);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["x", "alpha", "Zeta", "b"]);
    }

    #[test]
    fn arrows_step_through_rows_and_stop_at_the_ends() {
        let mut ui = PresetsUi {
            rows: vec![
                row("a", Slicer::BambuStudio, "default", PresetKind::Filament),
                row("b", Slicer::BambuStudio, "default", PresetKind::Filament),
            ],
            ..PresetsUi::default()
        };
        let (a, b) = (ui.rows[0].id, ui.rows[1].id);
        assert_eq!(ui.step(1), Some(a), "nothing open: the first");
        assert_eq!(ui.step(-1), Some(b), "nothing open, up: the last");
        ui.open = Some(a);
        assert_eq!(ui.step(1), Some(b));
        assert_eq!(ui.step(-1), Some(a));
        ui.open = Some(b);
        assert_eq!(ui.step(1), Some(b));
    }

    #[test]
    fn the_newest_version_of_a_present_preset_isnt_restorable() {
        let mut ui = PresetsUi {
            rows: vec![row(
                "a",
                Slicer::BambuStudio,
                "default",
                PresetKind::Filament,
            )],
            ..PresetsUi::default()
        };
        let id = ui.rows[0].id;
        ui.open = Some(id);
        let v = |n: u128| PresetVersionView {
            id: PresetVersionId(printdex_core::ids::Uuid::from_u128(n)),
            seen_at: 0,
            source: printdex_core::db::presets::VersionSource::Capture,
            json_size: 0,
            changes: Vec::new(),
            total_changes: 0,
        };
        ui.history = vec![v(1), v(2)];
        ui.version = Some(ui.history[1].id);
        assert_eq!(ui.restorable(), None);
        ui.version = Some(ui.history[0].id);
        assert_eq!(ui.restorable(), Some(ui.history[0].id));
        ui.version = Some(ui.history[1].id);
        ui.rows[0].deleted_at = Some(1);
        assert_eq!(
            ui.restorable(),
            Some(ui.history[1].id),
            "deleted: newest too"
        );
        ui.roots = vec![PresetRootView {
            id: ui.rows[0].root,
            slicer: Slicer::BambuStudio,
            path: PathBuf::from("/c"),
            added_by: printdex_core::db::presets::RootOrigin::User,
            enabled: true,
            gone: true,
            presets: 0,
            choices: Vec::new(),
        }];
        assert_eq!(ui.restorable(), None, "its folder is gone");
        ui.running.insert(Slicer::BambuStudio);
        assert_eq!(ui.blocking(), Some(Slicer::BambuStudio));
    }
}
