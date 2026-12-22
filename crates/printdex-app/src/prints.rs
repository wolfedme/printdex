//! The print side of the model view: recipe editor, print log, "Log a
//! print" form and attempt photos. The engine stores everything; this keeps
//! the form and what is expanded or being confirmed.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use iced::Task;
use iced::widget::{operation, text_editor};
use printdex_core::{
    Adhesion, AttemptId, AttemptResult, CoreError, Engine, FilamentId, ModelId, PhotoId,
    PrefillRow, PrintSettings, QueueLine, SlicedChoice, SlicedSource, SpoolId, Supports,
};
use printdex_mesh::SlicedSettings;

use crate::app::{App, Message, Screen};
use crate::i18n::{Arg, t, t_args};
use crate::log_form::{Field, FormMode, LogForm};

/// Attempts shown before "Show N earlier attempts".
pub const SHOWN_ATTEMPTS: usize = 3;
/// How long the "Attempt 4 saved" toast stays.
const TOAST: Duration = Duration::from_millis(2600);
/// Printer suggestions under the field.
const PRINTER_SUGGESTIONS: usize = 4;

/// The toast after logging a print. It notices effort that paid off: a
/// first try that worked, or the first success after failed tries. A
/// failure that says what went wrong points to "Add as note", which
/// keeps the fix in the recipe.
pub fn saved_toast(
    earlier: &[printdex_core::Attempt],
    result: AttemptResult,
    has_notes: bool,
) -> String {
    let number = earlier.len() as u64 + 1;
    let saved = t_args("log-saved", &[("n", Arg::str(number.to_string()))]);
    let succeeded = earlier.iter().any(|a| a.result == AttemptResult::Success);
    let extra = match result {
        AttemptResult::Success if earlier.is_empty() => Some(t("log-saved-first-try")),
        AttemptResult::Success if !succeeded => Some(t_args(
            "log-saved-first-success",
            &[
                ("count", Arg::count(earlier.len() as u64)),
                ("n", Arg::str(earlier.len().to_string())),
            ],
        )),
        AttemptResult::Failed | AttemptResult::Partial if has_notes => {
            Some(t("log-saved-note-hint"))
        }
        _ => None,
    };
    match extra {
        Some(e) => t_args(
            "log-saved-with",
            &[("saved", Arg::str(saved)), ("extra", Arg::str(e))],
        ),
        None => saved,
    }
}

pub fn printer_input_id() -> iced::widget::Id {
    iced::widget::Id::new("form-printer")
}

pub fn note_input_id() -> iced::widget::Id {
    iced::widget::Id::new("attempt-note")
}

/// A text field of the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Printer,
    Date,
    Material,
    Filament,
    Layer,
    Nozzle,
    Bed,
    Hotend,
    Infill,
    Walls,
    Duration,
    NewNote,
}

#[derive(Debug, Default)]
pub struct PrintsUi {
    pub form: Option<LogForm>,
    /// The model the open form is for.
    form_for: Option<ModelId>,
    /// A new log closed with something in it, per model: Log a print on
    /// that model picks it up again.
    pub draft: Option<(ModelId, LogForm)>,
    /// The form is saving.
    pub saving: bool,
    /// Every attempt is shown, not just the latest ones.
    pub show_all: bool,
    pub confirm_delete: Option<AttemptId>,
    /// "Add as note" on a failed attempt, with the text being edited.
    pub note_for: Option<(AttemptId, String)>,
    /// Printer names used before, for suggestions.
    pub printers: Vec<String>,
    /// "Attempt 4 saved".
    pub toast: Option<String>,
    toast_seq: u64,
    /// The attempt just saved, marked for a moment.
    pub fresh: Option<AttemptId>,
    /// The file shown for each photo: a bounded display copy, or the photo
    /// itself when small.
    pub photo_display: HashMap<PathBuf, PathBuf>,
    /// Photos whose display file was asked for (loading, done or failed).
    photo_requested: HashSet<PathBuf>,
    /// Photos whose display file failed: asked for again when the view
    /// changes (another model, or the form opens or closes).
    photo_failed: HashSet<PathBuf>,
    /// The view the photos were last asked for in: open model, form open.
    photo_view: Option<(Option<ModelId>, bool)>,
    /// Where Save (or Back) goes after a log started on another screen.
    pub return_to: Option<Screen>,
    /// Where Back goes from a model opened from another screen (the
    /// queue page). Unlike `return_to`, Save stays on the model.
    pub back_to: Option<Screen>,
    /// The log form opens once this model's data is read.
    log_pending: Option<ModelId>,
    /// Recipe settings the open model's newest sliced file suggests,
    /// while its recipe has none (recipe autofill spec, goal 1).
    pub suggestion: Option<Suggestion>,
    /// Counts suggestion reads, so a late one is dropped.
    suggest_seq: u64,
}

/// What the empty recipe card offers: settings read from a sliced file.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    pub model: ModelId,
    /// The sliced file's name ("Benchy_PLA.gcode.3mf").
    pub file: String,
    pub settings: PrintSettings,
}

impl PrintsUi {
    /// Which of the `wanted` photos (on screen in `view`) to ask the
    /// engine for: those not asked for yet. A failed photo is asked for
    /// again once the view changes.
    fn photos_to_request(
        &mut self,
        view: (Option<ModelId>, bool),
        wanted: Vec<PathBuf>,
    ) -> Vec<PathBuf> {
        if self.photo_view != Some(view) {
            self.photo_view = Some(view);
            for p in self.photo_failed.drain() {
                self.photo_requested.remove(&p);
            }
        }
        wanted
            .into_iter()
            .filter(|p| self.photo_requested.insert(p.clone()))
            .collect()
    }

    /// Records the display file for `photo`, or that it failed.
    fn photo_shown(&mut self, photo: PathBuf, shown: Option<PathBuf>) {
        match shown {
            Some(shown) => {
                self.photo_failed.remove(&photo);
                self.photo_display.insert(photo, shown);
            }
            None => {
                self.photo_failed.insert(photo);
            }
        }
    }

    /// The file to show for `photo`, once it is ready; `None` while it
    /// loads or when it can't be shown.
    pub fn shown_photo(&self, photo: &Path) -> Option<&Path> {
        self.photo_display.get(photo).map(PathBuf::as_path)
    }
}

