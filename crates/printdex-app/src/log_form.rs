//! The "Log a print" form and the recipe editor: text fields as typed,
//! turned into engine values with messages that name the problem.

use std::collections::BTreeSet;
use std::path::PathBuf;

use iced::widget::text_editor;
use printdex_core::model_data::{self, Range};
use printdex_core::{
    Adhesion, Attempt, AttemptId, AttemptResult, CoreError, FilamentId, Material, NewAttempt,
    PartOverride, PrefillRow, PrintSettings, QueueLine, Recipe, RecipeNote, SlicedChoice,
    SlicedRef, SlicedSource, SourcePath, SpoolId, SpoolUse, Supports,
};
use printdex_mesh::{AdhesionRead, PlateInfo, SlicedSettings, Slicer, SupportsRead};

use crate::i18n::{Arg, t, t_args};

/// What the form edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormMode {
    /// A new attempt.
    Log,
    /// An existing attempt.
    Edit(AttemptId),
    /// The model's recipe.
    Recipe,
}

/// A field of the form: one that can be wrong, typed in, or filled from
/// a sliced file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    Date,
    Printer,
    Material,
    Filament,
    Layer,
    Nozzle,
    Bed,
    Hotend,
    Infill,
    Walls,
    Supports,
    Adhesion,
    Duration,
    Outcome,
    Text,
    Spools,
}

/// Settings fields a sliced file can fill (the printer is apart: it is
/// matched against the user's printers).
const SLICED_FIELDS: [Field; 10] = [
    Field::Material,
    Field::Filament,
    Field::Layer,
    Field::Nozzle,
    Field::Bed,
    Field::Hotend,
    Field::Infill,
    Field::Walls,
    Field::Supports,
    Field::Adhesion,
];

/// Fields a "recipe says X" hint can be about, in the order shown. The
/// filament's brand text is left out: it rarely matches a slicer preset's
/// name word for word.
const HINT_FIELDS: [Field; 9] = [
    Field::Material,
    Field::Layer,
    Field::Nozzle,
    Field::Hotend,
    Field::Bed,
    Field::Infill,
    Field::Walls,
    Field::Supports,
    Field::Adhesion,
];

/// One "Filament used" row: a spool and the grams this print took.
#[derive(Clone, Debug, PartialEq)]
pub struct SpoolRow {
    pub spool: Option<SpoolId>,
    pub grams: String,
    /// What the sliced file asked for, when no spool matched.
    pub wanted: Option<(Option<Material>, Option<[u8; 3]>)>,
}

impl SpoolRow {
    pub fn blank() -> SpoolRow {
        SpoolRow {
            spool: None,
            grams: String::new(),
            wanted: None,
        }
    }
}

/// Fields that can be marked "required" in a recipe, with their stored
/// names.
pub const REQUIRABLE: [(&str, &str); 6] = [
    ("material", "form-material"),
    ("nozzle_mm", "form-nozzle"),
    ("layer_mm", "form-layer"),
    ("bed_temp", "form-bed"),
    ("nozzle_temp", "form-hotend"),
    ("supports", "form-supports"),
];

#[derive(Debug)]
pub struct LogForm {
    pub mode: FormMode,
    /// How the print went; a new log starts with none picked so the
    /// user never saves a success by accident.
    pub outcome: Option<AttemptResult>,
    pub printer: String,
    pub date: String,
    pub material: String,
    pub filament: String,
    pub layer: String,
    pub nozzle: String,
    pub bed: String,
    pub hotend: String,
    pub infill: String,
    pub walls: String,
    pub supports: Option<Supports>,
    pub adhesion: Option<Adhesion>,
    pub duration: String,
    /// Log: where the prefilled duration came from, until it is edited.
    pub duration_from: Option<printdex_core::DurationSource>,
    pub notes: text_editor::Content,
    /// Images to attach when saving.
    pub photos: Vec<PathBuf>,
    /// Settings came from the recipe.
    pub prefilled: bool,
    /// A prefilled log shows its settings folded into one summary line
    /// until the user opens them to change something.
    pub settings_open: bool,
    /// Recipe editor: required field names and the notes.
    pub required: BTreeSet<String>,
    pub recipe_notes: Vec<RecipeNote>,
    pub new_note: String,
    /// Recipe editor: part file names that can get their own settings.
    pub parts: Vec<String>,
    /// Recipe editor: the part whose settings the fields show, or `None`
    /// for the whole model.
    pub scope: Option<String>,
    /// Whole-model settings, up to date while a part is shown.
    model_settings: PrintSettings,
    /// Per-part settings, up to date except for the part being shown.
    overrides: Vec<PartOverride>,
    /// Settings the form does not show, kept as they were.
    kept: PrintSettings,
    kept_recipe: Recipe,
    pub error: Option<(Field, String)>,
    /// Log and edit: spools this print used.
    pub spools: Vec<SpoolRow>,
    /// The user changed the spool rows, so a late prefill leaves them.
    pub spools_touched: bool,
    /// Recipe editor: the filament it is printed with.
    pub recipe_filament: Option<FilamentId>,
    /// Log and edit: the model's active queue entry, for "Takes one off
    /// the queue (2 of 4 left)"; `None` when it isn't queued.
    pub queue: Option<QueueLine>,
    /// The switch on that line: on only for a success, and then as the
    /// user left it, else as the entry's parts suggest.
    pub queue_on: bool,
    /// The user's own setting of the switch (made while Success was
    /// picked); it outlasts a detour through another outcome.
    queue_choice: Option<bool>,
    /// Log: the model's sliced files, then any picked or dropped from
    /// elsewhere.
    pub sliced: Vec<SlicedSource>,
    /// Log: the sliced file and plate the form fills from; `None` is
    /// "None (use recipe)".
    pub choice: Option<SlicedChoice>,
    /// What `choice` read as, once read.
    pub sliced_read: Option<SlicedSettings>,
    /// `choice` could not be read.
    pub sliced_failed: bool,
    /// The model's sliced files were listed once (a reopened draft keeps
    /// its pick).
    pub sliced_loaded: bool,
    /// Fields whose value came from the sliced file.
    pub from_slicer: BTreeSet<Field>,
    /// Fields the user typed in or picked: a sliced file never fills them.
    pub touched: BTreeSet<Field>,
    /// The slicer's printer name when it matched none of the user's
    /// printers ("sliced for Bambu Lab X1 Carbon").
    pub slicer_printer_hint: Option<String>,
    /// When the model was last printed (unix ms), for the stale caption.
    pub last_print_ms: Option<i64>,
    /// File names of the model's parts.
    pub part_names: Vec<String>,
    /// The parts being logged; empty is the whole model.
    pub log_parts: Vec<String>,
    /// `log_parts` came from the sliced plate.
    parts_from_slicer: bool,
    /// The printer the log started with (recipe or last print).
    base_printer: String,
    /// Whether the recipe filled the settings, apart from a sliced file.
    recipe_prefilled: bool,
    /// Log: the model's recipe has no settings yet, so a success can
    /// become it (recipe autofill spec, goal 2).
    pub offer_recipe: bool,
    /// Log: "Save as recipe" is ticked (on until the user unticks it).
    pub save_recipe: bool,
}

/// `0.2` → `"0.20"` for layer heights, `"0.4"` for nozzles: short and exact.
fn num(v: Option<f32>, decimals: usize) -> String {
    v.map(|v| format!("{v:.decimals$}")).unwrap_or_default()
}

fn int<T: ToString>(v: Option<T>) -> String {
    v.map(|v| v.to_string()).unwrap_or_default()
}

/// "2h 41m", "161", "2:41", "2 h", "45m" → minutes.
pub fn parse_duration(s: &str) -> Option<u32> {
    let s = s.trim().to_lowercase().replace(' ', "");
    if s.is_empty() {
        return None;
    }
    if let Ok(m) = s.parse::<u32>() {
        return Some(m);
    }
    if let Some((h, m)) = s.split_once(':') {
        return Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?);
    }
    let (h, rest) = match s.split_once('h') {
        Some((h, rest)) => (h.parse::<u32>().ok()?, rest),
        None => (0, s.as_str()),
    };
    let m = match rest.trim_end_matches("min").trim_end_matches('m') {
        "" => 0,
        m => m.parse::<u32>().ok()?,
    };
    Some(h * 60 + m)
}

/// Minutes → "2 h 41 m".
pub fn format_duration(min: u32) -> String {
    match (min / 60, min % 60) {
        (0, m) => format!("{m} m"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} m"),
    }
}

/// Today in the OS time zone as "2026-11-17".
pub fn today() -> String {
    jiff::ZonedDateTime::now().date().to_string()
}

/// "2026-11-17" → unix ms at noon local time; today → now.
pub fn parse_date(s: &str) -> Option<i64> {
    let date: jiff::civil::Date = s.trim().parse().ok()?;
    let now = jiff::ZonedDateTime::now();
    if date == now.date() {
        return Some(now.timestamp().as_millisecond());
    }
    if date > now.date() {
        return None;
    }
    let zoned = date
        .at(12, 0, 0, 0)
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .ok()?;
    Some(zoned.timestamp().as_millisecond())
}

/// Unix ms → "2026-11-17" in the OS time zone.
pub fn date_text(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .map(|ts| {
            ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                .date()
                .to_string()
        })
        .unwrap_or_else(|_| today())
}

/// The translated field name for a range.
fn field_label(range: &str) -> (Field, String) {
    match range {
        "nozzle_mm" => (Field::Nozzle, t("form-nozzle")),
        "layer_mm" => (Field::Layer, t("form-layer")),
        "infill_pct" => (Field::Infill, t("form-infill")),
        "walls" => (Field::Walls, t("form-walls")),
        "nozzle_temp" => (Field::Hotend, t("form-hotend")),
        "bed_temp" => (Field::Bed, t("form-bed")),
        "duration_min" => (Field::Duration, t("form-duration")),
        _ => (Field::Text, String::new()),
    }
}

/// "Bed temperature must be between 0 and 150 °C."
pub fn range_message(field: &str, min: f64, max: f64) -> (Field, String) {
    let (f, label) = field_label(field);
    let unit = match field {
        "nozzle_mm" | "layer_mm" => " mm",
        "nozzle_temp" | "bed_temp" => " °C",
        "infill_pct" => " %",
        "duration_min" => " min",
        _ => "",
    };
    (
        f,
        t_args(
            "form-error-range",
            &[
                ("field", Arg::str(label)),
                ("min", Arg::str(format!("{min}{unit}"))),
                ("max", Arg::str(format!("{max}{unit}"))),
            ],
        ),
    )
}

