//! The Filament screen: the drawer of spools, weigh-ins, drying, stock
//! rules, and the forms that add and edit filaments and spools
//! (filament spools design §7-§8).

use std::sync::Arc;

use iced::Task;
use iced::widget::{Id, operation};
use printdex_core::filament::{DEFAULT_NET_G, MAX_SPOOL_G, format_color, parse_color};
use printdex_core::{
    CoreError, Filament, FilamentId, FilamentView, Material, Spool, SpoolEvent, SpoolEventId,
    SpoolId, SpoolView, StockRule,
};

use crate::app::{App, Message, Screen};
use crate::i18n::t;

/// The first field of an open panel, focused when it opens.
pub fn panel_input_id() -> Id {
    Id::new("filament-panel")
}

/// What the panel under the toolbar is doing.
#[derive(Clone, Debug, PartialEq)]
pub enum Panel {
    Weigh(WeighForm),
    Adjust(AdjustForm),
    Filament(FilamentForm),
    Spool(SpoolForm),
    History(SpoolId, Vec<SpoolEvent>),
    /// Asking before deleting a spool, or a filament with all its spools.
    ConfirmDelete(Target),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Spool(SpoolId),
    Filament(FilamentId),
}

/// "Weigh": one number, read as the scale shows it (spool included) or as
/// filament left.
#[derive(Clone, Debug, PartialEq)]
pub struct WeighForm {
    pub spool: SpoolId,
    pub input: String,
    /// The number is the scale reading, empty spool included.
    pub scale: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AdjustForm {
    pub spool: SpoolId,
    /// Grams used; a leading minus gives grams back.
    pub grams: String,
    pub note: String,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RuleKind {
    #[default]
    Off,
    Grams,
    Spares,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FilamentForm {
    /// `None` for a new filament.
    pub id: Option<FilamentId>,
    pub brand: String,
    pub name: String,
    pub material: String,
    pub color: String,
    pub net: String,
    pub tare: String,
    pub rule: RuleKind,
    pub rule_value: String,
    pub notes: String,
    /// New filaments: how many spools to add with it.
    pub spools: String,
    pub error: Option<(FilamentInput, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpoolForm {
    pub spool: Spool,
    pub location: String,
    pub net: String,
    pub tare: String,
    pub error: Option<(FilamentInput, String)>,
}

/// A text field of the filament and spool forms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilamentInput {
    Brand,
    Name,
    Material,
    Color,
    Net,
    Tare,
    RuleValue,
    Notes,
    Spools,
    Location,
}

#[derive(Clone, Debug)]
pub enum Fx {
    Load,
    Loaded(Result<Vec<FilamentView>, Arc<CoreError>>),
    Search(String),
    ClearSearch,
    Material(Option<String>),
    Select(SpoolId),
    ShowUsedUp(bool),
    // Spool actions.
    Weigh(SpoolId),
    WeighInput(String),
    WeighScale(bool),
    Dried(SpoolId),
    Adjust(SpoolId),
    AdjustGrams(String),
    AdjustNote(String),
    UsedUp(SpoolId, bool),
    History(SpoolId),
    HistoryLoaded(SpoolId, Result<Vec<SpoolEvent>, Arc<CoreError>>),
    EditSpool(SpoolId),
    AddSpool(FilamentId),
    AskDelete(Target),
    DeleteEvent(SpoolEventId),
    // Filament form.
    NewFilament,
    EditFilament(FilamentId),
    Input(FilamentInput, String),
    Rule(RuleKind),
    Save,
    Cancel,
    Done(Result<(), Arc<CoreError>>),
    Confirm,
}

/// A material and its filaments, each with the spools to show.
pub type Shelf<'a> = (String, Vec<(&'a FilamentView, Vec<&'a SpoolView>)>);

#[derive(Debug, Default)]
pub struct FilamentUi {
    pub loaded: bool,
    pub drawer: Vec<FilamentView>,
    pub query: String,
    /// Material label to show, or all.
    pub material: Option<String>,
    pub selected: Option<SpoolId>,
    pub panel: Option<Panel>,
    pub show_used_up: bool,
    pub error: Option<String>,
}

impl FilamentUi {
    /// Filaments their stock rule says to reorder.
    pub fn low_count(&self) -> usize {
        self.drawer.iter().filter(|f| f.low).count()
    }

    pub fn low(&self) -> impl Iterator<Item = &FilamentView> {
        self.drawer.iter().filter(|f| f.low)
    }

    pub fn spool(&self, id: SpoolId) -> Option<(&FilamentView, &SpoolView)> {
        self.drawer
            .iter()
            .find_map(|f| f.spools.iter().find(|s| s.spool.id == id).map(|s| (f, s)))
    }

    /// Materials in the drawer, in menu order.
    pub fn materials(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for f in &self.drawer {
            let l = f.filament.material.label().to_owned();
            if !out.contains(&l) {
                out.push(l);
            }
        }
        let rank = |l: &String| {
            Material::KNOWN
                .iter()
                .position(|m| m.label() == l)
                .unwrap_or(usize::MAX)
        };
        out.sort_by_key(|l| (rank(l), l.clone()));
        out
    }

    /// The filaments to show, grouped by material in menu order, with the
    /// spools that match the search. Filaments without a matching spool
    /// show when the filament itself matches.
    pub fn shown(&self) -> Vec<Shelf<'_>> {
        let q = self.query.trim().to_lowercase();
        let mut groups: Vec<Shelf<'_>> = Vec::new();
        for m in self.materials() {
            if self.material.as_ref().is_some_and(|x| *x != m) {
                continue;
            }
            let mut rows = Vec::new();
            for f in self
                .drawer
                .iter()
                .filter(|f| f.filament.material.label() == m && !f.filament.archived)
            {
                let f_match = q.is_empty() || matches_filament(&f.filament, &q);
                let spools: Vec<&SpoolView> = f
                    .spools
                    .iter()
                    .filter(|s| self.show_used_up || s.spool.used_up_at.is_none())
                    .filter(|s| f_match || matches_spool(&s.spool, &q))
                    .collect();
                if f_match || !spools.is_empty() {
                    rows.push((f, spools));
                }
            }
            if !rows.is_empty() {
                groups.push((m, rows));
            }
        }
        groups
    }

    /// Used-up spools hidden by default.
    pub fn used_up_count(&self) -> usize {
        self.drawer
            .iter()
            .flat_map(|f| f.spools.iter())
            .filter(|s| s.spool.used_up_at.is_some())
            .count()
    }
}

fn matches_filament(f: &Filament, q: &str) -> bool {
    f.display_name().to_lowercase().contains(q)
}

/// `#12`, `12` or the location.
fn matches_spool(s: &Spool, q: &str) -> bool {
    let n = q.trim_start_matches('#');
    (!n.is_empty() && s.number.to_string() == n) || s.location.to_lowercase().contains(q)
}

/// Grams of filament left from what the user typed in Weigh.
pub fn parse_weigh(input: &str, scale: bool, tare: Option<u32>) -> Result<u32, String> {
    let g = parse_grams(input).ok_or_else(|| t("filament-error-grams"))?;
    if !scale {
        return Ok(g);
    }
    let tare = tare.ok_or_else(|| t("filament-error-no-tare"))?;
    g.checked_sub(tare)
        .ok_or_else(|| t("filament-error-under-tare"))
}

/// Whole grams, 0 to the largest spool; "1,182 g" and "1182" both work.
pub fn parse_grams(s: &str) -> Option<u32> {
    let digits: String = s
        .trim()
        .trim_end_matches('g')
        .trim()
        .chars()
        .filter(|c| !matches!(c, ',' | '.' | '\'' | ' ' | '\u{a0}'))
        .collect();
    let g: u32 = digits.parse().ok()?;
    (g <= MAX_SPOOL_G).then_some(g)
}

fn opt_grams(s: &str) -> Result<Option<u32>, ()> {
    if s.trim().is_empty() {
        Ok(None)
    } else {
        parse_grams(s).map(Some).ok_or(())
    }
}

impl FilamentForm {
    pub fn new() -> FilamentForm {
        FilamentForm {
            id: None,
            brand: String::new(),
            name: String::new(),
            material: "PLA".into(),
            color: String::new(),
            net: DEFAULT_NET_G.to_string(),
            tare: String::new(),
            rule: RuleKind::Off,
            rule_value: String::new(),
            notes: String::new(),
            spools: "1".into(),
            error: None,
        }
    }

    pub fn edit(f: &Filament) -> FilamentForm {
        let (rule, rule_value) = match f.rule {
            None => (RuleKind::Off, String::new()),
            Some(StockRule::Grams(n)) => (RuleKind::Grams, n.to_string()),
            Some(StockRule::Spares(n)) => (RuleKind::Spares, n.to_string()),
        };
        FilamentForm {
            id: Some(f.id),
            brand: f.brand.clone(),
            name: f.name.clone(),
            material: f.material.label().to_owned(),
            color: f.color.map(format_color).unwrap_or_default(),
            net: f.net_g.to_string(),
            tare: f.tare_g.map(|t| t.to_string()).unwrap_or_default(),
            rule,
            rule_value,
            notes: f.notes.clone(),
            spools: String::new(),
            error: None,
        }
    }

    pub fn set(&mut self, field: FilamentInput, v: String) {
        let slot = match field {
            FilamentInput::Brand => &mut self.brand,
            FilamentInput::Name => &mut self.name,
            FilamentInput::Material => &mut self.material,
            FilamentInput::Color => &mut self.color,
            FilamentInput::Net => &mut self.net,
            FilamentInput::Tare => &mut self.tare,
            FilamentInput::RuleValue => &mut self.rule_value,
            FilamentInput::Notes => &mut self.notes,
            FilamentInput::Spools => &mut self.spools,
            FilamentInput::Location => return,
        };
        *slot = v;
        self.error = None;
    }

    /// The filament the form describes, on top of `base` when editing.
    pub fn build(
        &self,
        base: Option<&Filament>,
    ) -> Result<(Filament, u32), (FilamentInput, String)> {
        let material = Material::parse(&self.material)
            .ok_or_else(|| (FilamentInput::Material, t("filament-error-material")))?;
        let mut f = base
            .cloned()
            .unwrap_or_else(|| Filament::new(material.clone()));
        f.material = material;
        f.brand = self.brand.trim().to_owned();
        f.name = self.name.trim().to_owned();
        if f.brand.is_empty() && f.name.is_empty() {
            return Err((FilamentInput::Name, t("filament-error-name")));
        }
        f.color = if self.color.trim().is_empty() {
            None
        } else {
            Some(
                parse_color(&self.color)
                    .ok_or_else(|| (FilamentInput::Color, t("filament-error-color")))?,
            )
        };
        f.net_g = parse_grams(&self.net)
            .filter(|g| *g > 0)
            .ok_or_else(|| (FilamentInput::Net, t("filament-error-grams")))?;
        f.tare_g =
            opt_grams(&self.tare).map_err(|()| (FilamentInput::Tare, t("filament-error-grams")))?;
        f.rule = match self.rule {
            RuleKind::Off => None,
            RuleKind::Grams => Some(StockRule::Grams(
                parse_grams(&self.rule_value)
                    .filter(|g| *g > 0)
                    .ok_or_else(|| (FilamentInput::RuleValue, t("filament-error-grams")))?,
            )),
            RuleKind::Spares => Some(StockRule::Spares(
                self.rule_value
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=50).contains(n))
                    .ok_or_else(|| (FilamentInput::RuleValue, t("filament-error-count")))?,
            )),
        };
        f.notes = self.notes.trim().to_owned();
        let spools = if self.id.is_none() {
            if self.spools.trim().is_empty() {
                0
            } else {
                self.spools
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n <= 50)
                    .ok_or_else(|| (FilamentInput::Spools, t("filament-error-count")))?
            }
        } else {
            0
        };
        Ok((f, spools))
    }
}