impl PrintsUi {
    /// Closes the form and inline prompts.
    pub fn reset(&mut self) {
        self.close_form();
        self.return_to = None;
        self.back_to = None;
        self.log_pending = None;
        self.confirm_delete = None;
        self.note_for = None;
        self.show_all = false;
    }

    /// Closes the form. A new log with something in it stays as the
    /// draft of its model; returns whether it did.
    pub fn close_form(&mut self) -> bool {
        self.saving = false;
        let form = self.form.take();
        match (form, self.form_for.take()) {
            (Some(f), Some(id)) if f.mode == FormMode::Log && f.has_input() => {
                self.draft = Some((id, f));
                true
            }
            _ => false,
        }
    }

    /// Whether Esc has something to close.
    pub fn open(&self) -> bool {
        self.form.is_some() || self.confirm_delete.is_some() || self.note_for.is_some()
    }

    /// Known printers that start with (or contain) what was typed.
    pub fn printer_suggestions(&self, typed: &str) -> Vec<String> {
        let key = typed.trim().to_lowercase();
        let mut out: Vec<String> = self
            .printers
            .iter()
            .filter(|p| p.to_lowercase() != key)
            .filter(|p| key.is_empty() || p.to_lowercase().contains(&key))
            .cloned()
            .collect();
        out.sort_by_key(|p| !p.to_lowercase().starts_with(&key));
        out.truncate(PRINTER_SUGGESTIONS);
        out
    }
}

#[derive(Clone, Debug)]
pub enum Pr {
    OpenLog,
    /// Opens the model with "Log a print" open (once its data is read);
    /// Save, and Back, return to `Screen` (the print queue).
    LogFrom(ModelId, Screen),
    /// The model's queue line for the open form.
    QueueLine(ModelId, Option<QueueLine>),
    /// "Takes one off the queue" flipped.
    QueueOn(bool),
    OpenEdit(AttemptId),
    OpenRecipe,
    /// The recipe editor, showing one part's settings.
    OpenRecipePart(String),
    /// Recipe editor: show the whole model (`None`) or one part.
    Scope(Option<String>),
    /// Recipe editor: the shown part prints like the rest of the model.
    ClearPart,
    Close,
    Outcome(AttemptResult),
    /// Unfold the settings of a prefilled log.
    ShowSettings,
    Input(Input, String),
    Notes(text_editor::Action),
    Supports(Option<Supports>),
    Adhesion(Option<Adhesion>),
    ToggleRequired(&'static str),
    RemoveRecipeNote(usize),
    PickPhotos,
    PhotosPicked(Vec<PathBuf>),
    /// The picked photos that can be stored, and the first refusal.
    PhotosChecked(Vec<PathBuf>, Option<Arc<CoreError>>),
    /// The display file for a photo, or `None` when it can't be shown.
    PhotoShown(PathBuf, Option<PathBuf>),
    RemovePendingPhoto(usize),
    /// A file dropped on the window.
    FileDropped(PathBuf),
    Save,
    /// The attempt saved (or the recipe), with photo errors if any.
    /// The saved attempt and its toast ("Attempt 4 saved").
    Saved(Result<Option<(AttemptId, String)>, Arc<CoreError>>),
    ShowAll(bool),
    AskDelete(AttemptId),
    ConfirmDelete(AttemptId),
    SaveAsRecipe(AttemptId),
    StartNote(AttemptId),
    NoteInput(String),
    CommitNote,
    RemovePhoto(PhotoId),
    OpenPhoto(PathBuf),
    Printers(Vec<String>),
    Done(Result<(), Arc<CoreError>>),
    HideToast(u64),
    Unmark(AttemptId),
    /// Spool rows worked out from the sliced file and the drawer.
    Prefill(Option<SlicedChoice>, Vec<PrefillRow>),
    /// The duration to start a new log with, and where it comes from.
    DurationPrefill(
        Option<SlicedChoice>,
        Option<(u32, printdex_core::DurationSource)>,
    ),
    SpoolPick(usize, SpoolId),
    SpoolGrams(usize, String),
    AddSpoolRow,
    RemoveSpoolRow(usize),
    /// Recipe editor: the filament it is printed with.
    RecipeFilament(Option<FilamentId>),
    /// The model's sliced files, newest first, for its open log.
    SlicedLoaded(ModelId, Vec<SlicedSource>),
    /// A sliced file and plate to fill the log from; `None` is "None
    /// (use recipe)".
    PickSliced(Option<SlicedChoice>),
    /// "Choose file…" in the Sliced file pick.
    ChooseSlicedFile,
    /// The file "Choose file…" picked, if any.
    SlicedFileChosen(Option<PathBuf>),
    /// A sliced file read, with the user's printer its printer stands for.
    SlicedRead(
        SlicedChoice,
        Result<(SlicedSettings, Option<String>), Arc<CoreError>>,
    ),
    /// A suggestion read for the empty recipe card (with its read count).
    Suggested(u64, Option<Suggestion>),
    /// "Use as recipe" on the empty recipe card.
    UseSuggestion,
    /// The "Save as recipe" tick in Log a print.
    SaveRecipeTick(bool),
}

impl From<Pr> for Message {
    fn from(p: Pr) -> Message {
        Message::Prints(p)
    }
}

/// Image files by extension (the engine checks the content).
fn is_image(p: &std::path::Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp"
        )
    })
}

pub(crate) fn run<F>(
    engine: Option<&Engine>,
    f: impl FnOnce(Engine) -> F + Send + 'static,
) -> Task<Message>
where
    F: std::future::Future<Output = Result<(), CoreError>> + Send + 'static,
{
    let Some(engine) = engine.cloned() else {
        return Task::none();
    };
    Task::perform(async move { f(engine).await.map_err(Arc::new) }, |r| {
        Message::Prints(Pr::Done(r))
    })
}

impl App {
    pub(crate) fn open_model_id(&self) -> Option<ModelId> {
        match self.screen {
            Screen::Model(id) => Some(id),
            _ => None,
        }
    }