/// The message for an engine error about the form, if it is one.
pub fn error_message(e: &CoreError) -> Option<(Field, String)> {
    match e {
        CoreError::SettingOutOfRange { field, min, max } => Some(range_message(field, *min, *max)),
        CoreError::TextTooLong => Some((Field::Text, t("error-text-too-long"))),
        CoreError::PhotoInvalid => Some((Field::Text, t("form-error-photo"))),
        CoreError::PhotoTooLarge { width, height } => Some((
            Field::Text,
            t_args(
                "form-error-photo-too-large",
                &[
                    ("width", Arg::str(width.to_string())),
                    ("height", Arg::str(height.to_string())),
                ],
            ),
        )),
        _ => None,
    }
}

fn parse_f32(s: &str, field: Field, range: Range) -> Result<Option<f32>, (Field, String)> {
    let s = s.trim().replace(',', ".");
    if s.is_empty() {
        return Ok(None);
    }
    let v: f64 = s.parse().map_err(|_| {
        let (_, label) = field_label(range.field);
        (
            field,
            t_args("form-error-number", &[("field", Arg::str(label))]),
        )
    })?;
    range
        .check(v)
        .map_err(|_| range_message(range.field, range.min, range.max))?;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "checked against the field's range, which fits an f32"
    )]
    Ok(Some(v as f32))
}

fn parse_int<T: TryFrom<i64>>(
    s: &str,
    field: Field,
    range: Range,
) -> Result<Option<T>, (Field, String)> {
    let Some(v) = parse_f32(s, field, range)? else {
        return Ok(None);
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "float-to-int `as` saturates; try_from below rejects what doesn't fit"
    )]
    let rounded = f64::from(v).round() as i64;
    Ok(T::try_from(rounded).ok())
}

