//! Engine commands for AI print advice (spec 2026-12-20).

use crate::advice::{PartFacts, facts_of};
use crate::engine::Engine;
use crate::error::Result;
use crate::ids::{ModelId, PartId};
use crate::walk::PrintableFormat;

/// Most triangles kept when a part too large to load whole is reduced.
const REDUCE_TO: usize = 400_000;

fn format_of(s: &str) -> PrintableFormat {
    match s {
        "3mf" => PrintableFormat::ThreeMf,
        "obj" => PrintableFormat::Obj,
        _ => PrintableFormat::Stl,
    }
}

impl Engine {
    /// Facts per present part, by path; `None` for a part that can't be
    /// read now. Cached by file content, so each file is measured once.
    pub async fn model_facts(&self, id: ModelId) -> Result<Vec<(PartId, Option<PartFacts>)>> {
        let parts = self.db.facts_parts(id).await?;
        let mut out = Vec::with_capacity(parts.len());
        for p in parts {
            if let Some(fp) = p.fp_hash
                && let Some(f) = self.db.cached_facts(p.size, fp).await?
            {
                out.push((p.id, Some(f)));
                continue;
            }
            let path = self.db.library(p.library_id).await?.path.join(&p.rel_path);
            let format = format_of(&p.format);
            let facts = tokio::task::spawn_blocking(move || {
                let (mesh, _, _) = crate::thumbs::load_or_reduce(
                    &path,
                    format,
                    printdex_mesh::Limits::default(),
                    REDUCE_TO,
                )
                .ok()?;
                facts_of(&mesh)
            })
            .await
            .ok()
            .flatten();
            if let (Some(f), Some(fp)) = (&facts, p.fp_hash) {
                self.db.put_facts(p.size, fp, f).await?;
            }
            out.push((p.id, facts));
        }
        Ok(out)
    }
}

impl Engine {
    /// What one advice request sends for `id` at `moment` (spec "Context
    /// sent to the AI"): names, numbers and the user's own text only.
    pub async fn advice_context(
        &self,
        id: ModelId,
        moment: crate::advice::Moment,
    ) -> Result<crate::advice::AdviceContext> {
        use crate::advice::{
            AdviceContext, AttemptContext, Moment, PartContext, PrinterContext, findings,
            last_component,
        };
        let detail = self
            .model(id)
            .await?
            .ok_or(crate::error::CoreError::ModelNotFound)?;
        let data = self.model_data(id).await?.unwrap_or_default();
        let facts = self.model_facts(id).await?;
        let printers: Vec<PrinterContext> = self
            .maintenance()
            .await?
            .printers
            .into_iter()
            .map(|p| PrinterContext {
                name: p.printer.name,
                model: p.printer.model,
                build_volume_mm: p.printer.build_volume.map(|v| v.0),
            })
            .collect();
        let parts: Vec<PartContext> = detail
            .parts
            .iter()
            .filter(|p| facts.iter().any(|(id, _)| *id == p.id))
            .map(|p| PartContext {
                name: last_component(&p.rel_path).to_owned(),
                facts: facts
                    .iter()
                    .find(|(id, _)| *id == p.id)
                    .and_then(|(_, f)| *f),
            })
            .collect();
        let named: Vec<(String, Option<crate::advice::PartFacts>)> =
            parts.iter().map(|p| (p.name.clone(), p.facts)).collect();
        let volumes: Vec<(String, Option<crate::fit::Volume>)> = printers
            .iter()
            .map(|p| (p.name.clone(), p.build_volume_mm.map(crate::fit::Volume)))
            .collect();
        let recipe = data.recipe.clone().unwrap_or_default();
        let material = recipe
            .settings
            .material
            .clone()
            .or_else(|| {
                data.attempts
                    .iter()
                    .find_map(|a| a.settings.material.clone())
            })
            .or_else(|| detail.parts.iter().find_map(|p| p.material.clone()));
        let attempt = match moment {
            Moment::AfterFailure(aid) => {
                data.attempts
                    .iter()
                    .find(|a| a.id == aid)
                    .map(|a| AttemptContext {
                        result: a.result.as_str().to_owned(),
                        settings: a.settings.clone(),
                        notes: a.notes.clone(),
                        parts: a
                            .parts
                            .iter()
                            .map(|p| last_component(p).to_owned())
                            .collect(),
                        duration_min: a.duration_min,
                    })
            }
            _ => None,
        };
        let fit = detail
            .parts
            .iter()
            .filter_map(|p| p.fit)
            .fold([0.0_f64; 3], |m, f| {
                [
                    m[0].max(f64::from(f[0])),
                    m[1].max(f64::from(f[1])),
                    m[2].max(f64::from(f[2])),
                ]
            });
        let history = match &material {
            Some(m) => self.db.advice_history(&m.key(), fit, 5).await?,
            None => Vec::new(),
        };
        Ok(AdviceContext {
            moment: moment.key(),
            model: last_component(&detail.name).to_owned(),
            findings: findings(&named, &volumes),
            parts,
            material: material.map(|m| m.label().to_owned()),
            printers,
            filament: recipe.settings.filament.clone(),
            recipe_notes: recipe.notes.iter().map(|n| n.text.clone()).collect(),
            recipe: recipe.settings,
            attempt,
            history,
        })
    }
}