    /// File names of the open model's parts, in the model view's order.
    fn part_names(&self, id: ModelId) -> Vec<String> {
        let Some(crate::app::ModelView::Loaded { detail, .. }) = &self.model else {
            return Vec::new();
        };
        if detail.id != id {
            return Vec::new();
        }
        let mut names: Vec<String> = Vec::new();
        for p in &detail.parts {
            let name = p.rel_path.rsplit('/').next().unwrap_or(&p.rel_path);
            if !names.iter().any(|n| n == name) {
                names.push(name.to_owned());
            }
        }
        names
    }

    /// Asks the engine for the display file of every photo on screen (the
    /// open model's attempts and the form's picked photos) not asked for
    /// yet.
    pub fn request_photos(&mut self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let id = self.open_model_id();
        let view = (id, self.prints.form.is_some());
        let mut wanted: Vec<PathBuf> = Vec::new();
        if let Some((_, data)) = self.org.data.as_ref().filter(|(m, _)| Some(*m) == id) {
            for a in &data.attempts {
                wanted.extend(a.photos.iter().map(|p| p.path.clone()));
            }
        }
        if let Some(form) = &self.prints.form {
            wanted.extend(form.photos.iter().cloned());
        }
        let tasks: Vec<_> = self
            .prints
            .photos_to_request(view, wanted)
            .into_iter()
            .map(|path| {
                let engine = engine.clone();
                Task::perform(
                    async move {
                        let shown = engine.photo_display(&path).await;
                        if let Err(e) = &shown {
                            tracing::debug!(path = %path.display(), error = %e, "photo not shown");
                        }
                        (path, shown.ok())
                    },
                    |(path, shown)| Message::Prints(Pr::PhotoShown(path, shown)),
                )
            })
            .collect();
        Task::batch(tasks)
    }

    /// Shows `text` in the print log's toast for a moment.
    pub fn toast(&mut self, text: String) -> Task<Message> {
        self.prints.toast_seq += 1;
        let seq = self.prints.toast_seq;
        self.prints.toast = Some(text);
        Task::perform(tokio::time::sleep(TOAST), move |()| {
            Message::Prints(Pr::HideToast(seq))
        })
    }

    /// Closes the form (Esc or ×); a new log with something in it is kept
    /// as a draft, and a toast says so.
    pub fn close_log_form(&mut self) -> Task<Message> {
        if !self.prints.close_form() {
            return Task::none();
        }
        self.prints.toast_seq += 1;
        let seq = self.prints.toast_seq;
        self.prints.toast = Some(t("log-draft-kept"));
        Task::perform(tokio::time::sleep(TOAST), move |()| {
            Message::Prints(Pr::HideToast(seq))
        })
    }

