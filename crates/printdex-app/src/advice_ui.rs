//! The advice panels: "Suggest settings" on the recipe card (AI print
//! advice spec, moment 1).

use printdex_core::advice::{AdviceError, AiConfig, Answer, FIELDS};
use printdex_core::{PrintSettings, Recipe};

/// One advice panel's state.
#[derive(Clone, Debug)]
pub enum AdviceState {
    /// A question in flight; `req` tells its answer from an older one.
    Asking {
        req: u64,
        token: tokio_util::sync::CancellationToken,
    },
    Answered {
        advice: printdex_core::Advice,
        /// Ticks per suggested field, in order.
        ticked: Vec<bool>,
    },
    Failed(AdviceError),
}

/// What the recipe card's suggest area shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestView {
    /// Every setting is filled: nothing to suggest.
    Hidden,
    /// AI is off: a hint that links to Settings › AI.
    SetUp,
    /// The "Suggest settings" button.
    Ready,
    Asking,
    Answered,
    Failed,
}

/// What the suggest area shows for a recipe, given the AI setup and the
/// panel's state.
pub fn suggest_view(
    cfg: &AiConfig,
    recipe: Option<&Recipe>,
    state: Option<&AdviceState>,
) -> SuggestView {
    match state {
        Some(AdviceState::Asking { .. }) => return SuggestView::Asking,
        Some(AdviceState::Answered { .. }) => return SuggestView::Answered,
        Some(AdviceState::Failed(_)) => return SuggestView::Failed,
        None => {}
    }
    let empty = PrintSettings::default();
    let settings = recipe.map_or(&empty, |r| &r.settings);
    if FIELDS.iter().all(|f| is_set(settings, f)) {
        SuggestView::Hidden
    } else if matches!(cfg, AiConfig::Off) {
        SuggestView::SetUp
    } else {
        SuggestView::Ready
    }
}

/// Whether `s` sets the field named `field` (one of [`FIELDS`]).
pub fn is_set(s: &PrintSettings, field: &str) -> bool {
    let text = |v: &Option<String>| v.as_deref().is_some_and(|t| !t.trim().is_empty());
    match field {
        "material" => s.material.is_some(),
        "filament" => text(&s.filament),
        "nozzle_mm" => s.nozzle_mm.is_some(),
        "layer_mm" => s.layer_mm.is_some(),
        "infill_pct" => s.infill_pct.is_some(),
        "walls" => s.walls.is_some(),
        "supports" => s.supports.is_some(),
        "supports_where" => text(&s.supports_where),
        "adhesion" => s.adhesion.is_some(),
        "nozzle_temp" => s.nozzle_temp.is_some(),
        "bed_temp" => s.bed_temp.is_some(),
        "orientation" => text(&s.orientation),
        _ => true,
    }
}

/// Copies `field` from `from` into `to` where `to` doesn't set it yet;
/// whether it did.
fn fill(to: &mut PrintSettings, from: &PrintSettings, field: &str) -> bool {
    if is_set(to, field) {
        return false;
    }
    put(to, from, field)
}

/// Copies `field` from `from` into `to`, replacing what `to` has; whether
/// that changed anything.
fn put(to: &mut PrintSettings, from: &PrintSettings, field: &str) -> bool {
    if !is_set(from, field) {
        return false;
    }
    let before = to.clone();
    match field {
        "material" => to.material = from.material.clone(),
        "filament" => to.filament = from.filament.clone(),
        "nozzle_mm" => to.nozzle_mm = from.nozzle_mm,
        "layer_mm" => to.layer_mm = from.layer_mm,
        "infill_pct" => to.infill_pct = from.infill_pct,
        "walls" => to.walls = from.walls,
        "supports" => to.supports = from.supports,
        "supports_where" => to.supports_where = from.supports_where.clone(),
        "adhesion" => to.adhesion = from.adhesion,
        "nozzle_temp" => to.nozzle_temp = from.nozzle_temp,
        "bed_temp" => to.bed_temp = from.bed_temp,
        "orientation" => to.orientation = from.orientation.clone(),
        _ => return false,
    }
    *to != before
}

/// The recipe after "Use suggestions": the ticked fields go into
/// settings still empty in `current` (the recipe as it is now, not as it
/// was when the question was asked), and the notes are added. `None` when
/// nothing would change.
pub fn use_suggestions(
    current: Option<&Recipe>,
    answer: &Answer,
    ticked: &[bool],
) -> Option<Recipe> {
    apply(current, answer, ticked, fill)
}