fn opt(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

impl LogForm {
    fn blank(mode: FormMode) -> LogForm {
        LogForm {
            mode,
            outcome: None,
            printer: String::new(),
            date: today(),
            material: String::new(),
            filament: String::new(),
            layer: String::new(),
            nozzle: String::new(),
            bed: String::new(),
            hotend: String::new(),
            infill: String::new(),
            walls: String::new(),
            supports: None,
            adhesion: None,
            duration: String::new(),
            duration_from: None,
            notes: text_editor::Content::new(),
            photos: Vec::new(),
            prefilled: false,
            settings_open: false,
            required: BTreeSet::new(),
            recipe_notes: Vec::new(),
            new_note: String::new(),
            parts: Vec::new(),
            scope: None,
            model_settings: PrintSettings::default(),
            overrides: Vec::new(),
            kept: PrintSettings::default(),
            kept_recipe: Recipe::default(),
            error: None,
            spools: Vec::new(),
            spools_touched: false,
            recipe_filament: None,
            queue: None,
            queue_on: false,
            queue_choice: None,
            sliced: Vec::new(),
            choice: None,
            sliced_read: None,
            sliced_failed: false,
            sliced_loaded: false,
            from_slicer: BTreeSet::new(),
            touched: BTreeSet::new(),
            slicer_printer_hint: None,
            last_print_ms: None,
            part_names: Vec::new(),
            log_parts: Vec::new(),
            parts_from_slicer: false,
            base_printer: String::new(),
            recipe_prefilled: false,
            offer_recipe: false,
            save_recipe: true,
        }
    }

    /// Sets the queue line (read when the form opens).
    pub fn set_queue(&mut self, line: Option<QueueLine>) {
        self.queue = line;
        self.sync_queue();
    }

    /// Picks how the print went; the queue switch follows.
    pub fn set_outcome(&mut self, outcome: AttemptResult) {
        self.outcome = Some(outcome);
        self.sync_queue();
    }

    /// The user flips "Takes one off the queue". Only a success counts,
    /// so the switch only moves while Success is picked.
    pub fn toggle_queue(&mut self, on: bool) {
        if self.queue.is_some() && self.outcome == Some(AttemptResult::Success) {
            self.queue_choice = Some(on);
            self.sync_queue();
        }
    }

    /// Whether the switch can be flipped now.
    pub fn queue_switchable(&self) -> bool {
        self.queue.is_some() && self.outcome == Some(AttemptResult::Success)
    }

    fn sync_queue(&mut self) {
        self.queue_on = match self.queue {
            Some(line) if self.outcome == Some(AttemptResult::Success) => {
                self.queue_choice.unwrap_or(line.default_on)
            }
            _ => false,
        };
    }

    fn fill(&mut self, s: &PrintSettings) {
        self.material = s
            .material
            .as_ref()
            .map(|m| m.label().to_owned())
            .unwrap_or_default();
        self.filament = s.filament.clone().unwrap_or_default();
        self.layer = num(s.layer_mm, 2);
        self.nozzle = num(s.nozzle_mm, 1);
        self.bed = int(s.bed_temp);
        self.hotend = int(s.nozzle_temp);
        self.infill = int(s.infill_pct);
        self.walls = int(s.walls);
        self.supports = s.supports;
        self.adhesion = s.adhesion;
        self.kept = s.clone();
    }

    /// A new attempt, settings prefilled from the recipe and the printer
    /// from the last attempt.
    pub fn log(recipe: Option<&Recipe>, last_printer: Option<&str>) -> LogForm {
        let mut f = LogForm::blank(FormMode::Log);
        if let Some(r) = recipe {
            f.fill(&r.settings);
            f.prefilled = !r.settings.is_empty();
        }
        if f.printer.is_empty() {
            f.printer = recipe
                .and_then(|r| r.settings.printer.clone())
                .or_else(|| last_printer.map(str::to_owned))
                .unwrap_or_default();
        }
        f.base_printer = f.printer.clone();
        f.recipe_prefilled = f.prefilled;
        f.offer_recipe = recipe.is_none_or(|r| r.settings.is_empty());
        f
    }

    /// Whether the "Save as recipe" tick shows: a new log of a success,
    /// for a model whose recipe has no settings yet.
    pub fn recipe_tick_shown(&self) -> bool {
        self.mode == FormMode::Log
            && self.offer_recipe
            && self.outcome == Some(AttemptResult::Success)
    }

    /// Whether saving this log also makes it the recipe.
    pub fn saves_recipe(&self) -> bool {
        self.recipe_tick_shown() && self.save_recipe
    }

    /// Whether the user put something into a new log that closing would
    /// lose: an outcome, a time, notes, photos or spools.
    pub fn has_input(&self) -> bool {
        self.outcome.is_some()
            || !self.duration.trim().is_empty()
            || !self.notes.text().trim().is_empty()
            || !self.photos.is_empty()
            || self.spools_touched
    }

    /// Editing an attempt.
    pub fn edit(a: &Attempt) -> LogForm {
        let mut f = LogForm::blank(FormMode::Edit(a.id));
        f.fill(&a.settings);
        f.outcome = Some(a.result);
        f.printer = a.settings.printer.clone().unwrap_or_default();
        f.date = date_text(a.printed_at);
        f.duration = a.duration_min.map(format_duration).unwrap_or_default();
        f.notes = text_editor::Content::with_text(&a.notes);
        // Whether it counted is the user's earlier choice: a failed print
        // edited to Success counts only once the switch is turned on.
        f.queue_choice = Some(a.queue_count);
        f.spools = a
            .spools
            .iter()
            .map(|u| SpoolRow {
                spool: Some(u.spool),
                grams: u.grams.to_string(),
                wanted: None,
            })
            .collect();
        f
    }

    /// Starts the duration of a new log from the slicer's estimate or the
    /// model's last print: when it is empty, or still the earlier
    /// estimate (another sliced file or plate was picked). A time the
    /// user typed stays.
    ///
    /// An estimate for another pick than the current one is dropped. When
    /// the estimate is `None` (the new pick has none, and neither has the
    /// non-sliced fallback), a time that is still an earlier prefill is
    /// cleared, so a file's time never lingers for another file.
    pub fn apply_duration(
        &mut self,
        choice: &Option<SlicedChoice>,
        est: Option<(u32, printdex_core::DurationSource)>,
    ) {
        if self.mode != FormMode::Log
            || self.choice != *choice
            || (!self.duration.trim().is_empty() && self.duration_from.is_none())
        {
            return;
        }
        match est {
            Some((min, from)) => {
                self.duration = format_duration(min);
                self.duration_from = Some(from);
            }
            None if self.duration_from.is_some() => {
                self.duration.clear();
                self.duration_from = None;
            }
            None => {}
        }
    }

    /// Starts the spool rows from the sliced file and the drawer, unless
    /// the user already changed them.
    /// Rows computed for another pick than the current one are dropped.
    pub fn apply_prefill(&mut self, choice: &Option<SlicedChoice>, rows: &[PrefillRow]) {
        if self.mode != FormMode::Log || self.spools_touched || self.choice != *choice {
            return;
        }
        self.spools = rows
            .iter()
            .map(|r| SpoolRow {
                spool: r.spool,
                grams: if r.grams == 0 {
                    String::new()
                } else {
                    r.grams.to_string()
                },
                wanted: r.spool.is_none().then(|| (r.material.clone(), r.color)),
            })
            .collect();
    }

    /// Grams per spool from the rows; rows without a spool or grams are
    /// left out, the same spool twice adds up.
    pub fn spool_uses(&self) -> Result<Vec<SpoolUse>, (Field, String)> {
        let mut out: Vec<SpoolUse> = Vec::new();
        for r in &self.spools {
            let Some(spool) = r.spool else { continue };
            if r.grams.trim().is_empty() {
                continue;
            }
            let grams = crate::filament_ui::parse_grams(&r.grams)
                .filter(|g| *g > 0)
                .ok_or_else(|| (Field::Spools, t("form-error-spool-grams")))?;
            match out.iter_mut().find(|u| u.spool == spool) {
                Some(u) => u.grams = u.grams.saturating_add(grams),
                None => out.push(SpoolUse { spool, grams }),
            }
        }
        Ok(out)
    }

    /// Editing the recipe of a model made of `parts` (file names).
    pub fn recipe(r: Option<&Recipe>, parts: &[String]) -> LogForm {
        let mut f = LogForm::blank(FormMode::Recipe);
        if let Some(r) = r {
            f.fill(&r.settings);
            f.printer = r.settings.printer.clone().unwrap_or_default();
            f.required = r.required.clone();
            f.recipe_filament = r.filament;
            f.recipe_notes = r.notes.clone();
            f.model_settings = r.settings.clone();
            f.overrides = r.parts.clone();
            f.kept_recipe = r.clone();
        }
        let mut names: Vec<String> = Vec::new();
        // Parts with settings whose file is gone still show, so their
        // settings can be read and removed.
        let saved = f.overrides.iter().map(|o| o.part.as_str());
        for name in parts.iter().map(String::as_str).chain(saved) {
            if !names.iter().any(|n| n == name) {
                names.push(name.to_owned());
            }
        }
        f.parts = names;
        f
    }

    /// Whether the recipe editor offers per-part settings: the model has
    /// several parts, or a part already has settings.
    pub fn has_part_choice(&self) -> bool {
        self.parts.len() > 1 || !self.overrides.is_empty()
    }

    /// Whether `part` has settings of its own (as typed so far).
    pub fn part_has_settings(&self, part: &str) -> bool {
        if self.scope.as_deref() == Some(part) {
            return self.settings().map_or(true, |s| !s.is_empty());
        }
        self.overrides.iter().any(|o| o.part == part)
    }

    /// The whole-model settings and the per-part settings, with the
    /// fields as typed.
    fn current(&self) -> Result<(PrintSettings, Vec<PartOverride>), (Field, String)> {
        let typed = self.settings()?;
        let Some(part) = &self.scope else {
            return Ok((typed, self.overrides.clone()));
        };
        let mut overrides = self.overrides.clone();
        match overrides.iter().position(|o| &o.part == part) {
            Some(i) if typed.is_empty() => {
                overrides.remove(i);
            }
            Some(i) => {
                if let Some(o) = overrides.get_mut(i) {
                    o.settings = typed;
                }
            }
            None if typed.is_empty() => {}
            None => overrides.push(PartOverride {
                part: part.clone(),
                settings: typed,
            }),
        }
        Ok((self.model_settings.clone(), overrides))
    }

    /// Shows the settings of `part` (`None`: the whole model). Fails, and
    /// stays, when what is typed is not valid.
    pub fn select_scope(&mut self, scope: Option<String>) -> Result<(), (Field, String)> {
        if scope == self.scope {
            return Ok(());
        }
        let (model, overrides) = self.current()?;
        self.model_settings = model;
        self.overrides = overrides;
        let shown = match &scope {
            None => self.model_settings.clone(),
            Some(part) => self
                .overrides
                .iter()
                .find(|o| &o.part == part)
                .map(|o| o.settings.clone())
                .unwrap_or_default(),
        };
        self.scope = scope;
        self.fill(&shown);
        self.printer = shown.printer.unwrap_or_default();
        self.error = None;
        Ok(())
    }

    /// Empties the fields of the part being shown, so it prints like the
    /// rest of the model.
    pub fn clear_part(&mut self) {
        if self.scope.is_some() {
            self.fill(&PrintSettings::default());
            self.printer.clear();
            self.error = None;
        }
    }

    /// What an empty field means while a part is shown: the whole model's
    /// value. Empty for the whole model.
    pub fn hint(&self, input: crate::prints::Input) -> String {
        use crate::prints::Input;
        if self.scope.is_none() {
            return String::new();
        }
        let s = &self.model_settings;
        match input {
            Input::Printer => s.printer.clone().unwrap_or_default(),
            Input::Material => s
                .material
                .as_ref()
                .map(|m| m.label().to_owned())
                .unwrap_or_default(),
            Input::Filament => s.filament.clone().unwrap_or_default(),
            Input::Layer => num(s.layer_mm, 2),
            Input::Nozzle => num(s.nozzle_mm, 1),
            Input::Bed => int(s.bed_temp),
            Input::Hotend => int(s.nozzle_temp),
            Input::Infill => int(s.infill_pct),
            Input::Walls => int(s.walls),
            Input::Date | Input::Duration | Input::NewNote => String::new(),
        }
    }

    /// The settings typed in, checked against their ranges.
    pub fn settings(&self) -> Result<PrintSettings, (Field, String)> {
        let s = PrintSettings {
            material: Material::parse(&self.material),
            filament: opt(&self.filament),
            nozzle_mm: parse_f32(&self.nozzle, Field::Nozzle, model_data::NOZZLE_MM)?,
            layer_mm: parse_f32(&self.layer, Field::Layer, model_data::LAYER_MM)?,
            infill_pct: parse_int(&self.infill, Field::Infill, model_data::INFILL_PCT)?,
            walls: parse_int(&self.walls, Field::Walls, model_data::WALLS)?,
            supports: self.supports,
            adhesion: self.adhesion,
            nozzle_temp: parse_int(&self.hotend, Field::Hotend, model_data::NOZZLE_TEMP)?,
            bed_temp: parse_int(&self.bed, Field::Bed, model_data::BED_TEMP)?,
            printer: opt(&self.printer),
            // Fields the form does not show stay as they were.
            supports_where: self.kept.supports_where.clone(),
            orientation: self.kept.orientation.clone(),
            custom: self.kept.custom.clone(),
        };
        s.validate()
            .map_err(|e| error_message(&e).unwrap_or((Field::Text, t("error-other"))))?;
        Ok(s)
    }

    fn duration_min(&self) -> Result<Option<u32>, (Field, String)> {
        if self.duration.trim().is_empty() {
            return Ok(None);
        }
        let r = model_data::DURATION_MIN;
        match parse_duration(&self.duration) {
            Some(m) if f64::from(m) <= r.max => Ok(Some(m)),
            Some(_) => Err(range_message(r.field, r.min, r.max)),
            None => Err((Field::Duration, t("form-error-duration"))),
        }
    }

    /// The settings fields fold away: a new log filled in from the
    /// recipe, not opened, with no setting in error.
    pub fn settings_folded(&self) -> bool {
        self.mode == FormMode::Log
            && self.prefilled
            && !self.settings_open
            && !matches!(
                self.error,
                Some((
                    Field::Layer
                        | Field::Nozzle
                        | Field::Bed
                        | Field::Hotend
                        | Field::Infill
                        | Field::Walls,
                    _
                ))
            )
    }

    fn outcome(&self) -> Result<AttemptResult, (Field, String)> {
        self.outcome
            .ok_or_else(|| (Field::Outcome, t("form-error-outcome")))
    }

    fn notes_text(&self) -> String {
        self.notes.text().trim_end().to_owned()
    }

    /// The new attempt (mode [`FormMode::Log`]).
    pub fn new_attempt(&self) -> Result<NewAttempt, (Field, String)> {
        let printed_at =
            parse_date(&self.date).ok_or_else(|| (Field::Date, t("form-error-date")))?;
        let result = self.outcome()?;
        Ok(NewAttempt {
            printed_at,
            result,
            settings: self.settings()?,
            duration_min: self.duration_min()?,
            notes: self.notes_text(),
            parts: self.log_parts.clone(),
            spools: self.spool_uses()?,
            queue_count: self.queue_on,
            sliced_from: self.sliced_ref(),
        })
    }

    /// `a` with the form's changes (mode [`FormMode::Edit`]).
    pub fn updated(&self, a: &Attempt) -> Result<Attempt, (Field, String)> {
        let printed_at = if self.date.trim() == date_text(a.printed_at) {
            a.printed_at
        } else {
            parse_date(&self.date).ok_or_else(|| (Field::Date, t("form-error-date")))?
        };
        let result = self.outcome()?;
        Ok(Attempt {
            printed_at,
            result,
            settings: self.settings()?,
            duration_min: self.duration_min()?,
            notes: self.notes_text(),
            spools: self.spool_uses()?,
            // Without a line (not queued, or its entry is done) the link
            // stays as it was; the engine drops it if it is no success.
            queue_count: if self.queue.is_some() {
                self.queue_on
            } else {
                a.queue_count
            },
            ..a.clone()
        })
    }

    /// The edited recipe (mode [`FormMode::Recipe`]); `None` when it is
    /// empty, which removes it.
    pub fn to_recipe(&self) -> Result<Option<Recipe>, (Field, String)> {
        let (settings, parts) = self.current()?;
        let mut notes = self.recipe_notes.clone();
        if let Some(text) = opt(&self.new_note) {
            notes.push(RecipeNote {
                material: None,
                text,
            });
        }
        let r = Recipe {
            settings,
            required: self.required.clone(),
            notes,
            parts,
            filament: self.recipe_filament,
            ..self.kept_recipe.clone()
        };
        if r.settings.is_empty() && r.notes.is_empty() && r.parts.is_empty() && r.filament.is_none()
        {
            return Ok(None);
        }
        Ok(Some(r))
    }
}

// ---------------------------------------------------------------------
// Slicer prefill (slicer prefill spec §9)
// ---------------------------------------------------------------------

/// The sliced file to start a log with, from `sources` listed newest
/// first: the newest, and whether it is stale (sliced no later than the
/// model's last print, so it may be a file already logged).
pub fn preselect(sources: &[SlicedSource], last_print_ms: Option<i64>) -> Option<(usize, bool)> {
    let newest = sources.first()?;
    Some((0, last_print_ms.is_some_and(|at| newest.mtime_ms <= at)))
}

/// The sliced kind of a file by its name, for a dropped or chosen file:
/// `.gcode`, `.gcode.3mf`, or a `.3mf` project (its content says whether
/// it is sliced).
pub fn sliced_file_kind(path: &std::path::Path) -> Option<printdex_mesh::SlicedKind> {
    let name = path.file_name()?.to_str()?;
    printdex_mesh::sliced_kind(name).or_else(|| {
        name.to_ascii_lowercase()
            .ends_with(".3mf")
            .then_some(printdex_mesh::SlicedKind::ProjectThreeMf)
    })
}

/// A file from outside the libraries as a sliced source.
pub fn external_source(path: PathBuf) -> Option<SlicedSource> {
    let kind = sliced_file_kind(&path)?;
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    Some(SlicedSource {
        path: SourcePath::External(path),
        file_name,
        kind,
        mtime_ms: 0,
        info: None,
    })
}

/// The plate a read describes, or its first.
pub fn chosen_plate(s: &SlicedSettings) -> Option<&PlateInfo> {
    s.plates
        .iter()
        .find(|p| Some(p.index) == s.plate)
        .or_else(|| s.plates.first())
}

/// Lower case, without the last extension: "Lid.STL" → "lid".
fn stem(name: &str) -> String {
    let lower = name.to_lowercase();
    match lower.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => lower,
    }
}