impl SpoolForm {
    pub fn edit(s: &Spool) -> SpoolForm {
        SpoolForm {
            spool: s.clone(),
            location: s.location.clone(),
            net: s.net_g.to_string(),
            tare: s.tare_g.map(|t| t.to_string()).unwrap_or_default(),
            error: None,
        }
    }

    pub fn set(&mut self, field: FilamentInput, v: String) {
        match field {
            FilamentInput::Location => self.location = v,
            FilamentInput::Net => self.net = v,
            FilamentInput::Tare => self.tare = v,
            _ => return,
        }
        self.error = None;
    }

    pub fn build(&self) -> Result<Spool, (FilamentInput, String)> {
        let mut s = self.spool.clone();
        s.location = self.location.trim().to_owned();
        s.net_g = parse_grams(&self.net)
            .filter(|g| *g > 0)
            .ok_or_else(|| (FilamentInput::Net, t("filament-error-grams")))?;
        s.tare_g =
            opt_grams(&self.tare).map_err(|()| (FilamentInput::Tare, t("filament-error-grams")))?;
        Ok(s)
    }
}

fn arc<T>(r: Result<T, CoreError>) -> Result<T, Arc<CoreError>> {
    r.map_err(Arc::new)
}

impl App {
    pub fn open_filament(&mut self) -> Task<Message> {
        self.screen = Screen::Filament;
        self.on_filament(Fx::Load)
    }