/// The recipe with the ticked fields copied in by `copy` and the notes
/// added once; `None` when nothing changed or the result isn't valid.
fn apply(
    current: Option<&Recipe>,
    answer: &Answer,
    ticked: &[bool],
    copy: fn(&mut PrintSettings, &PrintSettings, &str) -> bool,
) -> Option<Recipe> {
    let mut r = current.cloned().unwrap_or_default();
    let mut changed = false;
    for (f, on) in answer.fields.iter().zip(ticked) {
        if *on {
            changed |= copy(&mut r.settings, &f.settings, f.field);
        }
    }
    for note in &answer.notes {
        let text = note.trim();
        if !text.is_empty() && !r.notes.iter().any(|n| n.text == text) {
            r.notes.push(printdex_core::RecipeNote {
                material: None,
                text: text.to_owned(),
            });
            changed = true;
        }
    }
    if !changed || r.validate().is_err() {
        return None;
    }
    r.from_attempt = None;
    Some(r)
}

impl crate::ai_ui::AiUi {
    /// Marks a question as asked; its request number and cancel token, or
    /// `None` while one is already in flight for that panel.
    pub fn start_asking(
        &mut self,
        id: printdex_core::ModelId,
        key: printdex_core::advice::Moment,
    ) -> Option<(u64, tokio_util::sync::CancellationToken)> {
        if matches!(
            self.advice.get(&(id, key)),
            Some(AdviceState::Asking { .. })
        ) {
            return None;
        }
        self.next_req += 1;
        let token = tokio_util::sync::CancellationToken::new();
        let req = self.next_req;
        self.advice.insert(
            (id, key),
            AdviceState::Asking {
                req,
                token: token.clone(),
            },
        );
        Some((req, token))
    }

    /// Cancel: stops the call and closes the panel.
    pub fn cancel(&mut self, id: printdex_core::ModelId, key: printdex_core::advice::Moment) {
        if let Some(AdviceState::Asking { token, .. }) = self.advice.remove(&(id, key)) {
            token.cancel();
        }
    }

    /// An answer to request `req`; dropped unless that request is still
    /// the one asking (it was cancelled, or asked again meanwhile).
    pub fn answered(
        &mut self,
        id: printdex_core::ModelId,
        key: printdex_core::advice::Moment,
        req: u64,
        r: Result<printdex_core::Advice, AdviceError>,
    ) {
        if !matches!(self.advice.get(&(id, key)), Some(AdviceState::Asking { req: r0, .. }) if *r0 == req)
        {
            return;
        }
        let state = match r {
            Ok(advice) => {
                self.last_sent = Some(advice.sent.clone());
                let ticked = vec![true; advice.answer.fields.len()];
                AdviceState::Answered { advice, ticked }
            }
            Err(AdviceError::Cancelled) => {
                self.advice.remove(&(id, key));
                return;
            }
            Err(e) => AdviceState::Failed(e),
        };
        self.advice.insert((id, key), state);
    }
}

/// Whether an attempt with this result offers "What should I change?".
pub fn can_ask_after(result: printdex_core::AttemptResult) -> bool {
    use printdex_core::AttemptResult::{Failed, Partial};
    matches!(result, Failed | Partial)
}

/// The recipe after "Try these next": the ticked fields replace the
/// recipe's values (whole model), everything else is kept, and the notes
/// are added once. `None` when nothing would change or it wouldn't be
/// valid.
pub fn try_these_next(
    current: Option<&Recipe>,
    answer: &Answer,
    ticked: &[bool],
) -> Option<Recipe> {
    apply(current, answer, ticked, put)
}

/// One line of the Model check panel.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckRow {
    pub part: String,
    pub text: String,
    /// A turn "Show" can preview.
    pub turn: Option<printdex_core::advice::Turn>,
    /// The AI's advice for this part (first row of a part only).
    pub advice: Vec<String>,
}

/// The Model check rows for `findings`, with the AI's per-part advice
/// when it was asked.
pub fn check_rows(
    findings: &[printdex_core::advice::Finding],
    answer: Option<&Answer>,
) -> Vec<CheckRow> {
    let mut seen: Vec<&str> = Vec::new();
    findings
        .iter()
        .map(|f| {
            let first = !seen.contains(&f.part.as_str());
            if first {
                seen.push(&f.part);
            }
            let advice = match (first, answer) {
                (true, Some(a)) => a
                    .advice_for(&f.part)
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
                _ => Vec::new(),
            };
            let turn = match &f.kind {
                printdex_core::advice::FindingKind::BetterOrientation { turn, .. } => Some(*turn),
                _ => None,
            };
            CheckRow {
                part: f.part.clone(),
                text: finding_text(&f.kind),
                turn,
                advice,
            }
        })
        .collect()
}