/// The parts a plate's objects stand for, by file name or stem (case
/// ignored), in the model's order; empty when they are every part. `None`
/// when an object matches no part, or the plate names none.
pub fn plate_parts(objects: &[String], parts: &[String]) -> Option<Vec<String>> {
    if objects.is_empty() || parts.is_empty() {
        return None;
    }
    let mut picked = vec![false; parts.len()];
    for o in objects {
        let (o_lower, o_stem) = (o.to_lowercase(), stem(o));
        let i = parts
            .iter()
            .position(|p| p.to_lowercase() == o_lower || stem(p) == o_stem || stem(p) == o_lower)?;
        if let Some(slot) = picked.get_mut(i) {
            *slot = true;
        }
    }
    if picked.iter().all(|p| *p) {
        return Some(Vec::new());
    }
    Some(
        parts
            .iter()
            .zip(&picked)
            .filter(|(_, on)| **on)
            .map(|(p, _)| p.clone())
            .collect(),
    )
}

/// A sliced read as print settings (the fields the form shows).
fn sliced_print_settings(s: &SlicedSettings) -> PrintSettings {
    PrintSettings {
        material: s.material.as_deref().and_then(Material::parse),
        filament: s.filament.as_deref().and_then(opt),
        nozzle_mm: s.nozzle_mm,
        layer_mm: s.layer_mm,
        infill_pct: s.infill_pct,
        walls: s.walls,
        supports: s.supports.map(|r| match r {
            SupportsRead::None => Supports::None,
            SupportsRead::Normal => Supports::Normal,
            SupportsRead::Tree => Supports::Tree,
        }),
        adhesion: s.adhesion.map(|r| match r {
            AdhesionRead::None => Adhesion::None,
            AdhesionRead::Skirt => Adhesion::Skirt,
            AdhesionRead::Brim => Adhesion::Brim,
            AdhesionRead::Raft => Adhesion::Raft,
        }),
        nozzle_temp: s.nozzle_temp,
        bed_temp: s.bed_temp,
        ..PrintSettings::default()
    }
}

/// The recipe settings a sliced file suggests (recipe autofill spec,
/// goal 1): what Log a print would fill, plus the user's printer the
/// file's printer stands for. `None` when the file gives no settings.
pub fn suggested_settings(read: &SlicedSettings, printer: Option<String>) -> Option<PrintSettings> {
    let mut s = sliced_print_settings(read);
    s.printer = printer.filter(|p| !p.trim().is_empty());
    (!s.is_empty()).then_some(s)
}

/// `existing` with `settings` as its whole-model settings, for a recipe
/// filled automatically. `None` when `existing` already has settings:
/// those are never replaced without the user editing them. Notes,
/// required fields, part settings and filament stay.
pub fn recipe_with_settings(existing: Option<&Recipe>, settings: PrintSettings) -> Option<Recipe> {
    let mut r = existing.cloned().unwrap_or_default();
    if !r.settings.is_empty() {
        return None;
    }
    r.settings = settings;
    r.from_attempt = None;
    Some(r)
}

/// The text the form shows for `field` of `s` (text fields only).
fn field_text(s: &PrintSettings, field: Field) -> Option<String> {
    let v = match field {
        Field::Material => s.material.as_ref().map(|m| m.label().to_owned()),
        Field::Filament => s.filament.clone(),
        Field::Layer => s.layer_mm.map(|v| num(Some(v), 2)),
        Field::Nozzle => s.nozzle_mm.map(|v| num(Some(v), 1)),
        Field::Bed => s.bed_temp.map(|v| v.to_string()),
        Field::Hotend => s.nozzle_temp.map(|v| v.to_string()),
        Field::Infill => s.infill_pct.map(|v| v.to_string()),
        Field::Walls => s.walls.map(|v| v.to_string()),
        _ => None,
    };
    v.filter(|v| !v.is_empty())
}

/// The settings fields `s` sets.
fn fields_set(s: &PrintSettings) -> BTreeSet<Field> {
    SLICED_FIELDS
        .into_iter()
        .filter(|f| match f {
            Field::Supports => s.supports.is_some(),
            Field::Adhesion => s.adhesion.is_some(),
            f => field_text(s, *f).is_some(),
        })
        .collect()
}

/// `part`'s settings over the whole model's.
fn overlay(model: &PrintSettings, part: &PrintSettings) -> PrintSettings {
    PrintSettings {
        material: part.material.clone().or_else(|| model.material.clone()),
        filament: part.filament.clone().or_else(|| model.filament.clone()),
        nozzle_mm: part.nozzle_mm.or(model.nozzle_mm),
        layer_mm: part.layer_mm.or(model.layer_mm),
        infill_pct: part.infill_pct.or(model.infill_pct),
        walls: part.walls.or(model.walls),
        supports: part.supports.or(model.supports),
        supports_where: part
            .supports_where
            .clone()
            .or_else(|| model.supports_where.clone()),
        adhesion: part.adhesion.or(model.adhesion),
        nozzle_temp: part.nozzle_temp.or(model.nozzle_temp),
        bed_temp: part.bed_temp.or(model.bed_temp),
        orientation: part
            .orientation
            .clone()
            .or_else(|| model.orientation.clone()),
        printer: part.printer.clone().or_else(|| model.printer.clone()),
        custom: model.custom.clone(),
    }
}

/// The recipe settings for logging `parts` (empty: the whole model), and
/// the fields not to compare: a part's override when the parts logged
/// share one, else the whole model's settings, leaving out every field
/// one of those parts overrides (they disagree, so no hint can be right).
fn recipe_basis(recipe: &Recipe, parts: &[String]) -> (PrintSettings, BTreeSet<Field>) {
    let model = &recipe.settings;
    if parts.is_empty() {
        return (model.clone(), BTreeSet::new());
    }
    let overrides: Vec<Option<&PrintSettings>> = parts
        .iter()
        .map(|p| {
            recipe
                .parts
                .iter()
                .find(|o| &o.part == p)
                .map(|o| &o.settings)
        })
        .collect();
    let first = overrides.first().copied().flatten();
    if overrides.iter().all(|o| *o == first) {
        return match first {
            Some(o) => (overlay(model, o), BTreeSet::new()),
            None => (model.clone(), BTreeSet::new()),
        };
    }
    let skip = overrides
        .iter()
        .flatten()
        .flat_map(|o| fields_set(o))
        .collect();
    (model.clone(), skip)
}

/// "0.20 mm", "240 °C", "Tree": a recipe value as a hint shows it.
fn hint_value(s: &PrintSettings, field: Field) -> Option<String> {
    match field {
        Field::Material => s.material.as_ref().map(|m| m.label().to_owned()),
        Field::Layer => s.layer_mm.map(|v| format!("{v:.2} mm")),
        Field::Nozzle => s.nozzle_mm.map(|v| format!("{v} mm")),
        Field::Hotend => s.nozzle_temp.map(|v| format!("{v} °C")),
        Field::Bed => s.bed_temp.map(|v| format!("{v} °C")),
        Field::Infill => s.infill_pct.map(|v| format!("{v} %")),
        Field::Walls => s.walls.map(|v| v.to_string()),
        Field::Supports => s.supports.map(|v| {
            t(match v {
                Supports::None => "supports-none",
                Supports::Normal => "supports-normal",
                Supports::Tree => "supports-tree",
            })
        }),
        Field::Adhesion => s.adhesion.map(|v| {
            t(match v {
                Adhesion::None => "adhesion-none",
                Adhesion::Skirt => "adhesion-skirt",
                Adhesion::Brim => "adhesion-brim",
                Adhesion::Raft => "adhesion-raft",
            })
        }),
        _ => None,
    }
}

/// Whether `a` and `b` hold the same value for `field`.
fn same_value(a: &PrintSettings, b: &PrintSettings, field: Field) -> bool {
    let close = |x: Option<f32>, y: Option<f32>| match (x, y) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-3,
        (x, y) => x == y,
    };
    match field {
        Field::Material => a.material == b.material,
        Field::Layer => close(a.layer_mm, b.layer_mm),
        Field::Nozzle => close(a.nozzle_mm, b.nozzle_mm),
        Field::Hotend => a.nozzle_temp == b.nozzle_temp,
        Field::Bed => a.bed_temp == b.bed_temp,
        Field::Infill => a.infill_pct == b.infill_pct,
        Field::Walls => a.walls == b.walls,
        Field::Supports => a.supports == b.supports,
        Field::Adhesion => a.adhesion == b.adhesion,
        _ => true,
    }
}

/// The recipe's stored name of a field it can require.
fn required_key(field: Field) -> Option<&'static str> {
    Some(match field {
        Field::Material => "material",
        Field::Nozzle => "nozzle_mm",
        Field::Layer => "layer_mm",
        Field::Bed => "bed_temp",
        Field::Hotend => "nozzle_temp",
        Field::Supports => "supports",
        _ => return None,
    })
}

/// "Bambu Studio 1.9" from version "01.09.05.52": major and minor
/// without leading zeros; a version in another shape stays as written.
pub fn slicer_label(slicer: &(Slicer, String)) -> String {
    let name = match slicer.0 {
        Slicer::BambuStudio => "Bambu Studio",
        Slicer::OrcaSlicer => "OrcaSlicer",
    };
    let mut parts = slicer.1.trim().split('.');
    let short = match (
        parts.next().and_then(|v| v.parse::<u32>().ok()),
        parts.next().and_then(|v| v.parse::<u32>().ok()),
    ) {
        (Some(major), Some(minor)) => format!("{major}.{minor}"),
        _ => slicer.1.trim().to_owned(),
    };
    if short.is_empty() {
        name.to_owned()
    } else {
        format!("{name} {short}")
    }
}

/// The caption under the Sliced file pick: "from Bambu Studio 1.9 ·
/// 1 h 12 m · 14 g", for the plate the read describes.
pub fn sliced_summary(s: &SlicedSettings) -> String {
    if s.is_empty() {
        return t("form-sliced-nothing");
    }
    let mut bits: Vec<String> = Vec::new();
    if let Some(slicer) = &s.slicer {
        bits.push(t_args(
            "form-sliced-from",
            &[("slicer", Arg::str(slicer_label(slicer)))],
        ));
    }
    if let Some(plate) = chosen_plate(s) {
        if let Some(secs) = plate.seconds.filter(|s| *s > 0) {
            let min = u32::try_from(secs.div_ceil(60)).unwrap_or(u32::MAX);
            bits.push(format_duration(min));
        }
        let grams: f32 = plate.filaments.iter().map(|f| f.grams).sum();
        if grams > 0.0 {
            bits.push(format!("{} g", crate::format::to_u32(grams.round())));
        }
    }
    if bits.is_empty() {
        return t("form-sliced-nothing");
    }
    bits.join(" · ")
}

