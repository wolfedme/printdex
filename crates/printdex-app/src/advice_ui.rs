//! The advice panels: "Suggest settings" on the recipe card (AI print
//! advice spec, moment 1).

use printdex_core::advice::{AdviceError, AiConfig, Answer, FIELDS};
use printdex_core::{PrintSettings, Recipe};

/// One advice panel's state.
#[derive(Clone, Debug)]
pub enum AdviceState {
    Asking(tokio_util::sync::CancellationToken),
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
        Some(AdviceState::Asking(_)) => return SuggestView::Asking,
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
    if is_set(to, field) || !is_set(from, field) {
        return false;
    }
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
    true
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
    let mut r = current.cloned().unwrap_or_default();
    let mut changed = false;
    for (f, on) in answer.fields.iter().zip(ticked) {
        if *on {
            changed |= fill(&mut r.settings, &f.settings, f.field);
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

/// The model name an answer or a busy line names.
pub fn model_label(cfg: &AiConfig) -> String {
    match cfg {
        AiConfig::Off => String::new(),
        AiConfig::Local { model, .. } | AiConfig::Claude { model } => model.clone(),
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
        let asking = AdviceState::Asking(Default::default());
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