/// One advice answer, who gave it, and the request as sent (pictures left
/// out), for Settings › AI "What gets sent".
#[derive(Clone, Debug, PartialEq)]
pub struct Advice {
    pub answer: crate::advice::Answer,
    pub label: String,
    pub sent: String,
    /// Parts that couldn't be measured (file names), so the answer can say
    /// it rests on the rest of the model.
    pub unmeasured: Vec<String>,
}

impl Engine {
    /// The Model check's findings for model `id`: measured locally, no AI.
    pub async fn model_findings(&self, id: ModelId) -> Result<Vec<crate::advice::Finding>> {
        Ok(self
            .advice_context(id, crate::advice::Moment::ModelCheck)
            .await?
            .findings)
    }

    /// Keeps the API key for the service in `cfg` in the OS keychain
    /// (`None` forgets it). Each service has its own.
    pub fn set_ai_key(&self, cfg: &crate::advice::AiConfig, key: Option<&str>) {
        let Some(slot) = cfg.key_slot() else {
            return;
        };
        match key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => {
                self.secrets.set(slot, k, true);
            }
            None => self.secrets.delete(slot),
        }
    }

    /// Whether the service in `cfg` has a key saved.
    pub fn has_ai_key(&self, cfg: &crate::advice::AiConfig) -> bool {
        self.ai_key(cfg).is_some()
    }

    fn ai_key(&self, cfg: &crate::advice::AiConfig) -> Option<String> {
        self.secrets.get(cfg.key_slot()?)
    }

    /// The models to pick from in `cfg`, each with whether it reads
    /// pictures. Claude's is typed in, so it has no list.
    pub async fn ai_models(
        &self,
        cfg: &crate::advice::AiConfig,
    ) -> std::result::Result<Vec<(String, bool)>, crate::advice::AdviceError> {
        use crate::advice::{AiConfig, ollama, online::Online};
        match cfg {
            AiConfig::Off | AiConfig::Claude { .. } => Ok(Vec::new()),
            AiConfig::Local { url, .. } => ollama::ollama_models(url).await,
            AiConfig::ChatGpt { .. } => self.chatgpt.models(&self.secrets).await,
            AiConfig::Online {
                service,
                url,
                model,
                vision,
            } => {
                Online::new(*service, url, model, *vision, self.ai_key(cfg))
                    .models()
                    .await
            }
        }
    }

    /// Signs in with ChatGPT: `open` shows the sign-in page in the browser,
    /// then this waits for the answer. The account's email.
    pub async fn chatgpt_sign_in(
        &self,
        open: impl FnOnce(String) -> std::result::Result<(), String>,
        cancel: tokio_util::sync::CancellationToken,
    ) -> std::result::Result<String, crate::advice::AdviceError> {
        tokio::select! {
            () = cancel.cancelled() => Err(crate::advice::AdviceError::Cancelled),
            r = self.chatgpt.sign_in(&self.secrets, open) => r,
        }
    }

    /// The ChatGPT account known here, and whether it is signed in.
    pub fn chatgpt_account(&self) -> Option<(String, bool)> {
        crate::advice::chatgpt::account(&self.secrets)
    }

    /// Ends the ChatGPT sign-in here and at OpenAI. An error means it ended
    /// only here.
    pub async fn chatgpt_sign_out(&self) -> std::result::Result<(), crate::advice::AdviceError> {
        self.chatgpt.sign_out(&self.secrets).await
    }

    /// Forgets the known account, so the next sign-in can be another one.
    pub fn chatgpt_forget_account(&self) {
        crate::advice::chatgpt::forget_account(&self.secrets);
    }

    async fn provider(
        &self,
        cfg: &crate::advice::AiConfig,
    ) -> std::result::Result<Box<dyn crate::advice::AdviceProvider>, crate::advice::AdviceError>
    {
        use crate::advice::{
            AdviceError, AiConfig, Service, claude::Claude, ollama, online::Online,
        };
        match cfg {
            AiConfig::Off => Err(AdviceError::Off),
            AiConfig::Local { url, model } => {
                let vision = ollama::ollama_vision(url, model).await;
                Ok(Box::new(ollama::Ollama::new(url, model, vision)))
            }
            AiConfig::Claude { model } => {
                let key = self.ai_key(cfg).ok_or(AdviceError::NoKey)?;
                Ok(Box::new(Claude::new(&key, model)?))
            }
            AiConfig::ChatGpt { model, vision } => {
                // Signed in, but no model picked yet: the account's first.
                let (model, vision) = if model.is_empty() {
                    let models = self.chatgpt.models(&self.secrets).await?;
                    models.into_iter().next().ok_or(AdviceError::NoPlanUse)?
                } else {
                    (model.clone(), *vision)
                };
                Ok(Box::new(self.chatgpt.provider(
                    self.secrets.clone(),
                    model,
                    vision,
                )))
            }
            AiConfig::Online {
                service,
                url,
                model,
                vision,
            } => {
                let key = self.ai_key(cfg);
                // A server of the user's own may not want one.
                if key.is_none() && *service != Service::Other {
                    return Err(AdviceError::NoKey);
                }
                Ok(Box::new(Online::new(*service, url, model, *vision, key)))
            }
        }
    }

    /// Checks that `cfg` answers: lists the server's models (local) or
    /// sends a tiny request (online). The label on success.
    pub async fn ai_test(
        &self,
        cfg: &crate::advice::AiConfig,
    ) -> std::result::Result<String, crate::advice::AdviceError> {
        use crate::advice::{AdviceError, AiConfig, ollama};
        if let AiConfig::Local { url, model } = cfg {
            let models = ollama::ollama_models(url).await?;
            return if models.iter().any(|(m, _)| m == model) {
                Ok(model.clone())
            } else {
                Err(AdviceError::ModelNotFound(model.clone()))
            };
        }
        let p = self.provider(cfg).await?;
        let ctx = crate::advice::AdviceContext {
            moment: "test",
            model: "Test cube".to_owned(),
            parts: Vec::new(),
            findings: Vec::new(),
            material: None,
            printers: Vec::new(),
            filament: None,
            recipe: crate::model_data::PrintSettings::default(),
            recipe_notes: Vec::new(),
            attempt: None,
            history: Vec::new(),
        };
        p.advise(&ctx, &[]).await.map(|_| p.label())
    }

    /// Asks the AI in `cfg` for advice on `id` at `moment`. Pictures go
    /// along when `pictures` is on and the model reads them.
    pub async fn advise(
        &self,
        id: ModelId,
        moment: crate::advice::Moment,
        cfg: &crate::advice::AiConfig,
        pictures: bool,
        cancel: tokio_util::sync::CancellationToken,
    ) -> std::result::Result<Advice, crate::advice::AdviceError> {
        let p = self.provider(cfg).await?;
        self.advise_with(&*p, id, moment, pictures, cancel).await
    }

    /// [`Engine::advise`] with a given provider.
    pub async fn advise_with(
        &self,
        p: &dyn crate::advice::AdviceProvider,
        id: ModelId,
        moment: crate::advice::Moment,
        pictures: bool,
        cancel: tokio_util::sync::CancellationToken,
    ) -> std::result::Result<Advice, crate::advice::AdviceError> {
        use crate::advice::{AdviceError, Moment, parse_answer};
        if cancel.is_cancelled() {
            return Err(AdviceError::Cancelled);
        }
        let other = |e: crate::error::CoreError| AdviceError::Other(e.to_string());
        let ctx = self.advice_context(id, moment).await.map_err(other)?;
        let images = if pictures && p.reads_images() {
            let mut images = self.advice_images(id).await.map_err(other)?;
            if let Moment::AfterFailure(aid) = moment {
                images.extend(self.attempt_photos(id, aid).await.map_err(other)?);
            }
            fewer(images, p.max_images())
        } else {
            Vec::new()
        };
        let sent = serde_json::to_string_pretty(&serde_json::json!({
            "instructions": crate::advice::provider::INSTRUCTIONS,
            "context": ctx,
            "pictures": images.len(),
        }))
        .unwrap_or_default();
        let empty_only = matches!(moment, Moment::StartingSettings).then_some(&ctx.recipe);
        let mut tries = 0;
        loop {
            tries += 1;
            let text = tokio::select! {
                () = cancel.cancelled() => return Err(AdviceError::Cancelled),
                r = p.advise(&ctx, &images) => r?,
            };
            match parse_answer(&text, empty_only) {
                Ok(answer) => {
                    let unmeasured = ctx
                        .findings
                        .iter()
                        .filter(|f| matches!(f.kind, crate::advice::FindingKind::NotMeasured))
                        .map(|f| f.part.clone())
                        .collect();
                    return Ok(Advice {
                        answer,
                        label: p.label(),
                        sent,
                        unmeasured,
                    });
                }
                Err(_) if tries < 2 => continue,
                Err(_) => return Err(AdviceError::BadAnswer),
            }
        }
    }

    /// The failed attempt's photos, shrunk for the AI (at most
    /// [`MAX_PHOTOS`]); photos that can't be read are skipped.
    async fn attempt_photos(
        &self,
        id: ModelId,
        aid: crate::AttemptId,
    ) -> Result<Vec<crate::advice::Image>> {
        let paths: Vec<std::path::PathBuf> = self
            .model_data(id)
            .await?
            .and_then(|d| d.attempts.into_iter().find(|a| a.id == aid))
            .map(|a| {
                a.photos
                    .into_iter()
                    .map(|p| p.path)
                    .take(MAX_PHOTOS)
                    .collect()
            })
            .unwrap_or_default();
        Ok(tokio::task::spawn_blocking(move || {
            paths
                .iter()
                .filter_map(|p| crate::advice::views::photo_for_ai(p))
                .collect()
        })
        .await
        .unwrap_or_default())
    }

    /// Renders of the model's largest readable part.
    async fn advice_images(&self, id: ModelId) -> Result<Vec<crate::advice::Image>> {
        let facts = self.model_facts(id).await?;
        let mut parts = self.db.facts_parts(id).await?;
        parts.sort_by_key(|p| std::cmp::Reverse(p.size));
        for p in parts {
            let Some(best) = facts
                .iter()
                .find(|(pid, _)| *pid == p.id)
                .and_then(|(_, f)| f.map(|f| f.best.turn))
            else {
                continue;
            };
            let path = self.db.library(p.library_id).await?.path.join(&p.rel_path);
            let format = format_of(&p.format);
            let images = tokio::task::spawn_blocking(move || {
                let (mesh, _, _) = crate::thumbs::load_or_reduce(
                    &path,
                    format,
                    printdex_mesh::Limits::default(),
                    VIEW_TRIANGLES,
                )
                .ok()?;
                Some(crate::advice::views::views(&mesh, best))
            })
            .await
            .ok()
            .flatten();
            if let Some(i) = images {
                return Ok(i);
            }
        }
        Ok(Vec::new())
    }
}

/// At most `max` of `images`: the first render, then the last ones (photos
/// of the failed print, or the turned render).
fn fewer(mut images: Vec<crate::advice::Image>, max: usize) -> Vec<crate::advice::Image> {
    if images.len() > max {
        let from = images.len() - max;
        images.drain(1..=from);
        images.truncate(max);
    }
    images
}

/// Triangles kept for renders sent to the AI.
const VIEW_TRIANGLES: usize = 200_000;

/// Photos of a failed print sent with "What should I change?".
const MAX_PHOTOS: usize = 3;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fewer_keeps_the_first_and_the_last() {
        let images = |r: std::ops::Range<u8>| -> Vec<crate::advice::Image> {
            r.map(|n| crate::advice::Image { png: vec![n] }).collect()
        };
        let left = |max| -> Vec<u8> { fewer(images(0..5), max).iter().map(|i| i.png[0]).collect() };
        assert_eq!(left(2), [0, 4]);
        assert_eq!(left(3), [0, 3, 4]);
        assert_eq!(left(5), [0, 1, 2, 3, 4]);
        assert_eq!(left(usize::MAX), [0, 1, 2, 3, 4]);
    }
}