impl LogForm {
    /// The user typed in or picked `field`: a sliced file leaves it, and
    /// it is no longer marked as from the slicer.
    pub fn touch(&mut self, field: Field) {
        self.touched.insert(field);
        self.from_slicer.remove(&field);
    }

    /// The field an input edits, for [`LogForm::touch`].
    pub fn input_field(input: crate::prints::Input) -> Option<Field> {
        use crate::prints::Input;
        Some(match input {
            Input::Printer => Field::Printer,
            Input::Material => Field::Material,
            Input::Filament => Field::Filament,
            Input::Layer => Field::Layer,
            Input::Nozzle => Field::Nozzle,
            Input::Bed => Field::Bed,
            Input::Hotend => Field::Hotend,
            Input::Infill => Field::Infill,
            Input::Walls => Field::Walls,
            Input::Date => Field::Date,
            Input::Duration => Field::Duration,
            Input::NewNote => return None,
        })
    }

    fn text_slot(&mut self, field: Field) -> Option<&mut String> {
        Some(match field {
            Field::Material => &mut self.material,
            Field::Filament => &mut self.filament,
            Field::Layer => &mut self.layer,
            Field::Nozzle => &mut self.nozzle,
            Field::Bed => &mut self.bed,
            Field::Hotend => &mut self.hotend,
            Field::Infill => &mut self.infill,
            Field::Walls => &mut self.walls,
            _ => return None,
        })
    }