    /// Reads the queue line for a log of `parts` of `id` (empty: the
    /// whole model).
    pub fn load_queue_line(&self, id: ModelId, parts: Vec<String>) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                engine.queue_line(id, &parts).await.unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "could not read the queue line");
                    None
                })
            },
            move |line| Message::Prints(Pr::QueueLine(id, line)),
        )
    }

    /// The queue changed: the open form's line follows (its counts).
    pub fn reload_queue_line(&self) -> Task<Message> {
        let (Some(id), Some(f)) = (self.prints.form_for, &self.prints.form) else {
            return Task::none();
        };
        let parts = match f.mode {
            FormMode::Log => f.log_parts.clone(),
            FormMode::Edit(a) => self
                .org
                .data_for(id)
                .and_then(|d| d.attempts.iter().find(|x| x.id == a))
                .map(|a| a.parts.clone())
                .unwrap_or_default(),
            FormMode::Recipe => return Task::none(),
        };
        self.load_queue_line(id, parts)
    }

    /// The model's data arrived: a log asked for from another screen
    /// opens now.
    pub fn data_arrived(&mut self, id: ModelId, found: bool) -> Task<Message> {
        let suggest = self.load_suggestion(id, found);
        if self.prints.log_pending != Some(id) {
            return suggest;
        }
        self.prints.log_pending = None;
        if found {
            Task::batch([suggest, self.update(Message::Prints(Pr::OpenLog))])
        } else {
            suggest
        }
    }

    /// Reads what the newest sliced file of model `id` suggests for its
    /// recipe, when the recipe has no settings. A suggestion for the same
    /// model stays shown while it is read again (data arrives after every
    /// edit; the engine caches the read).
    fn load_suggestion(&mut self, id: ModelId, found: bool) -> Task<Message> {
        let empty = found
            && self
                .org
                .data_for(id)
                .is_some_and(|d| d.recipe.as_ref().is_none_or(|r| r.settings.is_empty()));
        self.prints.suggest_seq += 1;
        if self
            .prints
            .suggestion
            .as_ref()
            .is_some_and(|s| s.model != id)
            || !empty
        {
            self.prints.suggestion = None;
        }
        let (true, Some(engine)) = (empty, self.engine.clone()) else {
            return Task::none();
        };
        let seq = self.prints.suggest_seq;
        Task::perform(async move { suggestion_for(&engine, id).await }, move |s| {
            Message::Prints(Pr::Suggested(seq, s))
        })
    }

    /// Loads printer names for suggestions.
    pub fn load_printers(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                // Added printers first, then names from the print log.
                let mut names: Vec<String> = engine
                    .maintenance()
                    .await
                    .map(|m| m.printers.into_iter().map(|p| p.printer.name).collect())
                    .unwrap_or_default();
                for n in engine.printers().await.unwrap_or_default() {
                    let key = printdex_core::maintenance::name_key(&n);
                    if !names
                        .iter()
                        .any(|x| printdex_core::maintenance::name_key(x) == key)
                    {
                        names.push(n);
                    }
                }
                names
            },
            |p| Message::Prints(Pr::Printers(p)),
        )
    }

    pub fn handle_prints(&mut self, msg: Pr) -> Task<Message> {
        let engine = self.engine.as_ref();
        match msg {
            Pr::OpenLog | Pr::OpenEdit(_) | Pr::OpenRecipe | Pr::OpenRecipePart(_) => {
                let Some(id) = self.open_model_id() else {
                    return Task::none();
                };
                let data = self.org.data_for(id);
                let recipe = data.and_then(|d| d.recipe.as_ref());
                // The recipe editor lists sliced files too, for "Fill from
                // sliced file", but starts with none picked.
                let lists_sliced = !matches!(msg, Pr::OpenEdit(_));
                let form = match msg {
                    Pr::OpenLog if self.prints.draft.as_ref().is_some_and(|(m, _)| *m == id) => {
                        let Some((_, draft)) = self.prints.draft.take() else {
                            return Task::none();
                        };
                        draft
                    }
                    Pr::OpenLog => {
                        let last = data
                            .and_then(|d| d.attempts.first())
                            .and_then(|a| a.settings.printer.as_deref());
                        let mut f = LogForm::log(recipe, last);
                        f.part_names = self.part_names(id);
                        f.last_print_ms =
                            data.and_then(|d| d.attempts.iter().map(|a| a.printed_at).max());
                        f
                    }
                    Pr::OpenEdit(a) => {
                        let Some(a) = data.and_then(|d| d.attempts.iter().find(|x| x.id == a))
                        else {
                            return Task::none();
                        };
                        LogForm::edit(a)
                    }
                    Pr::OpenRecipePart(part) => {
                        let mut f = LogForm::recipe(recipe, &self.part_names(id));
                        // Nothing is typed yet, so this cannot fail.
                        let _ = f.select_scope(Some(part));
                        f
                    }
                    _ => LogForm::recipe(recipe, &self.part_names(id)),
                };
                let attempt_parts = match form.mode {
                    FormMode::Edit(a) => data
                        .and_then(|d| d.attempts.iter().find(|x| x.id == a))
                        .map(|a| a.parts.clone()),
                    FormMode::Log => Some(Vec::new()),
                    FormMode::Recipe => None,
                };
                let line = match attempt_parts {
                    Some(parts) => self.load_queue_line(id, parts),
                    None => Task::none(),
                };
                self.org.cancel_edits();
                self.prints.confirm_delete = None;
                self.prints.note_for = None;
                // Edits and the recipe start in their first field; a new log
                // starts with nothing focused, so S, P and F pick the outcome.
                let focus = if form.mode == FormMode::Log {
                    Task::none()
                } else {
                    operation::focus(printer_input_id())
                };
                self.prints.form = Some(form);
                self.prints.form_for = Some(id);
                self.motion.panel_opened(std::time::Instant::now());
                // Time and spools wait for the sliced file to be picked, so
                // they come from the same file as the settings.
                let prefill = match (lists_sliced, self.engine.clone()) {
                    (true, Some(engine)) => Task::perform(
                        async move {
                            engine.sliced_sources(id).await.unwrap_or_else(|e| {
                                tracing::warn!(error = %e, "could not list sliced files");
                                Vec::new()
                            })
                        },
                        move |list| Message::Prints(Pr::SlicedLoaded(id, list)),
                    ),
                    _ => Task::none(),
                };
                Task::batch([self.load_printers(), focus, prefill, line])
            }
            Pr::LogFrom(id, back) => {
                let open = self.update(Message::OpenModel(id));
                self.prints.return_to = Some(back);
                if self.org.data_for(id).is_some() {
                    return Task::batch([open, self.update(Message::Prints(Pr::OpenLog))]);
                }
                // The form prefills from the recipe: wait for it.
                self.prints.log_pending = Some(id);
                open
            }
            Pr::QueueLine(id, line) => {
                if self.prints.form_for == Some(id)
                    && let Some(f) = &mut self.prints.form
                    && f.mode != FormMode::Recipe
                {
                    f.set_queue(line);
                }
                Task::none()
            }
            Pr::QueueOn(on) => {
                if let Some(f) = &mut self.prints.form {
                    f.toggle_queue(on);
                }
                Task::none()
            }
            Pr::Close => self.close_log_form(),
            Pr::Scope(scope) => {
                if let Some(f) = &mut self.prints.form
                    && let Err(e) = f.select_scope(scope)
                {
                    f.error = Some(e);
                }
                Task::none()
            }
            Pr::ClearPart => {
                if let Some(f) = &mut self.prints.form {
                    f.clear_part();
                }
                Task::none()
            }
            Pr::Outcome(o) => {
                if let Some(f) = &mut self.prints.form
                    && f.mode != FormMode::Recipe
                {
                    f.set_outcome(o);
                    if f.error
                        .as_ref()
                        .is_some_and(|(field, _)| *field == Field::Outcome)
                    {
                        f.error = None;
                    }
                }
                Task::none()
            }
            Pr::ShowSettings => {
                if let Some(f) = &mut self.prints.form {
                    f.settings_open = true;
                }
                Task::none()
            }
            Pr::Input(field, value) => {
                if let Some(f) = &mut self.prints.form {
                    let slot = match field {
                        Input::Printer => &mut f.printer,
                        Input::Date => &mut f.date,
                        Input::Material => &mut f.material,
                        Input::Filament => &mut f.filament,
                        Input::Layer => &mut f.layer,
                        Input::Nozzle => &mut f.nozzle,
                        Input::Bed => &mut f.bed,
                        Input::Hotend => &mut f.hotend,
                        Input::Infill => &mut f.infill,
                        Input::Walls => &mut f.walls,
                        Input::Duration => &mut f.duration,
                        Input::NewNote => &mut f.new_note,
                    };
                    *slot = value;
                    if field == Input::Duration {
                        f.duration_from = None;
                    }
                    if let Some(touched) = LogForm::input_field(field) {
                        f.touch(touched);
                    }
                    f.error = None;
                }
                Task::none()
            }
            Pr::Notes(action) => {
                if let Some(f) = &mut self.prints.form {
                    f.notes.perform(action);
                }
                Task::none()
            }
            Pr::DurationPrefill(choice, d) => {
                if let Some(f) = &mut self.prints.form {
                    f.apply_duration(&choice, d);
                }
                Task::none()
            }
            Pr::Prefill(choice, rows) => {
                if let Some(f) = &mut self.prints.form {
                    f.apply_prefill(&choice, &rows);
                    if f.choice == choice
                        && let Some(spool) = f.spools.iter().find_map(|r| r.spool)
                    {
                        fill_from_spool(&self.filament, f, spool);
                    }
                }
                Task::none()
            }
            Pr::SpoolPick(i, spool) => {
                if let Some(f) = &mut self.prints.form {
                    if f.spools.is_empty() {
                        f.spools.push(crate::log_form::SpoolRow::blank());
                    }
                    if let Some(r) = f.spools.get_mut(i) {
                        r.spool = Some(spool);
                        r.wanted = None;
                    }
                    f.spools_touched = true;
                    fill_from_spool(&self.filament, f, spool);
                }
                Task::none()
            }
            Pr::SpoolGrams(i, g) => {
                if let Some(f) = &mut self.prints.form {
                    if f.spools.is_empty() {
                        f.spools.push(crate::log_form::SpoolRow::blank());
                    }
                    if let Some(r) = f.spools.get_mut(i) {
                        r.grams = g;
                    }
                    f.spools_touched = true;
                    if f.error.as_ref().is_some_and(|(x, _)| *x == Field::Spools) {
                        f.error = None;
                    }
                }
                Task::none()
            }
            Pr::AddSpoolRow => {
                if let Some(f) = &mut self.prints.form {
                    if f.spools.is_empty() {
                        f.spools.push(crate::log_form::SpoolRow::blank());
                    }
                    f.spools.push(crate::log_form::SpoolRow::blank());
                    f.spools_touched = true;
                }
                Task::none()
            }
            Pr::RemoveSpoolRow(i) => {
                if let Some(f) = &mut self.prints.form
                    && i < f.spools.len()
                {
                    f.spools.remove(i);
                    f.spools_touched = true;
                }
                Task::none()
            }
            Pr::RecipeFilament(id) => {
                if let Some(f) = &mut self.prints.form {
                    f.recipe_filament = id;
                }
                Task::none()
            }
            Pr::Supports(s) => {
                if let Some(f) = &mut self.prints.form {
                    f.supports = s;
                    f.touch(Field::Supports);
                }
                Task::none()
            }
            Pr::Adhesion(a) => {
                if let Some(f) = &mut self.prints.form {
                    f.adhesion = a;
                    f.touch(Field::Adhesion);
                }
                Task::none()
            }
            Pr::SlicedLoaded(id, list) => self.sliced_loaded(id, list),
            Pr::PickSliced(choice) => self.pick_sliced(choice),
            Pr::ChooseSlicedFile => Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title(t("form-sliced-pick-title"))
                        .add_filter(t("form-sliced-filter"), &["gcode", "3mf"])
                        .pick_file()
                        .await
                        .map(|h| h.path().to_path_buf())
                },
                |p| Message::Prints(Pr::SlicedFileChosen(p)),
            ),
            Pr::SlicedFileChosen(Some(path)) => self.pick_external(path),
            Pr::SlicedFileChosen(None) => Task::none(),
            Pr::SlicedRead(choice, read) => self.sliced_read(choice, read),
            Pr::Suggested(seq, s) => {
                if seq == self.prints.suggest_seq {
                    self.prints.suggestion = s.filter(|s| self.open_model_id() == Some(s.model));
                }
                Task::none()
            }
            Pr::SaveRecipeTick(on) => {
                if let Some(f) = &mut self.prints.form {
                    f.save_recipe = on;
                }
                Task::none()
            }
            Pr::UseSuggestion => {
                let Some(s) = self.prints.suggestion.clone() else {
                    return Task::none();
                };
                if self.open_model_id() != Some(s.model) {
                    return Task::none();
                }
                let existing = self.org.data_for(s.model).and_then(|d| d.recipe.clone());
                let Some(recipe) =
                    crate::log_form::recipe_with_settings(existing.as_ref(), s.settings)
                else {
                    return Task::none();
                };
                self.prints.suggestion = None;
                run(engine, move |e| async move {
                    e.set_recipe(s.model, Some(&recipe)).await
                })
            }
            Pr::ToggleRequired(name) => {
                if let Some(f) = &mut self.prints.form
                    && !f.required.remove(name)
                {
                    f.required.insert(name.to_owned());
                }
                Task::none()
            }
            Pr::RemoveRecipeNote(i) => {
                if let Some(f) = &mut self.prints.form
                    && i < f.recipe_notes.len()
                {
                    f.recipe_notes.remove(i);
                }
                Task::none()
            }
            Pr::PickPhotos => Task::perform(
                async {
                    rfd::AsyncFileDialog::new()
                        .set_title(t("form-photo-pick"))
                        .add_filter(t("form-photo-filter"), &["png", "jpg", "jpeg", "webp"])
                        .pick_files()
                        .await
                        .map(|files| files.iter().map(|h| h.path().to_path_buf()).collect())
                        .unwrap_or_default()
                },
                |p| Message::Prints(Pr::PhotosPicked(p)),
            ),
            // Checked as soon as they are picked, so a photo that is too
            // large is refused here, not on Save (#208).
            Pr::PhotosPicked(paths) => Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let mut ok = Vec::new();
                        let mut refused = None;
                        for p in paths {
                            match printdex_core::photos::check_photo(&p) {
                                Ok(()) => ok.push(p),
                                Err(e) => {
                                    refused.get_or_insert(Arc::new(e));
                                }
                            }
                        }
                        (ok, refused)
                    })
                    .await
                    .unwrap_or_default()
                },
                |(ok, refused)| Message::Prints(Pr::PhotosChecked(ok, refused)),
            ),
            Pr::PhotosChecked(paths, refused) => {
                if let Some(f) = &mut self.prints.form
                    && f.mode != FormMode::Recipe
                {
                    if let Some(err) = refused.as_deref().and_then(crate::log_form::error_message) {
                        f.error = Some(err);
                    }
                    for p in paths {
                        if !f.photos.contains(&p) && f.photos.len() < printdex_core::db::MAX_PHOTOS
                        {
                            f.photos.push(p);
                        }
                    }
                }
                Task::none()
            }
            Pr::FileDropped(path) => {
                if is_image(&path) {
                    return self.update(Message::Prints(Pr::PhotosPicked(vec![path])));
                }
                // A sliced file dropped on an open log is its sliced file.
                self.pick_external(path)
            }
            Pr::RemovePendingPhoto(i) => {
                if let Some(f) = &mut self.prints.form
                    && i < f.photos.len()
                {
                    f.photos.remove(i);
                }
                Task::none()
            }
            Pr::Save => self.save_form(),
            Pr::Saved(Ok(saved)) => {
                self.prints.saving = false;
                self.prints.form = None;
                self.prints.form_for = None;
                let Some((attempt, toast)) = saved else {
                    return Task::none();
                };
                // Logged from the queue: back to it (the toast still says
                // it was saved).
                let back = match self.prints.return_to.take() {
                    Some(screen) => self.leave_model(screen),
                    None => Task::none(),
                };
                self.prints.fresh = Some(attempt);
                self.prints.toast_seq += 1;
                let seq = self.prints.toast_seq;
                self.prints.toast = Some(toast);
                Task::batch([
                    back,
                    // The print may have brought maintenance due.
                    self.load_printers_page(),
                    self.check_newly_due(),
                    Task::perform(tokio::time::sleep(TOAST), move |()| {
                        Message::Prints(Pr::HideToast(seq))
                    }),
                    // Once its ring has faded (DESIGN.md "Log a print").
                    Task::perform(
                        tokio::time::sleep(crate::motion::RING_HOLD + crate::motion::RING_FADE),
                        move |()| Message::Prints(Pr::Unmark(attempt)),
                    ),
                ])
            }
            Pr::Saved(Err(e)) => {
                self.prints.saving = false;
                match (crate::log_form::error_message(&e), &mut self.prints.form) {
                    (Some(err), Some(f)) => f.error = Some(err),
                    _ => self.show_error(&e),
                }
                Task::none()
            }
            Pr::HideToast(seq) => {
                if seq == self.prints.toast_seq {
                    self.prints.toast = None;
                }
                Task::none()
            }
            Pr::Unmark(a) => {
                if self.prints.fresh == Some(a) {
                    self.prints.fresh = None;
                }
                Task::none()
            }
            Pr::ShowAll(all) => {
                self.prints.show_all = all;
                Task::none()
            }
            Pr::AskDelete(a) => {
                self.prints.confirm_delete = Some(a);
                Task::none()
            }
            Pr::ConfirmDelete(a) => {
                if self.prints.confirm_delete.take() != Some(a) {
                    return Task::none();
                }
                run(engine, move |e| async move { e.delete_attempt(a).await })
            }
            Pr::SaveAsRecipe(a) => run(
                engine,
                move |e| async move { e.recipe_from_attempt(a).await },
            ),
            Pr::StartNote(a) => {
                let text = self
                    .open_model_id()
                    .and_then(|id| self.org.data_for(id))
                    .and_then(|d| d.attempts.iter().find(|x| x.id == a))
                    .map(|x| x.notes.clone())
                    .unwrap_or_default();
                self.prints.note_for = Some((a, text));
                operation::focus(note_input_id())
            }
            Pr::NoteInput(s) => {
                if let Some((_, text)) = &mut self.prints.note_for {
                    *text = s;
                }
                Task::none()
            }
            Pr::CommitNote => {
                let Some((a, text)) = self.prints.note_for.take() else {
                    return Task::none();
                };
                if text.trim().is_empty() {
                    return Task::none();
                }
                run(engine, move |e| async move {
                    e.note_from_attempt(a, &text).await
                })
            }
            Pr::RemovePhoto(p) => run(engine, move |e| async move { e.remove_photo(p).await }),
            Pr::PhotoShown(path, shown) => {
                self.prints.photo_shown(path, shown);
                Task::none()
            }
            Pr::OpenPhoto(path) => crate::app::launch(move || opener::open(&path)),
            Pr::Printers(p) => {
                self.prints.printers = p;
                Task::none()
            }
            Pr::Done(Ok(())) => Task::none(),
            Pr::Done(Err(e)) => {
                self.show_error(&e);
                Task::none()
            }
        }
    }

    /// The open form of model `id` when it can fill from a sliced file:
    /// a new log, or the recipe editor ("Fill from sliced file").
    fn sliced_form_of(&mut self, id: ModelId) -> Option<&mut LogForm> {
        if self.prints.form_for != Some(id) {
            return None;
        }
        self.prints
            .form
            .as_mut()
            .filter(|f| matches!(f.mode, FormMode::Log | FormMode::Recipe))
    }

    /// The open model's recipe.
    fn open_recipe(&self) -> Option<printdex_core::Recipe> {
        let id = self.prints.form_for?;
        self.org.data_for(id)?.recipe.clone()
    }

    /// The model's sliced files arrived: the first time, the newest is
    /// picked (unless a file was dropped meanwhile); a reopened draft
    /// reads its pick again, or drops it (and what it filled) when its file
    /// is gone, so a saved print never names a file that isn't there.
    /// Without a pick, time and spools prefill as before.
    fn sliced_loaded(&mut self, id: ModelId, list: Vec<SlicedSource>) -> Task<Message> {
        let Some(f) = self.sliced_form_of(id) else {
            return Task::none();
        };
        // The recipe editor starts with no file: filling is asked for.
        let first = !f.sliced_loaded && f.mode == FormMode::Log;
        f.sliced_loaded = true;
        let pre = crate::log_form::preselect(&list, f.last_print_ms)
            .and_then(|(i, _)| list.get(i))
            .map(|s| SlicedChoice {
                source: s.path.clone(),
                plate: None,
            });
        // Files picked from elsewhere stay, first.
        let outside: Vec<SlicedSource> = f
            .sliced
            .drain(..)
            .filter(|s| matches!(s.path, printdex_core::SourcePath::External(_)))
            .collect();
        f.sliced = outside;
        f.sliced.extend(list);
        let pick = match (&f.choice, first) {
            (Some(c), _) => Some(c.clone()),
            (None, true) => pre,
            (None, false) => None,
        };
        match pick {
            Some(c) if f.sliced.iter().any(|s| s.path == c.source) => self.pick_sliced(Some(c)),
            // Only a kept pick can be missing from the list.
            Some(_) => self.pick_sliced(None),
            None => self.sliced_prefill(id),
        }
    }

    /// Picks the sliced file (and plate) to fill from, and reads it.
    fn pick_sliced(&mut self, choice: Option<SlicedChoice>) -> Task<Message> {
        let Some(id) = self.prints.form_for else {
            return Task::none();
        };
        let recipe = self.open_recipe();
        let engine = self.engine.clone();
        let Some(f) = self.sliced_form_of(id) else {
            return Task::none();
        };
        let Some(c) = choice else {
            let before = f.log_parts.clone();
            f.clear_sliced(recipe.as_ref());
            let parts_changed = before != f.log_parts;
            return self.after_sliced(id, parts_changed);
        };
        f.choice = Some(c.clone());
        f.sliced_read = None;
        f.sliced_failed = false;
        let Some(engine) = engine else {
            return Task::none();
        };
        Task::perform(
            async move {
                let read = engine.read_sliced(&c).await.map_err(Arc::new);
                let read = match read {
                    Ok(s) => {
                        let printer = match s.printer.as_deref() {
                            Some(name) => engine.slicer_printer(name).await.unwrap_or_else(|e| {
                                tracing::debug!(error = %e, "slicer printer not matched");
                                None
                            }),
                            None => None,
                        };
                        Ok((s, printer))
                    }
                    Err(e) => Err(e),
                };
                (c, read)
            },
            |(c, read)| Message::Prints(Pr::SlicedRead(c, read)),
        )
    }

    /// A file from outside the libraries (dropped, or "Choose file…")
    /// becomes the open log's sliced file.
    fn pick_external(&mut self, path: PathBuf) -> Task<Message> {
        let Some(id) = self.prints.form_for else {
            return Task::none();
        };
        let Some(f) = self.sliced_form_of(id) else {
            return Task::none();
        };
        let Some(source) = crate::log_form::external_source(path) else {
            return Task::none();
        };
        let choice = SlicedChoice {
            source: source.path.clone(),
            plate: None,
        };
        if !f.sliced.iter().any(|s| s.path == source.path) {
            f.sliced.insert(0, source);
        }
        self.pick_sliced(Some(choice))
    }

    /// The picked file was read: untouched fields fill from it, then time
    /// and spools follow.
    fn sliced_read(
        &mut self,
        choice: SlicedChoice,
        read: Result<(SlicedSettings, Option<String>), Arc<CoreError>>,
    ) -> Task<Message> {
        let Some(id) = self.prints.form_for else {
            return Task::none();
        };
        let recipe = self.open_recipe();
        let Some(f) = self.sliced_form_of(id) else {
            return Task::none();
        };
        // A read for an earlier pick is dropped.
        if f.choice.as_ref() != Some(&choice) {
            return Task::none();
        }
        let before = f.log_parts.clone();
        match read {
            Ok((s, printer)) => {
                f.apply_sliced(&s, recipe.as_ref(), printer);
                f.sliced_read = Some(s);
            }
            Err(e) => {
                tracing::debug!(error = %e, "sliced file not read");
                f.sliced_failed = true;
            }
        }
        let parts_changed = before != f.log_parts;
        self.after_sliced(id, parts_changed)
    }

    /// After the sliced pick changed: time and spools again, and the
    /// queue line when the parts logged changed.
    fn after_sliced(&self, id: ModelId, parts_changed: bool) -> Task<Message> {
        // Time, spools and parts are a log's, not the recipe's.
        if self
            .prints
            .form
            .as_ref()
            .is_some_and(|f| f.mode == FormMode::Recipe)
        {
            return Task::none();
        }
        let line = if parts_changed {
            self.reload_queue_line()
        } else {
            Task::none()
        };
        Task::batch([self.sliced_prefill(id), line])
    }

    /// Time and spools for the open log, from its sliced pick (if any)
    /// and the parts logged.
    fn sliced_prefill(&self, id: ModelId) -> Task<Message> {
        let (Some(engine), Some(f)) = (self.engine.clone(), self.prints.form.as_ref()) else {
            return Task::none();
        };
        if f.mode != FormMode::Log {
            return Task::none();
        }
        let choice = f.choice.clone();
        let parts = f.log_parts.clone();
        let (e2, c2, p2) = (engine.clone(), choice.clone(), parts.clone());
        let (t1, t2) = (choice.clone(), choice.clone());
        Task::batch([
            Task::perform(
                async move {
                    engine
                        .usage_prefill(id, &parts, choice.as_ref())
                        .await
                        .unwrap_or_default()
                },
                move |rows| Message::Prints(Pr::Prefill(t1, rows)),
            ),
            Task::perform(
                async move {
                    e2.duration_estimate(id, &p2, c2.as_ref())
                        .await
                        .ok()
                        .flatten()
                },
                move |d| Message::Prints(Pr::DurationPrefill(t2, d)),
            ),
        ])
    }

    fn save_form(&mut self) -> Task<Message> {
        let (Some(id), Some(form)) = (self.open_model_id(), self.prints.form.as_mut()) else {
            return Task::none();
        };
        if self.prints.saving {
            return Task::none();
        }
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let photos = form.photos.clone();
        let data = self
            .org
            .data
            .as_ref()
            .filter(|(m, _)| *m == id)
            .map(|(_, d)| d);
        let task = match form.mode {
            FormMode::Log => match form.new_attempt() {
                Ok(new) => {
                    let earlier = data.map_or(&[][..], |d| d.attempts.as_slice());
                    let toast = saved_toast(earlier, new.result, !new.notes.trim().is_empty());
                    let as_recipe = form.saves_recipe();
                    Task::perform(
                        async move {
                            let a = engine.log_attempt(id, &new).await?;
                            if as_recipe {
                                engine.recipe_from_first_success(a).await?;
                            }
                            for p in photos {
                                engine.add_photo(a, &p).await?;
                            }
                            Ok(Some((a, toast)))
                        },
                        |r: Result<_, CoreError>| Message::Prints(Pr::Saved(r.map_err(Arc::new))),
                    )
                }
                Err(e) => {
                    form.error = Some(e);
                    return Task::none();
                }
            },
            FormMode::Edit(a) => {
                let Some(old) = data.and_then(|d| d.attempts.iter().find(|x| x.id == a)) else {
                    self.prints.form = None;
                    return Task::none();
                };
                match form.updated(old) {
                    Ok(updated) => Task::perform(
                        async move {
                            engine.update_attempt(&updated).await?;
                            for p in photos {
                                engine.add_photo(updated.id, &p).await?;
                            }
                            Ok(None)
                        },
                        |r: Result<_, CoreError>| Message::Prints(Pr::Saved(r.map_err(Arc::new))),
                    ),
                    Err(e) => {
                        form.error = Some(e);
                        return Task::none();
                    }
                }
            }
            FormMode::Recipe => match form.to_recipe() {
                Ok(recipe) => Task::perform(
                    async move {
                        engine.set_recipe(id, recipe.as_ref()).await?;
                        Ok(None)
                    },
                    |r: Result<_, CoreError>| Message::Prints(Pr::Saved(r.map_err(Arc::new))),
                ),
                Err(e) => {
                    form.error = Some(e);
                    return Task::none();
                }
            },
        };
        form.error = None;
        self.prints.saving = true;
        task
    }
}