    pub fn load_filament(&self) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(async move { arc(engine.filaments().await) }, |r| {
            Message::Filament(Fx::Loaded(r))
        })
    }

    fn filament_job<F>(&mut self, job: F) -> Task<Message>
    where
        F: Future<Output = Result<(), CoreError>> + Send + 'static,
    {
        Task::perform(async move { arc(job.await) }, |r| {
            Message::Filament(Fx::Done(r))
        })
    }

    pub fn on_filament(&mut self, msg: Fx) -> Task<Message> {
        let ui = &mut self.filament;
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        match msg {
            Fx::Load => return self.load_filament(),
            Fx::Loaded(r) => match r {
                Ok(d) => {
                    // Spools whose weight changed wind to it on screen.
                    if ui.loaded {
                        let now = std::time::Instant::now();
                        for s in d.iter().flat_map(|f| f.spools.iter()) {
                            if let Some((_, was)) = ui.spool(s.spool.id)
                                && was.remaining_g != s.remaining_g
                            {
                                self.motion.value_changed(
                                    crate::motion::value_key("spool", s.spool.id),
                                    f64::from(was.remaining_g),
                                    now,
                                );
                            }
                        }
                    }
                    ui.drawer = d;
                    ui.loaded = true;
                    if ui.selected.is_some_and(|s| ui.spool(s).is_none()) {
                        ui.selected = None;
                    }
                }
                Err(e) => ui.error = Some(crate::app::error_text(&e)),
            },
            Fx::Search(q) => ui.query = q,
            Fx::ClearSearch => {
                ui.query.clear();
                ui.material = None;
            }
            Fx::Material(m) => ui.material = m,
            Fx::Select(s) => {
                ui.selected = if ui.selected == Some(s) {
                    None
                } else {
                    Some(s)
                };
                if !matches!(ui.panel, Some(Panel::Filament(_))) {
                    ui.panel = None;
                }
            }
            Fx::ShowUsedUp(v) => ui.show_used_up = v,
            Fx::Weigh(s) => {
                let scale = ui.spool(s).is_some_and(|(_, v)| v.spool.tare_g.is_some());
                ui.selected = Some(s);
                ui.panel = Some(Panel::Weigh(WeighForm {
                    spool: s,
                    input: String::new(),
                    scale,
                    error: None,
                }));
                return operation::focus(panel_input_id());
            }
            Fx::WeighInput(v) => {
                if let Some(Panel::Weigh(w)) = &mut ui.panel {
                    w.input = v;
                    w.error = None;
                }
            }
            Fx::WeighScale(v) => {
                if let Some(Panel::Weigh(w)) = &mut ui.panel {
                    w.scale = v;
                    w.error = None;
                }
            }
            Fx::Dried(s) => {
                let at = crate::format::now_ms();
                return self.filament_job(async move { engine.mark_dried(s, at).await });
            }
            Fx::Adjust(s) => {
                ui.selected = Some(s);
                ui.panel = Some(Panel::Adjust(AdjustForm {
                    spool: s,
                    grams: String::new(),
                    note: String::new(),
                    error: None,
                }));
                return operation::focus(panel_input_id());
            }
            Fx::AdjustGrams(v) => {
                if let Some(Panel::Adjust(a)) = &mut ui.panel {
                    a.grams = v;
                    a.error = None;
                }
            }
            Fx::AdjustNote(v) => {
                if let Some(Panel::Adjust(a)) = &mut ui.panel {
                    a.note = v;
                }
            }
            Fx::UsedUp(s, v) => {
                ui.panel = None;
                return self.filament_job(async move { engine.set_used_up(s, v).await });
            }
            Fx::History(s) => {
                ui.selected = Some(s);
                return Task::perform(
                    async move { arc(engine.spool_history(s).await) },
                    move |r| Message::Filament(Fx::HistoryLoaded(s, r)),
                );
            }
            Fx::HistoryLoaded(s, r) => match r {
                Ok(h) => ui.panel = Some(Panel::History(s, h)),
                Err(e) => ui.error = Some(crate::app::error_text(&e)),
            },
            Fx::EditSpool(s) => {
                if let Some((_, v)) = ui.spool(s) {
                    ui.panel = Some(Panel::Spool(SpoolForm::edit(&v.spool)));
                    ui.selected = Some(s);
                    return operation::focus(panel_input_id());
                }
            }
            Fx::AddSpool(f) => {
                return Task::perform(
                    async move { arc(engine.add_spools(f, 1).await.map(|_| ())) },
                    |r| Message::Filament(Fx::Done(r)),
                );
            }
            Fx::AskDelete(target) => ui.panel = Some(Panel::ConfirmDelete(target)),
            Fx::DeleteEvent(id) => {
                return self.filament_job(async move { engine.delete_spool_event(id).await });
            }
            Fx::Confirm => {
                let Some(Panel::ConfirmDelete(target)) = ui.panel.take() else {
                    return Task::none();
                };
                return self.filament_job(async move {
                    match target {
                        Target::Spool(s) => engine.delete_spool(s).await,
                        Target::Filament(f) => engine.delete_filament(f).await,
                    }
                });
            }
            Fx::NewFilament => {
                ui.panel = Some(Panel::Filament(FilamentForm::new()));
                return operation::focus(panel_input_id());
            }
            Fx::EditFilament(id) => {
                if let Some(f) = ui.drawer.iter().find(|f| f.filament.id == id) {
                    ui.panel = Some(Panel::Filament(FilamentForm::edit(&f.filament)));
                }
            }
            Fx::Input(field, v) => match &mut ui.panel {
                Some(Panel::Filament(f)) => f.set(field, v),
                Some(Panel::Spool(s)) => s.set(field, v),
                _ => {}
            },
            Fx::Rule(k) => {
                if let Some(Panel::Filament(f)) = &mut ui.panel {
                    f.rule = k;
                    f.error = None;
                }
            }
            Fx::Cancel => ui.panel = None,
            Fx::Save => return self.save_filament_panel(engine),
            Fx::Done(r) => {
                match r {
                    Ok(()) => {
                        ui.error = None;
                        if let Some(Panel::History(s, _)) = &ui.panel {
                            let s = *s;
                            return Task::batch([
                                self.load_filament(),
                                self.on_filament(Fx::History(s)),
                            ]);
                        } else if !matches!(ui.panel, Some(Panel::ConfirmDelete(_))) {
                            ui.panel = None;
                        }
                    }
                    Err(e) => {
                        ui.error = Some(match &*e {
                            CoreError::SpoolInUse => t("filament-error-in-use"),
                            e => crate::app::error_text(e),
                        });
                    }
                }
                return self.load_filament();
            }
        }
        Task::none()
    }

    fn save_filament_panel(&mut self, engine: printdex_core::Engine) -> Task<Message> {
        let ui = &mut self.filament;
        match &mut ui.panel {
            Some(Panel::Weigh(w)) => {
                let tare = ui
                    .drawer
                    .iter()
                    .flat_map(|f| f.spools.iter())
                    .find(|s| s.spool.id == w.spool)
                    .and_then(|s| s.spool.tare_g);
                match parse_weigh(&w.input, w.scale, tare) {
                    Ok(g) => {
                        let s = w.spool;
                        let at = crate::format::now_ms();
                        self.filament_job(async move { engine.weigh_in(s, g, at).await })
                    }
                    Err(e) => {
                        w.error = Some(e);
                        Task::none()
                    }
                }
            }
            Some(Panel::Adjust(a)) => {
                let text = a.grams.trim();
                let (neg, digits) = match text.strip_prefix('-') {
                    Some(r) => (true, r),
                    None => (false, text.trim_start_matches('+')),
                };
                match parse_grams(digits).filter(|g| *g > 0) {
                    Some(g) => {
                        let g = i32::try_from(g).unwrap_or(i32::MAX);
                        let grams = if neg { -g } else { g };
                        let (s, note) = (a.spool, a.note.trim().to_owned());
                        let at = crate::format::now_ms();
                        self.filament_job(
                            async move { engine.adjust_spool(s, grams, &note, at).await },
                        )
                    }
                    None => {
                        a.error = Some(t("filament-error-grams"));
                        Task::none()
                    }
                }
            }
            Some(Panel::Spool(form)) => match form.build() {
                Ok(s) => self.filament_job(async move { engine.save_spool(&s).await }),
                Err(e) => {
                    form.error = Some(e);
                    Task::none()
                }
            },
            Some(Panel::Filament(form)) => {
                let base = form
                    .id
                    .and_then(|id| ui.drawer.iter().find(|f| f.filament.id == id))
                    .map(|f| &f.filament);
                match form.build(base) {
                    Ok((f, spools)) => self.filament_job(async move {
                        let id = engine.save_filament(&f).await?;
                        if spools > 0 {
                            engine.add_spools(id, spools).await?;
                        }
                        Ok(())
                    }),
                    Err(e) => {
                        form.error = Some(e);
                        Task::none()
                    }
                }
            }
            Some(Panel::ConfirmDelete(_)) => self.on_filament(Fx::Confirm),
            Some(Panel::History(..)) | None => Task::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weigh_parse_scale_minus_tare() {
        assert_eq!(parse_weigh("1,182 g", true, Some(182)), Ok(1000));
        assert!(parse_weigh("100", true, Some(182)).is_err());
        assert!(parse_weigh("900", true, None).is_err());
    }

    #[test]
    fn weigh_parse_remaining() {
        assert_eq!(parse_weigh("640", false, None), Ok(640));
        assert_eq!(parse_weigh(" 640g ", false, Some(200)), Ok(640));
        assert!(parse_weigh("abc", false, None).is_err());
        assert!(parse_weigh("9999999", false, None).is_err());
    }

    fn view(material: Material, brand: &str, name: &str, numbers: &[u32]) -> FilamentView {
        let mut f = Filament::new(material);
        f.brand = brand.into();
        f.name = name.into();
        let spools = numbers
            .iter()
            .map(|n| SpoolView {
                spool: Spool {
                    id: SpoolId::new(),
                    filament: f.id,
                    number: *n,
                    net_g: 1000,
                    tare_g: None,
                    location: if *n == 9 {
                        "AMS 2".into()
                    } else {
                        String::new()
                    },
                    added_at: 0,
                    opened: false,
                    last_dried: None,
                    used_up_at: None,
                    updated_at: 0,
                },
                remaining_g: 1000,
            })
            .collect();
        FilamentView::build(f, spools)
    }

    fn ui() -> FilamentUi {
        FilamentUi {
            drawer: vec![
                view(Material::Petg, "Prusament", "Galaxy Black", &[12, 15]),
                view(Material::Pla, "Bambu", "Basic White", &[9]),
                view(Material::Tpu, "", "Red", &[3]),
            ],
            loaded: true,
            ..FilamentUi::default()
        }
    }

    #[test]
    fn groups_follow_menu_order() {
        let u = ui();
        let g: Vec<String> = u.shown().into_iter().map(|(m, _)| m).collect();
        assert_eq!(g, vec!["PLA", "PETG", "TPU"]);
    }

    #[test]
    fn filter_by_material() {
        let mut u = ui();
        u.material = Some("PETG".into());
        let g = u.shown();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].1[0].1.len(), 2);
    }

    #[test]
    fn search_matches_number_brand_name() {
        let mut u = ui();
        u.query = "#12".into();
        let g = u.shown();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].1[0].1.len(), 1);
        u.query = "galaxy".into();
        assert_eq!(u.shown()[0].1[0].1.len(), 2);
        u.query = "ams".into();
        assert_eq!(u.shown()[0].0, "PLA");
        u.query = "nothing".into();
        assert!(u.shown().is_empty());
    }

    #[test]
    fn filament_form_builds_rule_and_spools() {
        let mut f = FilamentForm::new();
        f.set(FilamentInput::Brand, "Prusament".into());
        f.set(FilamentInput::Material, "petg".into());
        f.set(FilamentInput::Color, "#2a2a30".into());
        f.rule = RuleKind::Spares;
        f.set(FilamentInput::RuleValue, "1".into());
        f.set(FilamentInput::Spools, "2".into());
        let (fil, n) = f.build(None).unwrap();
        assert_eq!(fil.material, Material::Petg);
        assert_eq!(fil.color, Some([0x2a, 0x2a, 0x30]));
        assert_eq!(fil.rule, Some(StockRule::Spares(1)));
        assert_eq!(n, 2);
        f.set(FilamentInput::Color, "teal".into());
        assert_eq!(f.build(None).unwrap_err().0, FilamentInput::Color);
    }

    #[test]
    fn filament_form_needs_a_name() {
        let f = FilamentForm::new();
        assert_eq!(f.build(None).unwrap_err().0, FilamentInput::Name);
    }
}