    /// Fills the fields the user hasn't touched from a sliced file read:
    /// a value the file has takes the place of the recipe's, and a field
    /// an earlier file filled but this one doesn't say goes back to the
    /// recipe's value. `printer` is the user's printer the file's printer
    /// stands for, when exactly one does; else the printer stays and the
    /// slicer's name shows as a hint. A plate whose objects all map onto
    /// parts logs those parts. Log only.
    pub fn apply_sliced(
        &mut self,
        s: &SlicedSettings,
        recipe: Option<&Recipe>,
        printer: Option<String>,
    ) {
        if self.mode == FormMode::Recipe {
            self.fill_recipe_from_sliced(s, printer);
            return;
        }
        if self.mode != FormMode::Log {
            return;
        }
        match chosen_plate(s).and_then(|p| plate_parts(&p.objects, &self.part_names)) {
            Some(parts) => {
                self.log_parts = parts;
                self.parts_from_slicer = true;
            }
            None if self.parts_from_slicer => {
                self.log_parts.clear();
                self.parts_from_slicer = false;
            }
            None => {}
        }
        let basis = recipe
            .map(|r| recipe_basis(r, &self.log_parts).0)
            .unwrap_or_default();
        let read = sliced_print_settings(s);
        for field in SLICED_FIELDS {
            if self.touched.contains(&field) {
                continue;
            }
            let filled = match field {
                Field::Supports => {
                    let (has, v) = (read.supports.is_some(), read.supports.or(basis.supports));
                    if has || self.from_slicer.contains(&field) {
                        self.supports = v;
                    }
                    has
                }
                Field::Adhesion => {
                    let (has, v) = (read.adhesion.is_some(), read.adhesion.or(basis.adhesion));
                    if has || self.from_slicer.contains(&field) {
                        self.adhesion = v;
                    }
                    has
                }
                _ => {
                    let v = field_text(&read, field);
                    let has = v.is_some();
                    let was = self.from_slicer.contains(&field);
                    let fallback = field_text(&basis, field);
                    if let Some(slot) = self.text_slot(field) {
                        match v {
                            Some(v) => *slot = v,
                            None if was => *slot = fallback.unwrap_or_default(),
                            None => {}
                        }
                    }
                    has
                }
            };
            if filled {
                self.from_slicer.insert(field);
            } else {
                self.from_slicer.remove(&field);
            }
        }
        let touched_printer = self.touched.contains(&Field::Printer);
        match printer {
            Some(name) => {
                if !touched_printer {
                    self.printer = name;
                    self.from_slicer.insert(Field::Printer);
                }
                self.slicer_printer_hint = None;
            }
            None => {
                if self.from_slicer.remove(&Field::Printer) && !touched_printer {
                    self.printer = self.base_printer.clone();
                }
                self.slicer_printer_hint = s
                    .printer
                    .as_deref()
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned);
            }
        }
        self.prefilled = self.recipe_prefilled || !self.from_slicer.is_empty();
    }

    /// Recipe editor, "Fill from sliced file" (recipe autofill spec, goal
    /// 3): fills the whole model's fields that are empty or that an earlier
    /// file filled, never one the user typed in; a field the file doesn't
    /// say that an earlier file filled goes back to empty. Nothing happens
    /// while a part is shown.
    fn fill_recipe_from_sliced(&mut self, s: &SlicedSettings, printer: Option<String>) {
        if self.scope.is_some() {
            return;
        }
        let read = sliced_print_settings(s);
        for field in SLICED_FIELDS {
            let was = self.from_slicer.contains(&field);
            if self.touched.contains(&field) {
                continue;
            }
            let filled = match field {
                Field::Supports => {
                    let open = was || self.supports.is_none();
                    if open {
                        self.supports = read.supports;
                    }
                    open && read.supports.is_some()
                }
                Field::Adhesion => {
                    let open = was || self.adhesion.is_none();
                    if open {
                        self.adhesion = read.adhesion;
                    }
                    open && read.adhesion.is_some()
                }
                _ => {
                    let v = field_text(&read, field);
                    match self.text_slot(field) {
                        Some(slot) if was || slot.trim().is_empty() => {
                            let has = v.is_some();
                            *slot = v.unwrap_or_default();
                            has
                        }
                        _ => false,
                    }
                }
            };
            if filled {
                self.from_slicer.insert(field);
            } else {
                self.from_slicer.remove(&field);
            }
        }
        let was = self.from_slicer.contains(&Field::Printer);
        if !self.touched.contains(&Field::Printer) && (was || self.printer.trim().is_empty()) {
            let has = printer.is_some();
            self.printer = printer.unwrap_or_default();
            if has {
                self.from_slicer.insert(Field::Printer);
            } else {
                self.from_slicer.remove(&Field::Printer);
            }
        }
    }

    /// "None (use recipe)": the fields the sliced file filled go back to
    /// the recipe's values (typed fields stay), and the parts back to the
    /// whole model.
    pub fn clear_sliced(&mut self, recipe: Option<&Recipe>) {
        self.apply_sliced(&SlicedSettings::default(), recipe, None);
        self.choice = None;
        self.sliced_read = None;
        self.sliced_failed = false;
    }

    /// "recipe says X" for each field filled from the sliced file whose
    /// value differs from the recipe's for the parts logged: the field,
    /// the recipe's value as text, and whether the recipe requires it.
    pub fn recipe_hints(&self, recipe: &Recipe) -> Vec<(Field, String, bool)> {
        let Ok(now) = self.settings() else {
            return Vec::new();
        };
        let (basis, skip) = recipe_basis(recipe, &self.log_parts);
        HINT_FIELDS
            .into_iter()
            .filter(|f| self.from_slicer.contains(f) && !skip.contains(f))
            .filter(|f| !same_value(&now, &basis, *f))
            .filter_map(|f| {
                let value = hint_value(&basis, f)?;
                let required = required_key(f).is_some_and(|k| recipe.required.contains(k));
                Some((f, value, required))
            })
            .collect()
    }

    /// The picked sliced source.
    pub fn chosen_source(&self) -> Option<&SlicedSource> {
        let c = self.choice.as_ref()?;
        self.sliced.iter().find(|s| s.path == c.source)
    }

    /// When the picked library file was sliced, if that was no later
    /// than the model's last print ("sliced 12 Mar").
    pub fn sliced_stale(&self) -> Option<i64> {
        let src = self.chosen_source()?;
        let last = self.last_print_ms?;
        (matches!(src.path, SourcePath::Library(..)) && src.mtime_ms <= last)
            .then_some(src.mtime_ms)
    }

    /// Where the settings came from, for the attempt: the picked file,
    /// once read and found to hold something.
    fn sliced_ref(&self) -> Option<SlicedRef> {
        let read = self.sliced_read.as_ref().filter(|s| !s.is_empty())?;
        let src = self.chosen_source()?;
        // A plate is only worth naming in a file with several.
        let plate = if read.plates.len() > 1 {
            read.plate
                .or_else(|| self.choice.as_ref().and_then(|c| c.plate))
        } else {
            None
        };
        Some(SlicedRef {
            file: src.file_name.clone(),
            plate,
            slicer: read.slicer.as_ref().map(|(sl, v)| {
                let name = match sl {
                    Slicer::BambuStudio => "Bambu Studio",
                    Slicer::OrcaSlicer => "OrcaSlicer",
                };
                format!("{name} {}", v.trim()).trim().to_owned()
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photo_too_large_names_its_size() {
        let (field, text) = error_message(&CoreError::PhotoTooLarge {
            width: 30_000,
            height: 20_000,
        })
        .unwrap();
        assert_eq!(field, Field::Text);
        assert_eq!(text, "This photo is too large (30000 × 20000 pixels).");
    }

    fn recipe() -> Recipe {
        Recipe {
            settings: PrintSettings {
                material: Some(Material::Petg),
                layer_mm: Some(0.2),
                nozzle_mm: Some(0.4),
                bed_temp: Some(85),
                nozzle_temp: Some(240),
                printer: Some("MK4".into()),
                orientation: Some("flat".into()),
                ..PrintSettings::default()
            },
            ..Recipe::default()
        }
    }

    #[test]
    fn form_prefills_from_recipe() {
        let mut f = LogForm::log(Some(&recipe()), Some("Voron"));
        assert!(f.prefilled);
        // The recipe's settings fold into one line until opened.
        assert!(f.settings_folded());
        f.settings_open = true;
        assert!(!f.settings_folded());
        f.outcome = Some(AttemptResult::Success);
        assert_eq!(f.material, "PETG");
        assert_eq!(f.layer, "0.20");
        assert_eq!(f.nozzle, "0.4");
        assert_eq!(f.bed, "85");
        assert_eq!(f.printer, "MK4", "the recipe's printer wins");
        let a = f.new_attempt().unwrap();
        assert_eq!(a.settings.layer_mm, Some(0.2));
        assert_eq!(
            a.settings.orientation.as_deref(),
            Some("flat"),
            "hidden fields kept"
        );
        let blank = LogForm::log(None, Some("Voron"));
        assert!(!blank.prefilled);
        assert_eq!(blank.printer, "Voron");
    }

    #[test]
    fn form_rejects_out_of_range_with_message() {
        let mut f = LogForm::log(Some(&recipe()), None);
        // Nothing is picked until the user says how it went.
        assert_eq!(f.outcome, None);
        assert_eq!(f.new_attempt().unwrap_err().0, Field::Outcome);
        f.outcome = Some(AttemptResult::Failed);
        f.bed = "850".into();
        let (field, msg) = f.new_attempt().unwrap_err();
        assert_eq!(field, Field::Bed);
        assert!(msg.contains("150"), "{msg}");
        f.bed = "85".into();
        f.layer = "abc".into();
        assert_eq!(f.new_attempt().unwrap_err().0, Field::Layer);
        f.layer = "0,2".into();
        assert_eq!(f.new_attempt().unwrap().settings.layer_mm, Some(0.2));
        f.date = "2999-01-01".into();
        assert_eq!(f.new_attempt().unwrap_err().0, Field::Date);
    }

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration("161"), Some(161));
        assert_eq!(parse_duration("2h 41m"), Some(161));
        assert_eq!(parse_duration("2:41"), Some(161));
        assert_eq!(parse_duration("2 h"), Some(120));
        assert_eq!(parse_duration("45m"), Some(45));
        assert_eq!(parse_duration("45 min"), Some(45));
        assert_eq!(parse_duration("soon"), None);
        assert_eq!(format_duration(161), "2 h 41 m");
        assert_eq!(format_duration(45), "45 m");
        assert_eq!(format_duration(120), "2 h");
    }

    #[test]
    fn empty_recipe_removes_it() {
        let f = LogForm::recipe(None, &[]);
        assert_eq!(f.to_recipe().unwrap(), None);
        let mut f = LogForm::recipe(Some(&recipe()), &[]);
        f.new_note = "Brim on the corners".into();
        let r = f.to_recipe().unwrap().unwrap();
        assert_eq!(r.notes.len(), 1);
        assert_eq!(r.settings.orientation.as_deref(), Some("flat"));
    }

    #[test]
    fn edit_keeps_date_unless_changed() {
        let a = Attempt {
            id: AttemptId::new(),
            printed_at: 1_700_000_000_123,
            result: AttemptResult::Failed,
            settings: PrintSettings::default(),
            duration_min: Some(90),
            notes: "Lifted".into(),
            parts: vec![],
            photos: vec![],
            number: 2,
            updated_at: 0,
            spools: vec![],
            queue_count: false,
            sliced_from: None,
            from_queue: false,
        };
        let mut f = LogForm::edit(&a);
        assert_eq!(f.duration, "1 h 30 m");
        f.outcome = Some(AttemptResult::Partial);
        let b = f.updated(&a).unwrap();
        assert_eq!(b.printed_at, a.printed_at);
        assert_eq!(b.result, AttemptResult::Partial);
        assert_eq!(b.duration_min, Some(90));
        assert_eq!(b.notes, "Lifted");
    }

    fn parts() -> Vec<String> {
        vec!["body.stl".into(), "ring.stl".into()]
    }

    #[test]
    fn part_settings_are_edited_separately() {
        let mut f = LogForm::recipe(Some(&recipe()), &parts());
        assert!(f.has_part_choice());
        f.select_scope(Some("ring.stl".into())).unwrap();
        assert_eq!(f.layer, "", "a part starts with no settings of its own");
        assert_eq!(f.hint(crate::prints::Input::Layer), "0.20");
        f.layer = "0.12".into();
        f.walls = "4".into();
        assert!(f.part_has_settings("ring.stl"));
        assert!(!f.part_has_settings("body.stl"));
        // Back to the whole model: its fields come back untouched.
        f.select_scope(None).unwrap();
        assert_eq!(f.layer, "0.20");
        f.bed = "90".into();
        let r = f.to_recipe().unwrap().unwrap();
        assert_eq!(r.settings.bed_temp, Some(90));
        assert_eq!(r.settings.layer_mm, Some(0.2));
        assert_eq!(r.parts.len(), 1);
        assert_eq!(r.parts[0].part, "ring.stl");
        assert_eq!(r.parts[0].settings.layer_mm, Some(0.12));
        assert_eq!(r.parts[0].settings.walls, Some(4));
        assert_eq!(r.parts[0].settings.material, None, "only what differs");
    }

    #[test]
    fn saving_while_a_part_is_shown_keeps_both() {
        let mut f = LogForm::recipe(Some(&recipe()), &parts());
        f.select_scope(Some("body.stl".into())).unwrap();
        f.infill = "40".into();
        let r = f.to_recipe().unwrap().unwrap();
        assert_eq!(r.settings, recipe().settings);
        assert_eq!(r.parts[0].settings.infill_pct, Some(40));
    }

    #[test]
    fn cleared_part_loses_its_settings() {
        let mut saved = recipe();
        saved.parts = vec![PartOverride {
            part: "gone.stl".into(),
            settings: PrintSettings {
                layer_mm: Some(0.1),
                ..PrintSettings::default()
            },
        }];
        let mut f = LogForm::recipe(Some(&saved), &["body.stl".into()]);
        assert_eq!(
            f.parts,
            ["body.stl", "gone.stl"],
            "missing parts still listed"
        );
        f.select_scope(Some("gone.stl".into())).unwrap();
        assert_eq!(f.layer, "0.10");
        f.clear_part();
        assert!(!f.part_has_settings("gone.stl"));
        assert!(f.to_recipe().unwrap().unwrap().parts.is_empty());
    }

    #[test]
    fn invalid_part_value_blocks_switching() {
        let mut f = LogForm::recipe(Some(&recipe()), &parts());
        f.select_scope(Some("ring.stl".into())).unwrap();
        f.bed = "900".into();
        assert_eq!(f.select_scope(None).unwrap_err().0, Field::Bed);
        assert_eq!(f.scope.as_deref(), Some("ring.stl"));
    }

    #[test]
    fn single_part_models_have_no_part_choice() {
        let f = LogForm::recipe(Some(&recipe()), &["only.stl".into()]);
        assert!(!f.has_part_choice());
    }

    #[test]
    fn spool_rows_add_up_and_skip_blanks() {
        let a = SpoolId::new();
        let b = SpoolId::new();
        let mut f = LogForm::log(None, None);
        f.spools = vec![
            SpoolRow {
                spool: Some(a),
                grams: "84".into(),
                wanted: None,
            },
            SpoolRow {
                spool: Some(a),
                grams: "16 g".into(),
                wanted: None,
            },
            SpoolRow {
                spool: Some(b),
                grams: String::new(),
                wanted: None,
            },
            SpoolRow {
                spool: None,
                grams: "40".into(),
                wanted: None,
            },
        ];
        assert_eq!(
            f.spool_uses().unwrap(),
            vec![SpoolUse {
                spool: a,
                grams: 100
            }]
        );
        f.spools[0].grams = "lots".into();
        assert_eq!(f.spool_uses().unwrap_err().0, Field::Spools);
    }

    #[test]
    fn prefill_fills_untouched_log_only() {
        let s = SpoolId::new();
        let rows = vec![PrefillRow {
            material: Some(Material::Petg),
            color: None,
            grams: 84,
            spool: Some(s),
        }];
        let mut f = LogForm::log(None, None);
        f.apply_prefill(&None, &rows);
        assert_eq!(f.spools.len(), 1);
        assert_eq!(f.spools[0].grams, "84");
        f.spools_touched = true;
        f.apply_prefill(&None, &[]);
        assert_eq!(f.spools.len(), 1);
        let mut r = LogForm::recipe(None, &[]);
        r.apply_prefill(&None, &rows);
        assert!(r.spools.is_empty());
    }

    fn line(default_on: bool) -> QueueLine {
        QueueLine {
            left: 2,
            wanted: 4,
            default_on,
        }
    }

    #[test]
    fn log_form_queue_switch_defaults() {
        // Success, and the print covers the entry: on, and it counts.
        let mut f = LogForm::log(None, None);
        f.set_queue(Some(line(true)));
        assert!(!f.queue_on, "nothing picked yet");
        f.set_outcome(AttemptResult::Success);
        assert!(f.queue_on);
        assert!(f.new_attempt().unwrap().queue_count);
        // Partial: off, and it doesn't count.
        f.set_outcome(AttemptResult::Partial);
        assert!(!f.queue_on);
        assert!(!f.new_attempt().unwrap().queue_count);
        f.set_outcome(AttemptResult::Failed);
        assert!(!f.queue_on);
        // Only some of the entry's parts: off, even for Success.
        let mut f = LogForm::log(None, None);
        f.set_outcome(AttemptResult::Success);
        f.set_queue(Some(line(false)));
        assert!(!f.queue_on);
        assert!(!f.new_attempt().unwrap().queue_count);
        // Not queued: no line, never counts.
        let mut f = LogForm::log(None, None);
        f.set_outcome(AttemptResult::Success);
        assert!(f.queue.is_none());
        assert!(!f.new_attempt().unwrap().queue_count);
    }

    #[test]
    fn switch_survives_outcome_toggle_back_to_success_only_if_user_set() {
        // Left alone, it follows the outcome back to on.
        let mut f = LogForm::log(None, None);
        f.set_queue(Some(line(true)));
        f.set_outcome(AttemptResult::Success);
        f.set_outcome(AttemptResult::Partial);
        f.set_outcome(AttemptResult::Success);
        assert!(f.queue_on);
        // Turned off for a spare: it stays off after a detour.
        f.toggle_queue(false);
        f.set_outcome(AttemptResult::Failed);
        assert!(!f.queue_on);
        f.set_outcome(AttemptResult::Success);
        assert!(!f.queue_on, "the user's choice survives");
        // Turned on for some of the parts: on again after a detour.
        let mut f = LogForm::log(None, None);
        f.set_queue(Some(line(false)));
        f.set_outcome(AttemptResult::Success);
        f.toggle_queue(true);
        assert!(f.queue_on);
        f.set_outcome(AttemptResult::Partial);
        assert!(!f.queue_on);
        f.toggle_queue(true);
        assert!(!f.queue_on, "only a success can count");
        f.set_outcome(AttemptResult::Success);
        assert!(f.queue_on);
        // A failed attempt edited to Success doesn't count until the user
        // turns the switch on.
        let a = Attempt {
            id: AttemptId::new(),
            printed_at: 1_700_000_000_123,
            result: AttemptResult::Failed,
            settings: PrintSettings::default(),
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
        };
        let mut f = LogForm::edit(&a);
        f.set_queue(Some(line(true)));
        f.set_outcome(AttemptResult::Success);
        assert!(!f.queue_on);
        assert!(!f.updated(&a).unwrap().queue_count);
        f.toggle_queue(true);
        assert!(f.updated(&a).unwrap().queue_count);
        // A counted success edited to Failed and back keeps counting.
        let counted = Attempt {
            result: AttemptResult::Success,
            queue_count: true,
            ..a.clone()
        };
        let mut f = LogForm::edit(&counted);
        f.set_queue(Some(line(true)));
        assert!(f.queue_on);
        f.set_outcome(AttemptResult::Failed);
        assert!(!f.updated(&counted).unwrap().queue_count);
        f.set_outcome(AttemptResult::Success);
        assert!(f.updated(&counted).unwrap().queue_count);
    }

    // ---- Slicer prefill (spec §9) ----

    use printdex_core::{SlicedChoice, SlicedSource, SourcePath};
    use printdex_mesh::{
        AdhesionRead, FilamentUse, PlateInfo, SlicedKind, SlicedSettings, Slicer, SupportsRead,
    };

    fn source(name: &str, mtime_ms: i64) -> SlicedSource {
        SlicedSource {
            path: SourcePath::External(PathBuf::from(format!("/s/{name}"))),
            file_name: name.into(),
            kind: SlicedKind::GcodeThreeMf,
            mtime_ms,
            info: None,
        }
    }

    fn plate(index: u32, objects: &[&str]) -> PlateInfo {
        PlateInfo {
            index,
            name: None,
            seconds: Some(4320),
            filaments: vec![FilamentUse {
                material: "PETG".into(),
                color: None,
                grams: 14.2,
            }],
            objects: objects.iter().map(|o| (*o).to_owned()).collect(),
        }
    }

    fn sliced() -> SlicedSettings {
        SlicedSettings {
            slicer: Some((Slicer::BambuStudio, "01.09.05.52".into())),
            printer: Some("Bambu Lab X1 Carbon".into()),
            plates: vec![plate(1, &[])],
            plate: Some(1),
            layer_mm: Some(0.16),
            nozzle_mm: Some(0.4),
            nozzle_temp: Some(250),
            bed_temp: Some(80),
            infill_pct: Some(15),
            walls: Some(3),
            supports: Some(SupportsRead::Tree),
            adhesion: Some(AdhesionRead::Brim),
            material: Some("PETG".into()),
            filament: Some("Bambu PETG HF".into()),
        }
    }

    #[test]
    fn preselects_newest_sliced_after_last_print() {
        // Newest first, as the engine lists them.
        let list = [source("new.gcode", 300), source("old.gcode", 100)];
        assert_eq!(preselect(&list, Some(200)), Some((0, false)));
        assert_eq!(preselect(&list, None), Some((0, false)));
        // Every file is older than the last print: still the newest, but
        // marked stale so the caption shows its date.
        assert_eq!(preselect(&list, Some(500)), Some((0, true)));
        assert_eq!(preselect(&[], Some(1)), None);
    }

    #[test]
    fn apply_sliced_fills_untouched_only() {
        let mut f = LogForm::log(Some(&recipe()), Some("Voron"));
        f.layer = "0.28".into();
        f.touch(Field::Layer);
        f.apply_sliced(&sliced(), Some(&recipe()), None);
        assert_eq!(f.layer, "0.28", "a typed field is never overwritten");
        assert_eq!(f.nozzle, "0.4");
        assert_eq!(f.hotend, "250");
        assert_eq!(f.bed, "80");
        assert_eq!(f.infill, "15");
        assert_eq!(f.walls, "3");
        assert_eq!(f.supports, Some(Supports::Tree));
        assert_eq!(f.adhesion, Some(Adhesion::Brim));
        assert_eq!(f.material, "PETG");
        assert_eq!(f.filament, "Bambu PETG HF");
        assert!(f.prefilled && f.settings_folded());
        // A recipe's own values stay (only empty fields fill).
        let mut r = LogForm::recipe(Some(&recipe()), &[]);
        r.apply_sliced(&sliced(), Some(&recipe()), None);
        assert_eq!(r.bed, "85");
    }

    #[test]
    fn recipe_tick_only_for_success_without_recipe() {
        let mut f = LogForm::log(None, None);
        assert!(!f.recipe_tick_shown(), "no outcome picked yet");
        f.set_outcome(AttemptResult::Success);
        assert!(f.recipe_tick_shown() && f.saves_recipe());
        f.save_recipe = false;
        assert!(!f.saves_recipe());
        f.save_recipe = true;
        f.set_outcome(AttemptResult::Failed);
        assert!(!f.recipe_tick_shown() && !f.saves_recipe());
        // A recipe with settings already: no tick.
        let mut g = LogForm::log(Some(&recipe()), None);
        g.set_outcome(AttemptResult::Success);
        assert!(!g.recipe_tick_shown());
        // Notes only: still offered.
        let notes = Recipe {
            notes: vec![RecipeNote {
                material: None,
                text: "Brim".into(),
            }],
            ..Recipe::default()
        };
        let mut h = LogForm::log(Some(&notes), None);
        h.set_outcome(AttemptResult::Success);
        assert!(h.recipe_tick_shown());
        // Edits never offer it.
        let mut e = LogForm::recipe(None, &[]);
        e.outcome = Some(AttemptResult::Success);
        assert!(!e.recipe_tick_shown());
    }

    #[test]
    fn suggestion_from_sliced_file() {
        assert_eq!(suggested_settings(&SlicedSettings::default(), None), None);
        let s = suggested_settings(&sliced(), Some("Voron".into())).unwrap();
        assert_eq!(s.layer_mm, Some(0.16));
        assert_eq!(s.bed_temp, Some(80));
        assert_eq!(s.printer.as_deref(), Some("Voron"));
        // A recipe with settings is never replaced.
        assert_eq!(recipe_with_settings(Some(&recipe()), s.clone()), None);
        // Notes-only recipes count as having none; the notes stay.
        let notes = Recipe {
            notes: vec![RecipeNote {
                material: None,
                text: "Brim helps".into(),
            }],
            ..Recipe::default()
        };
        let r = recipe_with_settings(Some(&notes), s.clone()).unwrap();
        assert_eq!(r.notes.len(), 1);
        assert_eq!(r.settings, s);
        assert_eq!(recipe_with_settings(None, s.clone()).unwrap().settings, s);
    }

    #[test]
    fn recipe_fill_only_empty_fields() {
        let mut r = LogForm::recipe(Some(&recipe()), &[]);
        r.infill = "20".into();
        r.touch(Field::Infill);
        r.apply_sliced(&sliced(), Some(&recipe()), Some("Voron".into()));
        assert_eq!(r.bed, "85", "the recipe's value stays");
        assert_eq!(r.layer, "0.20");
        assert_eq!(r.printer, "MK4");
        assert_eq!(r.infill, "20", "typed stays");
        assert_eq!(r.walls, "3", "empty fills");
        assert_eq!(r.supports, Some(Supports::Tree));
        assert!(r.from_slicer.contains(&Field::Walls));
        assert!(!r.from_slicer.contains(&Field::Bed));
        let saved = r.to_recipe().unwrap().unwrap();
        assert_eq!(saved.settings.walls, Some(3));
        assert_eq!(saved.settings.bed_temp, Some(85));
    }

    #[test]
    fn recipe_fill_none_restores_empty() {
        let mut r = LogForm::recipe(None, &[]);
        r.apply_sliced(&sliced(), None, Some("Voron".into()));
        assert_eq!(r.layer, "0.16");
        assert_eq!(r.printer, "Voron");
        r.clear_sliced(None);
        assert_eq!(r.layer, "");
        assert_eq!(r.printer, "");
        assert_eq!(r.supports, None);
        assert!(r.from_slicer.is_empty());
    }

    #[test]
    fn recipe_fill_ignored_while_part_shown() {
        let mut r = LogForm::recipe(None, &["a.stl".into(), "b.stl".into()]);
        r.select_scope(Some("a.stl".into())).unwrap();
        r.apply_sliced(&sliced(), None, None);
        assert_eq!(r.layer, "");
        assert!(r.from_slicer.is_empty());
    }

    #[test]
    fn switching_source_keeps_typed_fields() {
        let mut f = LogForm::log(Some(&recipe()), None);
        f.apply_sliced(&sliced(), Some(&recipe()), None);
        assert_eq!(f.layer, "0.16");
        f.layer = "0.12".into();
        f.touch(Field::Layer);
        let other = SlicedSettings {
            layer_mm: Some(0.28),
            bed_temp: Some(70),
            nozzle_temp: None,
            ..sliced()
        };
        f.apply_sliced(&other, Some(&recipe()), None);
        assert_eq!(f.layer, "0.12", "typed value stays");
        assert_eq!(f.bed, "70", "untouched field refills");
        // The new file doesn't say the hotend: back to the recipe's.
        assert_eq!(f.hotend, "240");
        assert!(!f.from_slicer.contains(&Field::Hotend));
    }

    #[test]
    fn from_slicer_marks_follow_filled_fields() {
        let mut f = LogForm::log(Some(&recipe()), None);
        assert!(f.from_slicer.is_empty());
        let partial = SlicedSettings {
            layer_mm: Some(0.16),
            bed_temp: Some(80),
            ..SlicedSettings::default()
        };
        f.apply_sliced(&partial, Some(&recipe()), None);
        assert_eq!(
            f.from_slicer,
            BTreeSet::from([Field::Layer, Field::Bed]),
            "only what the file filled"
        );
        // Typing in a filled field takes its mark away.
        f.bed = "90".into();
        f.touch(Field::Bed);
        assert_eq!(f.from_slicer, BTreeSet::from([Field::Layer]));
    }

    #[test]
    fn recipe_hint_when_value_differs() {
        let mut f = LogForm::log(Some(&recipe()), None);
        f.apply_sliced(&sliced(), Some(&recipe()), None);
        let hints = f.recipe_hints(&recipe());
        // Layer 0.16 vs 0.20, bed 80 vs 85, hotend 250 vs 240; nozzle and
        // material match; infill, walls, supports, adhesion aren't in the
        // recipe.
        assert_eq!(
            hints,
            vec![
                (Field::Layer, "0.20 mm".to_owned(), false),
                (Field::Hotend, "240 °C".to_owned(), false),
                (Field::Bed, "85 °C".to_owned(), false),
            ]
        );
        // A value the user typed is theirs: no hint.
        f.bed = "70".into();
        f.touch(Field::Bed);
        assert!(!f.recipe_hints(&recipe()).iter().any(|h| h.0 == Field::Bed));
    }

    #[test]
    fn required_field_hint_is_warning() {
        let mut r = recipe();
        r.required.insert("layer_mm".into());
        let mut f = LogForm::log(Some(&r), None);
        f.apply_sliced(&sliced(), Some(&r), None);
        let hints = f.recipe_hints(&r);
        assert!(hints.contains(&(Field::Layer, "0.20 mm".to_owned(), true)));
        assert!(hints.contains(&(Field::Bed, "85 °C".to_owned(), false)));
    }

    fn two_part_recipe(b_layer: Option<f32>) -> Recipe {
        let mut r = recipe();
        r.parts = vec![PartOverride {
            part: "a.stl".into(),
            settings: PrintSettings {
                layer_mm: Some(0.16),
                ..PrintSettings::default()
            },
        }];
        if let Some(l) = b_layer {
            r.parts.push(PartOverride {
                part: "b.stl".into(),
                settings: PrintSettings {
                    layer_mm: Some(l),
                    ..PrintSettings::default()
                },
            });
        }
        r
    }

    #[test]
    fn hints_use_part_override_for_single_part() {
        let r = two_part_recipe(None);
        let mut f = LogForm::log(Some(&r), None);
        f.part_names = vec!["a.stl".into(), "b.stl".into()];
        let s = SlicedSettings {
            plates: vec![plate(1, &["a.stl"])],
            ..sliced()
        };
        f.apply_sliced(&s, Some(&r), None);
        assert_eq!(f.log_parts, vec!["a.stl".to_owned()]);
        // a.stl's recipe layer is 0.16, as sliced: no layer hint.
        let hints = f.recipe_hints(&r);
        assert!(!hints.iter().any(|h| h.0 == Field::Layer), "{hints:?}");
        assert!(hints.iter().any(|h| h.0 == Field::Bed));
    }

    #[test]
    fn no_part_hints_when_parts_have_different_overrides() {
        let r = two_part_recipe(Some(0.28));
        let mut f = LogForm::log(Some(&r), None);
        f.part_names = vec!["a.stl".into(), "b.stl".into(), "c.stl".into()];
        let s = SlicedSettings {
            layer_mm: Some(0.12),
            plates: vec![plate(1, &["a.stl", "b.stl"])],
            ..sliced()
        };
        f.apply_sliced(&s, Some(&r), None);
        assert_eq!(f.log_parts, vec!["a.stl".to_owned(), "b.stl".to_owned()]);
        let hints = f.recipe_hints(&r);
        // The parts disagree on the layer: no layer hint at all, but the
        // whole-model values still compare.
        assert!(!hints.iter().any(|h| h.0 == Field::Layer), "{hints:?}");
        assert!(hints.iter().any(|h| h.0 == Field::Bed));
    }

    #[test]
    fn plate_objects_set_parts_when_all_map() {
        let parts = [
            "Base.stl".to_owned(),
            "Lid.STL".to_owned(),
            "Pin.3mf".to_owned(),
        ];
        // By file name or stem, ignoring case.
        assert_eq!(
            plate_parts(&["base.stl".into(), "Lid".into()], &parts),
            Some(vec!["Base.stl".to_owned(), "Lid.STL".to_owned()])
        );
        // Every part: the whole model.
        assert_eq!(
            plate_parts(&["Base".into(), "Lid".into(), "Pin".into()], &parts),
            Some(Vec::new())
        );
        // One doesn't map: leave the parts alone.
        assert_eq!(plate_parts(&["Base".into(), "Hinge".into()], &parts), None);
        assert_eq!(plate_parts(&[], &parts), None);
        let mut f = LogForm::log(None, None);
        f.part_names = parts.to_vec();
        let s = SlicedSettings {
            plates: vec![plate(1, &["Base", "Hinge"])],
            ..sliced()
        };
        f.apply_sliced(&s, None, None);
        assert!(f.log_parts.is_empty(), "the whole model, as before");
    }

    #[test]
    fn printer_filled_only_when_engine_matches() {
        let mut f = LogForm::log(None, Some("Voron"));
        f.apply_sliced(&sliced(), None, Some("Studio X1C".into()));
        assert_eq!(f.printer, "Studio X1C");
        assert!(f.from_slicer.contains(&Field::Printer));
        assert_eq!(f.slicer_printer_hint, None);
        // No match: the last print's printer stays, with a hint.
        f.apply_sliced(&sliced(), None, None);
        assert_eq!(f.printer, "Voron");
        assert!(!f.from_slicer.contains(&Field::Printer));
        assert_eq!(
            f.slicer_printer_hint.as_deref(),
            Some("Bambu Lab X1 Carbon")
        );
        // A printer the user typed stays even when one matches.
        f.printer = "Mine".into();
        f.touch(Field::Printer);
        f.apply_sliced(&sliced(), None, Some("Studio X1C".into()));
        assert_eq!(f.printer, "Mine");
    }

    #[test]
    fn none_option_restores_recipe_values() {
        let mut f = LogForm::log(Some(&recipe()), Some("Voron"));
        f.part_names = vec!["a.stl".into(), "b.stl".into()];
        f.walls = "5".into();
        f.touch(Field::Walls);
        let s = SlicedSettings {
            plates: vec![plate(1, &["a.stl"])],
            ..sliced()
        };
        f.apply_sliced(&s, Some(&recipe()), Some("Studio X1C".into()));
        f.clear_sliced(Some(&recipe()));
        assert_eq!(f.layer, "0.20");
        assert_eq!(f.bed, "85");
        assert_eq!(f.infill, "", "the recipe doesn't say");
        assert_eq!(f.supports, None);
        assert_eq!(f.walls, "5", "typed stays");
        assert_eq!(f.printer, "MK4", "back to the recipe's printer");
        assert!(f.from_slicer.is_empty());
        assert!(f.log_parts.is_empty());
        assert_eq!(f.slicer_printer_hint, None);
    }

    #[test]
    fn save_writes_sliced_from() {
        let mut f = LogForm::log(None, None);
        f.outcome = Some(AttemptResult::Success);
        assert_eq!(f.new_attempt().unwrap().sliced_from, None);
        let s = SlicedSettings {
            plates: vec![plate(1, &[]), plate(2, &[])],
            plate: Some(2),
            ..sliced()
        };
        f.choice = Some(SlicedChoice {
            source: SourcePath::External(PathBuf::from("/s/Benchy.gcode.3mf")),
            plate: Some(2),
        });
        f.sliced.push(source("Benchy.gcode.3mf", 1));
        f.sliced_read = Some(s.clone());
        f.apply_sliced(&s, None, None);
        let a = f.new_attempt().unwrap();
        assert_eq!(
            a.sliced_from,
            Some(printdex_core::SlicedRef {
                file: "Benchy.gcode.3mf".into(),
                plate: Some(2),
                slicer: Some("Bambu Studio 01.09.05.52".into()),
            })
        );
        assert_eq!(a.settings.layer_mm, Some(0.16));
    }

    #[test]
    fn sliced_caption_names_slicer_time_and_grams() {
        assert_eq!(
            sliced_summary(&sliced()),
            "from Bambu Studio 1.9 · 1 h 12 m · 14 g"
        );
        assert_eq!(
            sliced_summary(&SlicedSettings::default()),
            "Nothing to fill in from this file"
        );
    }

    #[test]
    fn duration_refills_while_untouched() {
        use printdex_core::DurationSource::Slicer as S;
        let mut f = LogForm::log(None, None);
        f.apply_duration(&None, Some((72, S)));
        f.apply_duration(&None, Some((30, S)));
        assert_eq!(f.duration, "30 m", "a prefilled time follows the file");
        f.duration = "2h".into();
        f.duration_from = None;
        f.apply_duration(&None, Some((72, S)));
        assert_eq!(f.duration, "2h");
    }

    fn pick(name: &str) -> Option<SlicedChoice> {
        Some(SlicedChoice {
            source: printdex_core::SourcePath::External(std::path::PathBuf::from(name)),
            plate: None,
        })
    }

    #[test]
    fn stale_duration_and_prefill_are_ignored() {
        use printdex_core::DurationSource::Slicer as S;
        let mut f = LogForm::log(None, None);
        f.choice = pick("b.3mf");
        f.apply_duration(&pick("a.3mf"), Some((72, S)));
        assert_eq!(f.duration, "");
        assert!(f.duration_from.is_none());
        f.apply_duration(&pick("b.3mf"), Some((30, S)));
        f.apply_duration(&pick("a.3mf"), Some((72, S)));
        assert_eq!(f.duration, "30 m");
        let row = PrefillRow {
            spool: None,
            material: None,
            color: Default::default(),
            grams: 5,
        };
        f.apply_prefill(&pick("a.3mf"), std::slice::from_ref(&row));
        assert!(f.spools.is_empty(), "{:?}", f.spools.len());
        f.apply_prefill(&pick("b.3mf"), std::slice::from_ref(&row));
        assert_eq!(f.spools.len(), 1);
        f.apply_prefill(&pick("b.3mf"), &[]);
        assert!(f.spools.is_empty(), "no filament use clears untouched rows");
    }

    #[test]
    fn no_estimate_clears_the_prefilled_time_only() {
        use printdex_core::DurationSource::Slicer as S;
        let mut f = LogForm::log(None, None);
        f.choice = pick("a.3mf");
        f.apply_duration(&pick("a.3mf"), Some((72, S)));
        f.choice = None;
        f.apply_duration(&None, None);
        assert_eq!(f.duration, "");
        assert!(f.duration_from.is_none());
        f.duration = "2h".into();
        f.duration_from = None;
        f.apply_duration(&None, None);
        assert_eq!(f.duration, "2h", "a typed time survives");
        f.choice = pick("c.3mf");
        f.apply_duration(&pick("a.3mf"), Some((9, S)));
        assert_eq!(f.duration, "2h", "and a stale estimate");
    }
}