/// How many of a model's newest sliced files the recipe card tries before
/// it gives up: a file that gives no settings is passed over.
const SUGGEST_TRIES: usize = 3;

/// What model `id`'s newest sliced file that gives settings suggests for
/// its recipe; `None` when no file does. Read errors only skip a file.
async fn suggestion_for(engine: &Engine, id: ModelId) -> Option<Suggestion> {
    let sources = engine.sliced_sources(id).await.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "could not list sliced files");
        Vec::new()
    });
    for src in sources.into_iter().take(SUGGEST_TRIES) {
        let choice = SlicedChoice {
            source: src.path.clone(),
            plate: None,
        };
        let Ok(read) = engine.read_sliced(&choice).await else {
            continue;
        };
        let printer = match read.printer.as_deref() {
            Some(name) => engine.slicer_printer(name).await.ok().flatten(),
            None => None,
        };
        if let Some(settings) = crate::log_form::suggested_settings(&read, printer) {
            return Some(Suggestion {
                model: id,
                file: src.file_name,
                settings,
            });
        }
    }
    None
}

/// Fills the print's material and filament from a picked spool, where
/// the user left them empty, so sidecars and search keep the filament.
fn fill_from_spool(ui: &crate::filament_ui::FilamentUi, f: &mut LogForm, spool: SpoolId) {
    let Some((fv, _)) = ui.spool(spool) else {
        return;
    };
    if f.material.trim().is_empty() {
        f.material = fv.filament.material.label().to_owned();
    }
    if f.filament.trim().is_empty() {
        let brand_name = [fv.filament.brand.trim(), fv.filament.name.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        f.filament = brand_name;
    }
}

/// Whether `field` has the form's error.
pub fn has_error(form: &LogForm, field: Field) -> bool {
    form.error.as_ref().is_some_and(|(f, _)| *f == field)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_log_with_input_stays_as_a_draft() {
        use crate::log_form::LogForm;
        let id = ModelId::new();
        // Nothing typed: closing loses nothing, so no draft.
        let mut ui = PrintsUi {
            form: Some(LogForm::log(None, None)),
            form_for: Some(id),
            ..PrintsUi::default()
        };
        assert!(!ui.close_form());
        assert!(ui.draft.is_none());
        // An outcome picked: kept for that model.
        let mut f = LogForm::log(None, None);
        f.outcome = Some(AttemptResult::Failed);
        ui.form = Some(f);
        ui.form_for = Some(id);
        assert!(ui.close_form());
        assert_eq!(ui.draft.as_ref().map(|(m, _)| *m), Some(id));
        assert!(ui.form.is_none());
    }

    #[test]
    fn failed_photo_is_asked_again_when_the_view_changes() {
        let mut ui = PrintsUi::default();
        let (a, b) = (PathBuf::from("a.png"), PathBuf::from("b.png"));
        let m = Some(ModelId::new());
        let view = (m, false);
        assert_eq!(
            ui.photos_to_request(view, vec![a.clone(), b.clone()]),
            vec![a.clone(), b.clone()]
        );
        ui.photo_shown(a.clone(), Some(PathBuf::from("a-shown.jpg")));
        ui.photo_shown(b.clone(), None);
        assert_eq!(ui.shown_photo(&a), Some(Path::new("a-shown.jpg")));
        assert_eq!(ui.shown_photo(&b), None);
        // Same view: nothing again (no retry loop on every message).
        assert!(
            ui.photos_to_request(view, vec![a.clone(), b.clone()])
                .is_empty()
        );
        // The form opens: only the failed one is asked again.
        assert_eq!(
            ui.photos_to_request((m, true), vec![a.clone(), b.clone()]),
            vec![b.clone()]
        );
        assert!(ui.photos_to_request((m, true), vec![a, b]).is_empty());
    }

    fn tried(result: AttemptResult) -> printdex_core::Attempt {
        printdex_core::Attempt {
            id: AttemptId::new(),
            printed_at: 0,
            result,
            settings: printdex_core::PrintSettings::default(),
            duration_min: None,
            notes: String::new(),
            parts: vec![],
            photos: vec![],
            number: 1,
            updated_at: 0,
            spools: vec![],
            queue_count: false,
            sliced_from: None,
            from_queue: false,
        }
    }

    #[test]
    fn saved_toast_notices_effort_that_paid_off() {
        use AttemptResult::{Failed, Partial, Success};
        assert_eq!(
            saved_toast(&[], Success, false),
            "Attempt 1 saved. Printed on the first try."
        );
        assert_eq!(
            saved_toast(&[tried(Failed), tried(Partial)], Success, false),
            "Attempt 3 saved. First success, after 2 tries that didn’t work."
        );
        // Not the first success: no fanfare.
        assert_eq!(
            saved_toast(&[tried(Success), tried(Failed)], Success, false),
            "Attempt 3 saved"
        );
        assert_eq!(
            saved_toast(&[], Failed, true),
            "Attempt 1 saved. “Add as note” on it keeps the fix in the recipe."
        );
        assert_eq!(saved_toast(&[], Failed, false), "Attempt 1 saved");
    }

    #[test]
    fn printer_suggestions_prefer_prefix() {
        let ui = PrintsUi {
            printers: vec!["Prusa MK4".into(), "Bambu P1S".into(), "MK3S".into()],
            ..PrintsUi::default()
        };
        assert_eq!(ui.printer_suggestions("mk"), ["MK3S", "Prusa MK4"]);
        assert_eq!(ui.printer_suggestions("Prusa MK4"), Vec::<String>::new());
        assert_eq!(ui.printer_suggestions("").len(), 3);
    }

    #[test]
    fn only_images_are_taken_from_drops() {
        assert!(is_image(std::path::Path::new("/a/b.JPG")));
        assert!(!is_image(std::path::Path::new("/a/b.stl")));
    }
}
