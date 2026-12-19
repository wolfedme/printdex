//! The Printers screen: every printer with how much it printed and which
//! maintenance jobs are due, plus the forms that add printers, edit jobs
//! and record work (printer maintenance design §9).

use std::sync::Arc;

use iced::Task;
use iced::widget::{Id, operation};
use printdex_core::maintenance::{self, Job, State, presets};
use printdex_core::{
    CoreError, DoneId, HistoryEntry, JobId, LastMaintained, Maintenance, NewlyDue, PrinterId,
    PrinterView, ReadingId, Volume,
};

use crate::app::{App, Message, Screen};
use crate::i18n::{Arg, t, t_args};
use crate::log_form::{parse_date, today};

/// The first field of an open panel, focused when it opens.
pub fn panel_input_id() -> Id {
    Id::new("printers-panel")
}

/// What the panel at the top of the page is doing.
#[derive(Clone, Debug, PartialEq)]
pub enum Panel {
    Add(AddForm),
    Job(JobForm),
    DoneEarlier(DoneForm),
    Counter(CounterForm),
    Rename(RenameForm),
    Confirm(Confirm),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confirm {
    DeletePrinter(PrinterId),
    Reset(PrinterId),
    RemoveJob(JobId),
}

#[derive(Clone, Debug, PartialEq)]
pub struct AddForm {
    pub name: String,
    /// What the Model field shows: the model's name, or what is being
    /// typed to find one.
    pub query: String,
    /// Preset key; `None` starts without jobs.
    pub model: Option<String>,
    /// The model was chosen by hand, so it stops following the name.
    pub picked: bool,
    /// The known printers are showing under the Model field.
    pub menu: bool,
    /// `query` was typed since the menu opened, so it filters the menu.
    pub typed: bool,
    pub last: LastMaintained,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobForm {
    pub id: Option<JobId>,
    pub printer: PrinterId,
    pub title: String,
    pub how_to: String,
    pub hours: String,
    pub days: String,
    pub kg: String,
    pub as_needed: bool,
    pub source: String,
    pub error: Option<(JobInput, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobInput {
    Title,
    HowTo,
    Hours,
    Days,
    Kg,
    Source,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DoneForm {
    pub job: JobId,
    pub date: String,
    pub note: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CounterForm {
    pub printer: PrinterId,
    pub hours: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenameForm {
    pub printer: PrinterId,
    pub name: String,
    pub rewrite: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Px {
    Load,
    Loaded(Result<Maintenance, Arc<CoreError>>),
    /// Show one printer's detail, or the overview.
    Open(Option<PrinterId>),
    HistoryLoaded(PrinterId, Result<Vec<HistoryEntry>, Arc<CoreError>>),
    /// Mark done now (undo in the toast).
    Done(JobId),
    Marked(Result<(String, DoneId), Arc<CoreError>>),
    Undo,
    HideToast(u64),
    DoneEarlier(JobId),
    // Add printer.
    Add(Option<String>),
    AddName(String),
    AddQuery(String),
    AddModel(Option<String>),
    /// Open or close the Model field's menu.
    AddMenu,
    /// Close the Model field's menu, keeping the model.
    AddMenuClose,
    AddLast(LastMaintained),
    Added(Result<PrinterId, Arc<CoreError>>),
    // Jobs.
    NewJob(PrinterId),
    EditJob(JobId),
    JobInput(JobInput, String),
    JobAsNeeded(bool),
    // Printer actions.
    Counter(PrinterId),
    Rename(PrinterId),
    RenameRewrite(bool),
    Archive(PrinterId, bool),
    Ask(Confirm),
    RemoveDone(DoneId),
    RemoveReading(ReadingId),
    // Panel text fields without their own message.
    Text(String),
    Note(String),
    Save,
    Cancel,
    Saved(Result<(), Arc<CoreError>>),
    /// Jobs that just became due, to announce.
    NewlyDue(Vec<NewlyDue>),
    // Build volume on the printer's page.
    /// Typing in one of the three fields (X, Y, Z).
    VolumeInput(usize, String),
    /// Enter: saves a valid volume (leaving the printer or the page does
    /// too).
    VolumeCommit,
    /// The volume of this printer was saved, or not.
    VolumeSaved(PrinterId, Result<(), Arc<CoreError>>),
}

/// The build volume fields while they are being edited. Invalid text stays
/// here and is never saved.
#[derive(Clone, Debug, PartialEq)]
pub struct VolumeDraft {
    pub printer: PrinterId,
    pub text: [String; 3],
    /// Fields to draw in the error style.
    pub invalid: [bool; 3],
}

/// The largest side a printer can be given, in mm (the engine's limit).
const VOLUME_MAX: u16 = 2000;

impl VolumeDraft {
    pub fn new(printer: PrinterId, volume: Option<Volume>) -> VolumeDraft {
        VolumeDraft {
            printer,
            text: volume_text(volume),
            invalid: [false; 3],
        }
    }

    /// What the fields hold: no volume when all are empty, else every side
    /// 1..=2000 mm. `Err` says which fields are wrong.
    pub fn parse(&self) -> Result<Option<Volume>, [bool; 3]> {
        parse_volume(&self.text)
    }
}

/// The three sides as field text.
pub fn volume_text(volume: Option<Volume>) -> [String; 3] {
    match volume {
        Some(Volume(v)) => v.map(|n| n.to_string()),
        None => Default::default(),
    }
}

pub fn parse_volume(text: &[String; 3]) -> Result<Option<Volume>, [bool; 3]> {
    if text.iter().all(|s| s.trim().is_empty()) {
        return Ok(None);
    }
    let sides: [Option<u16>; 3] = text.each_ref().map(|s| {
        s.trim()
            .parse::<u16>()
            .ok()
            .filter(|n| (1..=VOLUME_MAX).contains(n))
    });
    match sides {
        [Some(x), Some(y), Some(z)] => Ok(Some(Volume([x, y, z]))),
        _ => Err(sides.map(|s| s.is_none())),
    }
}

/// The toast after Done.
#[derive(Clone, Debug, PartialEq)]
pub struct DoneToast {
    pub text: String,
    pub undo: Option<DoneId>,
    pub seq: u64,
}

#[derive(Debug, Default)]
pub struct PrintersUi {
    pub loaded: bool,
    pub page: Maintenance,
    /// The printer whose detail shows; `None` shows them all.
    pub open: Option<PrinterId>,
    pub history: Vec<HistoryEntry>,
    pub panel: Option<Panel>,
    pub error: Option<String>,
    pub toast: Option<DoneToast>,
    /// The build volume being typed on the open printer.
    pub volume: Option<VolumeDraft>,
    /// Volumes sent to the engine to save, for tests.
    #[cfg(test)]
    pub volume_saves: Vec<(PrinterId, Option<Volume>)>,
}

/// Each printer that counts for fit, with its volume.
fn fit_set(m: &Maintenance) -> Vec<(PrinterId, Volume)> {
    m.printers
        .iter()
        .filter_map(|v| v.printer.build_volume.map(|vol| (v.printer.id, vol)))
        .collect()
}

impl PrintersUi {
    pub fn printer(&self, id: PrinterId) -> Option<&PrinterView> {
        self.page.printers.iter().find(|p| p.printer.id == id)
    }

    pub fn job(&self, id: JobId) -> Option<(&PrinterView, &Job)> {
        self.page
            .printers
            .iter()
            .find_map(|p| p.jobs.iter().find(|j| j.job.id == id).map(|j| (p, &j.job)))
    }

    /// Due jobs, for the sidebar badge.
    pub fn due_count(&self) -> usize {
        self.page.due_count()
    }
}

impl AddForm {
    pub fn new(name: Option<String>) -> AddForm {
        let from_log = name.is_some();
        let model = Some(guess_or_generic(name.as_deref().unwrap_or_default()));
        AddForm {
            query: model_label(model.as_deref()),
            model,
            picked: false,
            menu: false,
            typed: false,
            name: name.unwrap_or_default(),
            // A printer from the log has history worth counting.
            last: if from_log {
                LastMaintained::Unknown
            } else {
                LastMaintained::Today
            },
            error: None,
        }
    }

    /// The name changed: the model follows it until one is chosen by hand.
    pub fn set_name(&mut self, name: String) {
        if !self.picked {
            self.model = Some(guess_or_generic(&name));
            self.query = model_label(self.model.as_deref());
        }
        self.name = name;
        self.error = None;
    }

    /// Typing in the Model field: the best match is the model straight
    /// away, the menu shows the rest.
    pub fn type_model(&mut self, query: String) {
        if let Some(best) = presets::search(&query).first()
            && !query.trim().is_empty()
        {
            self.model = Some(best.key.clone());
            self.picked = true;
        }
        self.query = query;
        self.menu = true;
        self.typed = true;
    }

    /// A model chosen from the menu; `None` is "No list".
    pub fn pick(&mut self, model: Option<String>) {
        self.model = model;
        self.picked = true;
        self.close_menu();
    }

    pub fn toggle_menu(&mut self) {
        if self.menu {
            self.close_menu();
        } else {
            self.menu = true;
            self.typed = false;
        }
    }

    /// Closing the menu puts the chosen model's name back in the field.
    pub fn close_menu(&mut self) {
        self.menu = false;
        self.typed = false;
        self.query = model_label(self.model.as_deref());
    }

    /// What the menu lists: matches for what was typed, else every model.
    pub fn suggestions(&self) -> Vec<&'static presets::Preset> {
        if self.typed {
            presets::search(&self.query)
        } else {
            presets::all().iter().collect()
        }
    }
}

/// The Model field's text for a preset key; `None` is "No list".
pub fn model_label(model: Option<&str>) -> String {
    match model.and_then(presets::get) {
        Some(p) => p.name.clone(),
        None => t("printers-model-none"),
    }
}

/// The model a name suggests, else the general list.
fn guess_or_generic(name: &str) -> String {
    presets::guess(name).map_or_else(|| presets::GENERIC.to_owned(), |p| p.key.clone())
}

/// Whole hours, days or a kg amount; blank is none.
fn opt_number(s: &str, max: f64) -> Result<Option<f64>, ()> {
    let s = s.trim().replace(',', ".");
    if s.is_empty() {
        return Ok(None);
    }
    let v: f64 = s.parse().map_err(|_| ())?;
    if v > 0.0 && v <= max {
        Ok(Some(v))
    } else {
        Err(())
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "checked positive and bounded"
)]
fn whole(v: f64) -> u32 {
    v.round().max(1.0) as u32
}

/// "1.5" kg for 1500 g, "3" for 3000.
pub fn kg_text(g: u32) -> String {
    let kg = f64::from(g) / 1000.0;
    let s = format!("{kg:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl JobForm {
    pub fn new(printer: PrinterId) -> JobForm {
        JobForm {
            id: None,
            printer,
            title: String::new(),
            how_to: String::new(),
            hours: String::new(),
            days: String::new(),
            kg: String::new(),
            as_needed: false,
            source: String::new(),
            error: None,
        }
    }

    pub fn edit(j: &Job) -> JobForm {
        JobForm {
            id: Some(j.id),
            printer: j.printer,
            title: j.title.clone(),
            how_to: j.how_to.clone(),
            hours: j.every.hours.map(|h| h.to_string()).unwrap_or_default(),
            days: j.every.days.map(|d| d.to_string()).unwrap_or_default(),
            kg: j.every.grams.map(kg_text).unwrap_or_default(),
            as_needed: j.as_needed,
            source: j.source_url.clone().unwrap_or_default(),
            error: None,
        }
    }

    pub fn set(&mut self, field: JobInput, v: String) {
        let slot = match field {
            JobInput::Title => &mut self.title,
            JobInput::HowTo => &mut self.how_to,
            JobInput::Hours => &mut self.hours,
            JobInput::Days => &mut self.days,
            JobInput::Kg => &mut self.kg,
            JobInput::Source => &mut self.source,
        };
        *slot = v;
        self.error = None;
    }

    /// The job the form describes, on top of `base` when editing.
    pub fn build(&self, base: Option<&Job>, now: i64) -> Result<Job, (JobInput, String)> {
        let mut j = base
            .cloned()
            .unwrap_or_else(|| Job::new(self.printer, &self.title, now));
        j.title = self.title.trim().to_owned();
        if j.title.is_empty() {
            return Err((JobInput::Title, t("printers-error-title")));
        }
        j.how_to = self.how_to.trim().to_owned();
        let bad = |f| (f, t("printers-error-number"));
        let hours = opt_number(&self.hours, 100_000.0).map_err(|()| bad(JobInput::Hours))?;
        let days = opt_number(&self.days, 100_000.0).map_err(|()| bad(JobInput::Days))?;
        let kg = opt_number(&self.kg, 100.0).map_err(|()| bad(JobInput::Kg))?;
        j.every.hours = hours.map(whole);
        j.every.days = days.map(whole);
        j.every.grams = kg.map(|k| whole(k * 1000.0));
        j.as_needed = self.as_needed;
        if !j.as_needed && j.every.is_empty() {
            return Err((JobInput::Hours, t("printers-error-interval")));
        }
        let src = self.source.trim();
        j.source_url = (!src.is_empty()).then(|| src.to_owned());
        if j.source_url
            .as_deref()
            .is_some_and(|u| !(u.starts_with("http://") || u.starts_with("https://")))
        {
            return Err((JobInput::Source, t("printers-error-link")));
        }
        Ok(j)
    }
}

/// Print hours as typed ("1,234", "1234.5") to minutes.
pub fn parse_hours(s: &str) -> Option<u64> {
    let clean: String = s
        .trim()
        .trim_end_matches('h')
        .trim()
        .chars()
        .filter(|c| !matches!(c, ',' | '\'' | ' ' | '\u{a0}'))
        .collect();
    let h: f64 = clean.parse().ok()?;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked non-negative and bounded"
    )]
    ((0.0..=166_000.0).contains(&h)).then(|| (h * 60.0).round() as u64)
}

fn arc<T>(r: Result<T, CoreError>) -> Result<T, Arc<CoreError>> {
    r.map_err(Arc::new)
}

impl App {
    pub fn open_printers(&mut self) -> Task<Message> {
        self.screen = Screen::Printers;
        self.printers.open = None;
        self.on_printers(Px::Load)
    }

    pub fn load_printers_page(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(async move { arc(engine.maintenance().await) }, |r| {
            Message::Printers(Px::Loaded(r))
        })
    }

    /// Checks for jobs that just became due (at launch and after prints).
    pub fn check_newly_due(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { engine.newly_due().await.unwrap_or_default() },
            |d| Message::Printers(Px::NewlyDue(d)),
        )
    }

    fn load_history(&self, id: PrinterId) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { arc(engine.printer_history(id).await) },
            move |r| Message::Printers(Px::HistoryLoaded(id, r)),
        )
    }

    /// Saves the typed build volume when it is valid and differs from the
    /// saved one. Invalid text stays in the fields, marked, and saves nothing.
    fn commit_volume(&mut self, engine: &printdex_core::Engine) -> Task<Message> {
        let ui = &mut self.printers;
        let Some(draft) = &mut ui.volume else {
            return Task::none();
        };
        let volume = match draft.parse() {
            Ok(v) => v,
            Err(bad) => {
                draft.invalid = bad;
                return Task::none();
            }
        };
        let id = draft.printer;
        let Some(mut p) = ui
            .printer(id)
            .map(|v| v.printer.clone())
            .filter(|p| p.build_volume != volume)
        else {
            ui.volume = None;
            return Task::none();
        };
        p.build_volume = volume;
        #[cfg(test)]
        ui.volume_saves.push((id, volume));
        let engine = engine.clone();
        Task::perform(
            async move { arc(engine.update_printer(&p).await) },
            move |r| Message::Printers(Px::VolumeSaved(id, r)),
        )
    }

    /// Leaving the printers page (for another screen) saves a volume typed
    /// but not confirmed; invalid text is dropped.
    pub(crate) fn leave_printers(&mut self) -> Task<Message> {
        let commit = match self.engine.clone() {
            Some(engine) => self.commit_volume(&engine),
            None => Task::none(),
        };
        self.printers.volume = None;
        commit
    }

    fn printers_job<F>(&mut self, job: F) -> Task<Message>
    where
        F: Future<Output = Result<(), CoreError>> + Send + 'static,
    {
        Task::perform(async move { arc(job.await) }, |r| {
            Message::Printers(Px::Saved(r))
        })
    }

    /// Shows the Done toast in the undo toast's place.
    fn printers_toast(&mut self, text: String, undo: Option<DoneId>) -> Task<Message> {
        self.files.toast = None;
        self.files.note = None;
        self.files.info = None;
        self.queue.toast = None;
        self.files.toast_seq += 1;
        let seq = self.files.toast_seq;
        self.printers.toast = Some(DoneToast { text, undo, seq });
        Task::perform(
            async { tokio::time::sleep(crate::files::TOAST).await },
            move |()| Message::Printers(Px::HideToast(seq)),
        )
    }

    /// The Done toast, unless a newer toast took its place.
    pub fn visible_printers_toast(&self) -> Option<&DoneToast> {
        self.printers.toast.as_ref().filter(|q| {
            q.seq == self.files.toast_seq
                && self.files.toast.is_none()
                && self.files.note.is_none()
                && self.files.info.is_none()
        })
    }

    /// The printers that count for fit changed (a volume typed, one
    /// archived): "Fits on" chips of printers that no longer count go, and
    /// the results and their cards are read again against the new volumes.
    fn fit_printers_changed(&mut self) -> Task<Message> {
        if !self.search.loaded {
            return Task::none();
        }
        let printers = self.fit_printers();
        self.chips
            .retain(|c| crate::filters::is_valid(*c, &printers));
        let filter = crate::filters::to_filter(&self.chips, &printers);
        let ticket = self
            .search
            .update(|q| q.filter = filter)
            .unwrap_or_else(|| self.search.refresh());
        self.run_search(ticket)
    }

    pub fn on_printers(&mut self, msg: Px) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let ui = &mut self.printers;
        match msg {
            Px::Load => {
                let page = self.load_printers_page();
                return match self.printers.open {
                    Some(id) => Task::batch([page, self.load_history(id)]),
                    None => page,
                };
            }
            Px::Loaded(r) => match r {
                Ok(m) => {
                    // Jobs whose progress changed (Done, undo, a print)
                    // ease to it on screen.
                    if ui.loaded {
                        let now = std::time::Instant::now();
                        for jv in m.printers.iter().flat_map(|pv| pv.jobs.iter()) {
                            let was = ui
                                .page
                                .printers
                                .iter()
                                .flat_map(|pv| pv.jobs.iter())
                                .find(|o| o.job.id == jv.job.id);
                            if let Some(was) = was
                                && (was.status.progress - jv.status.progress).abs() > 0.001
                            {
                                self.motion.value_changed(
                                    crate::motion::value_key("job", jv.job.id),
                                    was.status.progress,
                                    now,
                                );
                            }
                        }
                    }
                    // The first load (at launch) is what the search
                    // already reads with.
                    let first = !ui.loaded;
                    let before = fit_set(&ui.page);
                    let after = fit_set(&m);
                    ui.page = m;
                    ui.loaded = true;
                    if ui.open.is_some_and(|id| ui.printer(id).is_none()) {
                        ui.open = None;
                    }
                    if !first && before != after {
                        return self.fit_printers_changed();
                    }
                }
                Err(e) => ui.error = Some(crate::app::error_text(&e)),
            },
            Px::Open(id) => {
                // Leaving the printer saves a volume typed but not confirmed.
                let commit = self.leave_printers();
                let ui = &mut self.printers;
                ui.open = id;
                ui.panel = None;
                ui.history.clear();
                return match id {
                    Some(id) => Task::batch([commit, self.load_history(id)]),
                    None => commit,
                };
            }
            Px::HistoryLoaded(id, r) => {
                if ui.open == Some(id) {
                    match r {
                        Ok(h) => ui.history = h,
                        Err(e) => ui.error = Some(crate::app::error_text(&e)),
                    }
                }
            }
            Px::Done(job) => {
                let title = ui
                    .job(job)
                    .map(|(_, j)| j.title.clone())
                    .unwrap_or_default();
                let at = crate::format::now_ms();
                return Task::perform(
                    async move { arc(engine.mark_done(job, at, "").await.map(|d| (title, d))) },
                    |r| Message::Printers(Px::Marked(r)),
                );
            }
            Px::Marked(r) => {
                let reload = self.on_printers(Px::Load);
                return match r {
                    Ok((title, id)) => Task::batch([
                        reload,
                        self.printers_toast(
                            t_args("printers-done-toast", &[("job", Arg::str(title))]),
                            Some(id),
                        ),
                    ]),
                    Err(e) => {
                        self.printers.error = Some(crate::app::error_text(&e));
                        reload
                    }
                };
            }
            Px::Undo => {
                let Some(id) = ui.toast.take().and_then(|t| t.undo) else {
                    return Task::none();
                };
                return self.printers_job(async move { engine.undo_done(id).await });
            }
            Px::HideToast(seq) => {
                if ui.toast.as_ref().is_some_and(|t| t.seq == seq) {
                    ui.toast = None;
                }
            }
            Px::DoneEarlier(job) => {
                ui.panel = Some(Panel::DoneEarlier(DoneForm {
                    job,
                    date: today(),
                    note: String::new(),
                    error: None,
                }));
                return operation::focus(panel_input_id());
            }
            Px::Add(name) => {
                ui.panel = Some(Panel::Add(AddForm::new(name)));
                return operation::focus(panel_input_id());
            }
            Px::AddName(v) => {
                if let Some(Panel::Add(f)) = &mut ui.panel {
                    f.set_name(v);
                }
            }
            Px::AddQuery(v) => {
                if let Some(Panel::Add(f)) = &mut ui.panel {
                    f.type_model(v);
                }
            }
            Px::AddModel(m) => {
                if let Some(Panel::Add(f)) = &mut ui.panel {
                    f.pick(m);
                }
            }
            Px::AddMenu => {
                if let Some(Panel::Add(f)) = &mut ui.panel {
                    f.toggle_menu();
                }
            }
            Px::AddMenuClose => {
                if let Some(Panel::Add(f)) = &mut ui.panel {
                    f.close_menu();
                }
            }
            Px::AddLast(l) => {
                if let Some(Panel::Add(f)) = &mut ui.panel {
                    f.last = l;
                }
            }
            Px::Added(r) => match r {
                Ok(id) => {
                    ui.panel = None;
                    ui.error = None;
                    ui.open = Some(id);
                    return self.on_printers(Px::Load);
                }
                Err(e) => return self.on_printers(Px::Saved(Err(e))),
            },
            Px::NewJob(p) => {
                ui.panel = Some(Panel::Job(JobForm::new(p)));
                return operation::focus(panel_input_id());
            }
            Px::EditJob(id) => {
                if let Some((_, j)) = ui.job(id) {
                    ui.panel = Some(Panel::Job(JobForm::edit(j)));
                    return operation::focus(panel_input_id());
                }
            }
            Px::JobInput(field, v) => {
                if let Some(Panel::Job(f)) = &mut ui.panel {
                    f.set(field, v);
                }
            }
            Px::JobAsNeeded(v) => {
                if let Some(Panel::Job(f)) = &mut ui.panel {
                    f.as_needed = v;
                    f.error = None;
                }
            }
            Px::Counter(p) => {
                let hours = ui
                    .printer(p)
                    .map(|v| format!("{:.0}", v.total.hours()))
                    .unwrap_or_default();
                ui.panel = Some(Panel::Counter(CounterForm {
                    printer: p,
                    hours,
                    error: None,
                }));
                return Task::batch([
                    operation::focus(panel_input_id()),
                    operation::select_all(panel_input_id()),
                ]);
            }
            Px::Rename(p) => {
                if let Some(v) = ui.printer(p) {
                    ui.panel = Some(Panel::Rename(RenameForm {
                        printer: p,
                        name: v.printer.name.clone(),
                        rewrite: true,
                        error: None,
                    }));
                    return operation::focus(panel_input_id());
                }
            }
            Px::RenameRewrite(v) => {
                if let Some(Panel::Rename(f)) = &mut ui.panel {
                    f.rewrite = v;
                }
            }
            Px::Archive(id, archived) => {
                let Some(mut p) = ui
                    .printer(id)
                    .map(|v| v.printer.clone())
                    .or_else(|| ui.page.archived.iter().find(|p| p.id == id).cloned())
                else {
                    return Task::none();
                };
                p.archived = archived;
                if archived {
                    ui.open = None;
                }
                return self.printers_job(async move { engine.update_printer(&p).await });
            }
            Px::Ask(c) => ui.panel = Some(Panel::Confirm(c)),
            Px::RemoveDone(id) => {
                return self.printers_job(async move { engine.undo_done(id).await });
            }
            Px::RemoveReading(id) => {
                return self.printers_job(async move { engine.remove_reading(id).await });
            }
            Px::Text(v) => match &mut ui.panel {
                Some(Panel::DoneEarlier(f)) => {
                    f.date = v;
                    f.error = None;
                }
                Some(Panel::Counter(f)) => {
                    f.hours = v;
                    f.error = None;
                }
                Some(Panel::Rename(f)) => {
                    f.name = v;
                    f.error = None;
                }
                _ => {}
            },
            Px::Note(v) => {
                if let Some(Panel::DoneEarlier(f)) = &mut ui.panel {
                    f.note = v;
                }
            }
            Px::VolumeInput(axis, v) => {
                if let Some(id) = ui.open {
                    let saved = ui.printer(id).and_then(|v| v.printer.build_volume);
                    let draft = ui.volume.get_or_insert_with(|| VolumeDraft::new(id, saved));
                    if draft.printer != id {
                        *draft = VolumeDraft::new(id, saved);
                    }
                    if let (Some(t), Some(bad)) =
                        (draft.text.get_mut(axis), draft.invalid.get_mut(axis))
                    {
                        *t = v;
                        *bad = false;
                    }
                }
            }
            Px::VolumeCommit => return self.commit_volume(&engine),
            Px::VolumeSaved(id, r) => {
                match r {
                    Ok(()) => {
                        ui.error = None;
                        // Another printer's draft may be open by now.
                        if ui.volume.as_ref().is_some_and(|d| d.printer == id) {
                            ui.volume = None;
                        }
                    }
                    Err(e) => ui.error = Some(crate::app::error_text(&e)),
                }
                return self.on_printers(Px::Load);
            }
            Px::Cancel => ui.panel = None,
            Px::Save => return self.save_printers_panel(engine),
            Px::Saved(r) => {
                match r {
                    Ok(()) => {
                        ui.error = None;
                        ui.panel = None;
                    }
                    Err(e) => {
                        let text = match &*e {
                            CoreError::NameTaken(n) => {
                                t_args("printers-error-taken", &[("name", Arg::str(n.clone()))])
                            }
                            e => crate::app::error_text(e),
                        };
                        match &mut ui.panel {
                            Some(Panel::Add(f)) => f.error = Some(text),
                            Some(Panel::Rename(f)) => f.error = Some(text),
                            _ => ui.error = Some(text),
                        }
                    }
                }
                return self.on_printers(Px::Load);
            }
            Px::NewlyDue(due) => {
                // One note for all of them; the badge stays until done.
                let text = match due.as_slice() {
                    [] => return Task::none(),
                    [one] => t_args(
                        "printers-due-toast",
                        &[
                            ("job", Arg::str(one.title.clone())),
                            ("printer", Arg::str(one.printer.clone())),
                        ],
                    ),
                    many => t_args(
                        "printers-due-toast-many",
                        &[("n", Arg::count(many.len() as u64))],
                    ),
                };
                return Task::batch([self.show_info(text), self.load_printers_page()]);
            }
        }
        Task::none()
    }

    fn save_printers_panel(&mut self, engine: printdex_core::Engine) -> Task<Message> {
        let ui = &mut self.printers;
        let now = crate::format::now_ms();
        let base = match &ui.panel {
            Some(Panel::Job(f)) => f.id.and_then(|id| ui.job(id)).map(|(_, j)| j.clone()),
            _ => None,
        };
        match &mut ui.panel {
            Some(Panel::Add(f)) => {
                let name = f.name.trim().to_owned();
                if name.is_empty() {
                    f.error = Some(t("printers-error-name"));
                    return Task::none();
                }
                let (model, last) = (f.model.clone(), f.last);
                Task::perform(
                    async move { arc(engine.add_printer(&name, model.as_deref(), last).await) },
                    |r| Message::Printers(Px::Added(r)),
                )
            }
            Some(Panel::Job(f)) => match f.build(base.as_ref(), now) {
                Ok(j) => self.printers_job(async move { engine.save_job(&j).await }),
                Err(e) => {
                    f.error = Some(e);
                    Task::none()
                }
            },
            Some(Panel::DoneEarlier(f)) => match parse_date(&f.date) {
                Some(at) => {
                    let (job, note) = (f.job, f.note.clone());
                    self.printers_job(
                        async move { engine.mark_done(job, at, &note).await.map(|_| ()) },
                    )
                }
                None => {
                    f.error = Some(t("printers-error-date"));
                    Task::none()
                }
            },
            Some(Panel::Counter(f)) => match parse_hours(&f.hours) {
                Some(min) => {
                    let p = f.printer;
                    self.printers_job(
                        async move { engine.add_reading(p, min, now).await.map(|_| ()) },
                    )
                }
                None => {
                    f.error = Some(t("printers-error-hours"));
                    Task::none()
                }
            },
            Some(Panel::Rename(f)) => {
                let (p, name, rewrite) = (f.printer, f.name.trim().to_owned(), f.rewrite);
                if name.is_empty() {
                    f.error = Some(t("printers-error-name"));
                    return Task::none();
                }
                self.printers_job(async move { engine.rename_printer(p, &name, rewrite).await })
            }
            Some(Panel::Confirm(c)) => {
                let c = *c;
                if let Confirm::DeletePrinter(_) = c {
                    ui.open = None;
                }
                self.printers_job(async move {
                    match c {
                        Confirm::DeletePrinter(p) => engine.delete_printer(p).await,
                        Confirm::Reset(p) => engine.reset_to_preset(p).await,
                        Confirm::RemoveJob(j) => engine.remove_job(j).await,
                    }
                })
            }
            None => Task::none(),
        }
    }
}

/// "in ~18 print hours", "12 h over", "in 4 days", "0.8 kg left".
/// `a / b` rounded up, for non-negative `a`.
fn ceil_div(a: i64, b: i64) -> u64 {
    u64::try_from(a.max(0))
        .unwrap_or(0)
        .div_ceil(b.unsigned_abs())
}

pub fn left_text(left: Option<maintenance::Left>) -> String {
    use maintenance::Left;
    const DAY: i64 = 86_400_000;
    match left {
        None => String::new(),
        Some(Left::Minutes(m)) if m >= 0 => {
            t_args("printers-left-hours", &[("n", Arg::count(ceil_div(m, 60)))])
        }
        Some(Left::Minutes(m)) => t_args(
            "printers-over-hours",
            &[("n", Arg::count(ceil_div(-m, 60)))],
        ),
        Some(Left::Time(ms)) if ms >= 0 => t_args(
            "printers-left-days",
            &[("n", Arg::count(ceil_div(ms, DAY)))],
        ),
        Some(Left::Time(ms)) => t_args(
            "printers-over-days",
            &[("n", Arg::count(ceil_div(-ms, DAY)))],
        ),
        Some(Left::Grams(g)) if g >= 0 => t_args(
            "printers-left-kg",
            &[("kg", Arg::str(kg_text(u32::try_from(g).unwrap_or(0))))],
        ),
        Some(Left::Grams(g)) => t_args(
            "printers-over-kg",
            &[("kg", Arg::str(kg_text(u32::try_from(-g).unwrap_or(0))))],
        ),
    }
}

/// Every interval of a job: "every 200 h or 90 days".
pub fn every_text(j: &Job) -> String {
    if !j.scheduled() {
        return t("printers-when-needed");
    }
    let mut parts = Vec::new();
    if let Some(h) = j.every.hours {
        parts.push(t_args(
            "printers-every-hours",
            &[("n", Arg::count(u64::from(h)))],
        ));
    }
    if let Some(d) = j.every.days {
        parts.push(t_args(
            "printers-every-days",
            &[("n", Arg::count(u64::from(d)))],
        ));
    }
    if let Some(g) = j.every.grams {
        parts.push(t_args("printers-every-kg", &[("kg", Arg::str(kg_text(g)))]));
    }
    t_args(
        "printers-every",
        &[("what", Arg::str(parts.join(&t("printers-or"))))],
    )
}

/// The state's label.
pub fn state_text(s: State) -> String {
    match s {
        State::Due => t("printers-state-due"),
        State::Soon => t("printers-state-soon"),
        State::Ok => t("printers-state-ok"),
        State::WhenNeeded => t("printers-state-when-needed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::app;

    /// An app with an engine holding one MK4 (250×210×220), its printers
    /// page loaded and the printer open.
    async fn printer_open() -> (tempfile::TempDir, App, PrinterId) {
        let dir = tempfile::tempdir().unwrap();
        let engine = printdex_core::Engine::open(dir.path()).await.unwrap();
        let id = engine
            .add_printer("MK4", Some("prusa-mk4"), LastMaintained::Today)
            .await
            .unwrap();
        let page = engine.maintenance().await.unwrap();
        let mut a = app();
        a.engine = Some(engine);
        let _ = a.update(Message::Printers(Px::Loaded(Ok(page))));
        let _ = a.update(Message::OpenPrinters);
        let _ = a.update(Message::Printers(Px::Open(Some(id))));
        assert_eq!(a.screen, Screen::Printers);
        (dir, a, id)
    }

    fn type_volume(a: &mut App, sides: [&str; 3]) {
        for (axis, v) in sides.iter().enumerate() {
            let _ = a.update(Message::Printers(Px::VolumeInput(axis, (*v).into())));
        }
    }

    /// The first printers load at launch doesn't search again; a later
    /// load with another volume does.
    #[tokio::test]
    async fn first_printers_load_does_not_search_again() {
        let dir = tempfile::tempdir().unwrap();
        let engine = printdex_core::Engine::open(dir.path()).await.unwrap();
        let id = engine
            .add_printer("MK4", Some("prusa-mk4"), LastMaintained::Today)
            .await
            .unwrap();
        let page = engine.maintenance().await.unwrap();
        let mut a = app();
        a.engine = Some(engine.clone());
        a.search.loaded = true;
        let _ = a.update(Message::Printers(Px::Loaded(Ok(page))));
        assert!(a.search_runs.is_empty(), "{:?}", a.search_runs);
        let mut p = a.printers.printer(id).unwrap().printer.clone();
        p.build_volume = Some(Volume([300, 300, 300]));
        engine.update_printer(&p).await.unwrap();
        let page = engine.maintenance().await.unwrap();
        let _ = a.update(Message::Printers(Px::Loaded(Ok(page))));
        assert_eq!(a.search_runs.len(), 1);
    }

    #[tokio::test]
    async fn invalid_volume_saves_nothing() {
        let (_d, mut a, _) = printer_open().await;
        type_volume(&mut a, ["0", "210", "220"]);
        let _ = a.update(Message::Printers(Px::VolumeCommit));
        assert!(a.printers.volume_saves.is_empty());
        let draft = a.printers.volume.as_ref().unwrap();
        assert_eq!(draft.invalid, [true, false, false], "marked, kept");
    }

    #[tokio::test]
    async fn unchanged_volume_is_a_no_op() {
        let (_d, mut a, _) = printer_open().await;
        type_volume(&mut a, ["250", "210", "220"]);
        let _ = a.update(Message::Printers(Px::VolumeCommit));
        assert!(a.printers.volume_saves.is_empty());
        assert!(a.printers.volume.is_none());
    }

    #[tokio::test]
    async fn valid_volume_saves() {
        let (_d, mut a, id) = printer_open().await;
        type_volume(&mut a, ["300", "300", "310"]);
        let _ = a.update(Message::Printers(Px::VolumeCommit));
        assert_eq!(
            a.printers.volume_saves,
            [(id, Some(Volume([300, 300, 310])))]
        );
    }

    #[tokio::test]
    async fn leaving_the_page_saves_the_typed_volume() {
        let (_d, mut a, id) = printer_open().await;
        type_volume(&mut a, ["300", "300", "310"]);
        let _ = a.update(Message::OpenSettings);
        assert_ne!(a.screen, Screen::Printers);
        assert_eq!(
            a.printers.volume_saves,
            [(id, Some(Volume([300, 300, 310])))]
        );
        assert!(a.printers.volume.is_none(), "no stale draft comes back");
    }

    #[tokio::test]
    async fn opening_another_printer_saves_the_typed_volume() {
        let (_d, mut a, id) = printer_open().await;
        type_volume(&mut a, ["", "", ""]);
        let _ = a.update(Message::Printers(Px::Open(None)));
        assert_eq!(a.printers.volume_saves, [(id, None)]);
        assert!(a.printers.volume.is_none());
    }

    #[tokio::test]
    async fn saved_volume_clears_only_its_own_draft() {
        let (_d, mut a, id) = printer_open().await;
        let other = PrinterId::new();
        type_volume(&mut a, ["300", "300", "310"]);
        let _ = a.update(Message::Printers(Px::VolumeSaved(other, Ok(()))));
        assert!(a.printers.volume.is_some(), "another printer's save");
        let _ = a.update(Message::Printers(Px::VolumeSaved(id, Ok(()))));
        assert!(a.printers.volume.is_none());
    }

    #[test]
    fn volume_field_saves_valid_input() {
        let id = PrinterId::new();
        let mut d = VolumeDraft::new(id, None);
        assert_eq!(d.parse(), Ok(None));
        d.text = ["256".into(), " 256 ".into(), "256".into()];
        assert_eq!(d.parse(), Ok(Some(Volume([256, 256, 256]))));
        d.text = ["2000".into(), "1".into(), "180".into()];
        assert_eq!(d.parse(), Ok(Some(Volume([2000, 1, 180]))));
        assert_eq!(
            volume_text(Some(Volume([220, 220, 250]))),
            ["220", "220", "250"]
        );
    }

    #[test]
    fn volume_field_rejects_zero() {
        let mut d = VolumeDraft::new(PrinterId::new(), None);
        d.text = ["0".into(), "220".into(), "250".into()];
        assert_eq!(d.parse(), Err([true, false, false]));
        d.text = ["220".into(), "2001".into(), "".into()];
        assert_eq!(d.parse(), Err([false, true, true]));
        d.text = ["22x".into(), "-1".into(), "1.5".into()];
        assert_eq!(d.parse(), Err([true, true, true]));
    }

    #[test]
    fn hours_parse() {
        assert_eq!(parse_hours("1,234"), Some(1234 * 60));
        assert_eq!(parse_hours("412.5 h"), Some(24_750));
        assert_eq!(parse_hours("-3"), None);
        assert_eq!(parse_hours("abc"), None);
    }

    #[test]
    fn kg_reads_back() {
        assert_eq!(kg_text(3000), "3");
        assert_eq!(kg_text(1500), "1.5");
        assert_eq!(kg_text(800), "0.8");
    }

    #[test]
    fn job_form_needs_title_and_interval() {
        let p = PrinterId::new();
        let mut f = JobForm::new(p);
        assert_eq!(f.build(None, 0).unwrap_err().0, JobInput::Title);
        f.set(JobInput::Title, "Lube rails".into());
        assert_eq!(f.build(None, 0).unwrap_err().0, JobInput::Hours);
        f.set(JobInput::Hours, "200".into());
        f.set(JobInput::Kg, "1,5".into());
        let j = f.build(None, 0).unwrap();
        assert_eq!(j.every.hours, Some(200));
        assert_eq!(j.every.grams, Some(1500));
        f.set(JobInput::Source, "help.prusa3d.com".into());
        assert_eq!(f.build(None, 0).unwrap_err().0, JobInput::Source);
        f.set(JobInput::Source, String::new());
        f.as_needed = true;
        f.set(JobInput::Hours, String::new());
        f.set(JobInput::Kg, String::new());
        assert!(f.build(None, 0).unwrap().as_needed);
    }

    #[test]
    fn add_form_guesses_the_model() {
        assert_eq!(
            AddForm::new(Some("MK4S".into())).model.as_deref(),
            Some("prusa-mk4")
        );
        // No match: the general list, and the log's history counts.
        let f = AddForm::new(Some("Ender".into()));
        assert_eq!(f.model.as_deref(), Some(presets::GENERIC));
        assert_eq!(f.last, LastMaintained::Unknown);
        assert_eq!(AddForm::new(None).last, LastMaintained::Today);
    }

    #[test]
    fn add_form_model_follows_the_name_until_picked() {
        let mut f = AddForm::new(None);
        f.set_name("X2D".into());
        assert_eq!(f.model.as_deref(), Some("bambu-x2d"));
        assert_eq!(f.query, "Bambu Lab X2D");
        // Typing in the Model field takes the best match and filters.
        f.type_model("h2".into());
        assert!(f.menu && f.typed);
        assert_eq!(f.model.as_deref(), Some("bambu-h2d"));
        assert!(
            f.suggestions()
                .iter()
                .all(|p| p.key.starts_with("bambu-h2"))
        );
        f.pick(Some("bambu-h2s".into()));
        assert!(!f.menu);
        assert_eq!(f.query, "Bambu Lab H2S");
        // Picked by hand: the name no longer moves it.
        f.set_name("MK4".into());
        assert_eq!(f.model.as_deref(), Some("bambu-h2s"));
        // The chevron lists every model; closing restores the label.
        f.type_model("zzz".into());
        assert!(f.suggestions().is_empty());
        f.close_menu();
        assert_eq!(f.query, "Bambu Lab H2S");
        f.toggle_menu();
        assert_eq!(f.suggestions().len(), presets::all().len());
        f.pick(None);
        assert_eq!(f.query, t("printers-model-none"));
    }
}