/// A finding in plain words.
fn finding_text(k: &printdex_core::advice::FindingKind) -> String {
    use crate::i18n::{Arg, t, t_args};
    use printdex_core::advice::FindingKind as K;
    let pct = |v: f32| Arg::str(format!("{:.0}", (v * 100.0).clamp(0.0, 100.0)));
    match k {
        K::NeedsSupports { share } => t_args("check-supports", &[("pct", pct(*share))]),
        K::SmallContact => t("check-contact"),
        K::TallNarrow { ratio } => {
            t_args("check-tall", &[("ratio", Arg::str(format!("{ratio:.0}")))])
        }
        K::BetterOrientation { turn, share } => t_args(
            "check-turn",
            &[("turn", Arg::str(turn_text(*turn))), ("pct", pct(*share))],
        ),
        K::TooBig {
            printers,
            scale_pct: Some(s),
        } => t_args(
            "check-too-big-scale",
            &[
                ("printers", Arg::str(printers.join(", "))),
                ("pct", Arg::str(s.to_string())),
            ],
        ),
        K::TooBig {
            printers,
            scale_pct: None,
        } => t_args(
            "check-too-big-split",
            &[("printers", Arg::str(printers.join(", ")))],
        ),
        K::NotMeasured => t("check-not-measured"),
    }
}

/// "90° around X".
pub fn turn_text(turn: printdex_core::advice::Turn) -> String {
    use printdex_core::advice::Axis;
    let axis = match turn.axis {
        Axis::X => "X",
        Axis::Y => "Y",
        Axis::Z => "Z",
    };
    crate::i18n::t_args(
        "check-turn-name",
        &[
            ("deg", crate::i18n::Arg::str(turn.degrees.to_string())),
            ("axis", crate::i18n::Arg::str(axis)),
        ],
    )
}

/// The name the Model check matches the part in the 3D view by, or `None`
/// when no part is shown or another part has the same file name (then a
/// finding can't be told apart, so Show is hidden).
pub fn shown_part_name(
    parts: &[(printdex_core::PartId, &str)],
    shown: Option<printdex_core::PartId>,
) -> Option<String> {
    use printdex_core::advice::context::last_component;
    let shown = shown?;
    let name = last_component(parts.iter().find(|(id, _)| *id == shown)?.1);
    let same = parts
        .iter()
        .filter(|(_, rel)| last_component(rel) == name)
        .count();
    (same == 1).then(|| name.to_owned())
}

impl crate::ai_ui::AiUi {
    /// Forgets the Model check of `models` (their parts were measured or
    /// scanned again), so the panel offers a fresh check.
    pub fn forget_checks(&mut self, models: &[printdex_core::ModelId]) {
        for m in models {
            self.checks.remove(m);
        }
    }
}

/// Whether the Model check offers Explain.
pub fn explain_shown(cfg: &AiConfig) -> bool {
    !matches!(cfg, AiConfig::Off)
}

/// The model name an answer or a busy line names.
pub fn model_label(cfg: &AiConfig) -> String {
    match cfg {
        AiConfig::Off => String::new(),
        AiConfig::Local { model, .. }
        | AiConfig::Claude { model }
        | AiConfig::Online { model, .. } => model.clone(),
        AiConfig::ChatGpt { model, .. } if model.is_empty() => "ChatGPT".to_owned(),
        AiConfig::ChatGpt { model, .. } => model.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use printdex_core::advice::SuggestedField;

    fn field(name: &'static str, s: PrintSettings) -> SuggestedField {
        SuggestedField {
            field: name,
            settings: s,
            reason: format!("why {name}"),
        }
    }

    fn answer() -> Answer {
        Answer {
            summary: "PLA, standard".into(),
            fields: vec![
                field(
                    "layer_mm",
                    PrintSettings {
                        layer_mm: Some(0.2),
                        ..Default::default()
                    },
                ),
                field(
                    "walls",
                    PrintSettings {
                        walls: Some(3),
                        ..Default::default()
                    },
                ),
            ],
            notes: vec!["Brim helps the thin base".into()],
            findings: Vec::new(),
        }
    }

    fn recipe(s: PrintSettings) -> Recipe {
        Recipe {
            settings: s,
            ..Default::default()
        }
    }

    #[test]
    fn use_fills_only_empty_fields() {
        let current = recipe(PrintSettings {
            layer_mm: Some(0.16),
            ..Default::default()
        });
        let r = use_suggestions(Some(&current), &answer(), &[true, true]).expect("changed");
        assert_eq!(r.settings.layer_mm, Some(0.16));
        assert_eq!(r.settings.walls, Some(3));
        assert_eq!(r.notes.len(), 1);
        assert_eq!(r.notes[0].text, "Brim helps the thin base");
    }

    #[test]
    fn unticked_field_not_used() {
        let r = use_suggestions(None, &answer(), &[true, false]).expect("changed");
        assert_eq!(r.settings.layer_mm, Some(0.2));
        assert_eq!(r.settings.walls, None);
    }

    #[test]
    fn edited_while_waiting_keeps_user_value() {
        // Asked with an empty recipe; the user typed walls 2 meanwhile.
        let current = recipe(PrintSettings {
            walls: Some(2),
            ..Default::default()
        });
        let r = use_suggestions(Some(&current), &answer(), &[true, true]).expect("changed");
        assert_eq!(r.settings.walls, Some(2));
        assert_eq!(r.settings.layer_mm, Some(0.2));
    }

    #[test]
    fn nothing_new_is_none() {
        let mut a = answer();
        a.notes.clear();
        assert_eq!(use_suggestions(None, &a, &[false, false]), None);
        // A note already in the recipe isn't added twice.
        let mut current = recipe(PrintSettings::default());
        current.notes.push(printdex_core::RecipeNote {
            material: None,
            text: "Brim helps the thin base".into(),
        });
        let b = Answer {
            fields: Vec::new(),
            ..answer()
        };
        assert_eq!(use_suggestions(Some(&current), &b, &[]), None);
    }

    #[test]
    fn late_cancel_keeps_the_new_question() {
        // Suggest, Cancel, Suggest again: the first call's late
        // "Cancelled" must not close the second one.
        let mut ui = crate::ai_ui::AiUi::default();
        let id = printdex_core::ModelId::new();
        let key = printdex_core::advice::Moment::StartingSettings;
        let first = ui.start_asking(id, key).expect("asks");
        ui.cancel(id, key);
        let second = ui.start_asking(id, key).expect("asks again");
        assert_ne!(first.0, second.0);
        ui.answered(id, key, first.0, Err(AdviceError::Cancelled));
        assert!(matches!(
            ui.advice.get(&(id, key)),
            Some(AdviceState::Asking { .. })
        ));
        ui.answered(id, key, second.0, Err(AdviceError::RateLimited));
        assert!(matches!(
            ui.advice.get(&(id, key)),
            Some(AdviceState::Failed(_))
        ));
    }

    #[test]
    fn try_these_next_replaces_ticked_fields_only() {
        let current = recipe(PrintSettings {
            layer_mm: Some(0.28),
            walls: Some(2),
            infill_pct: Some(20),
            ..Default::default()
        });
        // Layer ticked, walls unticked.
        let r = try_these_next(Some(&current), &answer(), &[true, false]).expect("changed");
        assert_eq!(r.settings.layer_mm, Some(0.2));
        assert_eq!(r.settings.walls, Some(2));
        assert_eq!(r.settings.infill_pct, Some(20));
        assert_eq!(r.notes.len(), 1);
        assert_eq!(try_these_next(Some(&r), &answer(), &[true, false]), None);
    }

    #[test]
    fn button_only_on_failed_or_partial() {
        use printdex_core::AttemptResult::{Failed, Partial, Success};
        assert!(can_ask_after(Failed));
        assert!(can_ask_after(Partial));
        assert!(!can_ask_after(Success));
    }

    #[test]
    fn panel_lists_local_findings_without_ai() {
        use printdex_core::advice::{Axis, Finding, FindingKind, Turn};
        let x90 = Turn {
            axis: Axis::X,
            degrees: 90,
        };
        let findings = vec![
            Finding {
                part: "hull.stl".into(),
                kind: FindingKind::NeedsSupports { share: 0.22 },
            },
            Finding {
                part: "hull.stl".into(),
                kind: FindingKind::BetterOrientation {
                    turn: x90,
                    share: 0.04,
                },
            },
            Finding {
                part: "hull.stl".into(),
                kind: FindingKind::TooBig {
                    printers: vec!["MK4".into()],
                    scale_pct: Some(72),
                },
            },
            Finding {
                part: "lid.stl".into(),
                kind: FindingKind::NotMeasured,
            },
        ];
        let rows = check_rows(&findings, None);
        assert_eq!(rows.len(), 4);
        assert!(rows[0].text.contains("22"), "{}", rows[0].text);
        assert_eq!(rows[1].turn, Some(x90));
        assert!(rows[1].text.contains('4'), "{}", rows[1].text);
        assert!(
            rows[2].text.contains("MK4") && rows[2].text.contains("72"),
            "{}",
            rows[2].text
        );
        assert_eq!(rows[3].part, "lid.stl");
        assert!(rows.iter().all(|r| r.advice.is_empty()));
        // With an answer, advice lands on the part's first row.
        let a = Answer {
            findings: vec![("hull.stl".into(), "Print it on its back.".into())],
            ..Answer::default()
        };
        let rows = check_rows(&findings, Some(&a));
        assert_eq!(rows[0].advice, vec!["Print it on its back.".to_owned()]);
        assert!(rows[1].advice.is_empty());
    }

    #[test]
    fn show_hidden_when_file_names_repeat() {
        use printdex_core::PartId;
        let a = PartId(printdex_core::ids::Uuid::from_bytes([1; 16]));
        let b = PartId(printdex_core::ids::Uuid::from_bytes([2; 16]));
        let c = PartId(printdex_core::ids::Uuid::from_bytes([3; 16]));
        let parts = [
            (a, "left/hull.stl"),
            (b, "right/hull.stl"),
            (c, "parts/lid.stl"),
        ];
        assert_eq!(shown_part_name(&parts, Some(c)), Some("lid.stl".to_owned()));
        assert_eq!(
            shown_part_name(&parts, Some(a)),
            None,
            "two hull.stl: ambiguous"
        );
        assert_eq!(shown_part_name(&parts, None), None);
    }

    #[test]
    fn rescan_forgets_model_check() {
        use crate::ai_ui::CheckState;
        let mut ai = crate::ai_ui::AiUi::default();
        let (m1, m2) = (printdex_core::ModelId::new(), printdex_core::ModelId::new());
        ai.checks.insert(m1, CheckState::Done(Vec::new()));
        ai.checks.insert(m2, CheckState::Done(Vec::new()));
        ai.forget_checks(&[m1]);
        assert!(!ai.checks.contains_key(&m1));
        assert!(ai.checks.contains_key(&m2));
    }

    #[test]
    fn explain_hidden_when_off() {
        assert!(!explain_shown(&AiConfig::Off));
        assert!(explain_shown(&AiConfig::Claude {
            model: "claude-opus-5-5".into()
        }));
    }

    #[test]
    fn off_shows_setup_hint() {
        assert_eq!(suggest_view(&AiConfig::Off, None, None), SuggestView::SetUp);
    }

    #[test]
    fn suggest_view_states() {
        let claude = AiConfig::Claude {
            model: "claude-opus-5-5".into(),
        };
        assert_eq!(suggest_view(&claude, None, None), SuggestView::Ready);
        let full = recipe(PrintSettings {
            material: Some(printdex_core::Material::Pla),
            filament: Some("x".into()),
            nozzle_mm: Some(0.4),
            layer_mm: Some(0.2),
            infill_pct: Some(15),
            walls: Some(2),
            supports: Some(printdex_core::Supports::None),
            supports_where: Some("-".into()),
            adhesion: Some(printdex_core::Adhesion::None),
            nozzle_temp: Some(210),
            bed_temp: Some(60),
            orientation: Some("flat".into()),
            ..Default::default()
        });
        assert_eq!(
            suggest_view(&claude, Some(&full), None),
            SuggestView::Hidden
        );
        assert_eq!(
            suggest_view(&AiConfig::Off, Some(&full), None),
            SuggestView::Hidden
        );
        let asking = AdviceState::Asking {
            req: 1,
            token: Default::default(),
        };
        assert_eq!(
            suggest_view(&claude, None, Some(&asking)),
            SuggestView::Asking
        );
        let failed = AdviceState::Failed(AdviceError::RateLimited);
        assert_eq!(
            suggest_view(&claude, None, Some(&failed)),
            SuggestView::Failed
        );
    }
}
