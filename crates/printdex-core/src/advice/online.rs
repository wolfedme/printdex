//! Online AI services that speak the OpenAI chat API (`/chat/completions`,
//! `/models`): Groq, OpenRouter, Google Gemini, Mistral, or any other one
//! the user points at. Each uses the user's own key.

use std::time::Duration;

use base64::Engine as _;
use reqwest::StatusCode;
use serde_json::{Value, json};

use crate::advice::ollama::{client, transport};
use crate::advice::provider::{
    AdviceError, AdviceFuture, AdviceProvider, INSTRUCTIONS, Image, Service, context_text,
};
use crate::advice::{AdviceContext, answer_schema};

/// Free services queue requests, so this is longer than Claude's.
const TIMEOUT: Duration = Duration::from_secs(120);
/// Longest error text kept from a service.
const MAX_ERROR: usize = 300;
/// Groq's free plan takes 8,000 tokens a minute and counts about 2,000 per
/// picture, so only two fit beside the text.
const GROQ_IMAGES: usize = 2;

/// One online service and model.
pub struct Online {
    service: Service,
    url: String,
    model: String,
    vision: bool,
    key: Option<String>,
    http: reqwest::Client,
}

impl Online {
    /// `url` is only read for [`Service::Other`]; the rest have their own.
    pub fn new(
        service: Service,
        url: &str,
        model: &str,
        vision: bool,
        key: Option<String>,
    ) -> Online {
        let url = service.url().unwrap_or(url);
        Online {
            service,
            url: url.trim().trim_end_matches('/').to_owned(),
            model: model.to_owned(),
            vision,
            key,
            http: client(TIMEOUT),
        }
    }

    /// Sends `req` with the key; the reply's JSON.
    async fn send(&self, req: reqwest::RequestBuilder) -> Result<Value, Failure> {
        let req = match &self.key {
            Some(k) => req.bearer_auth(k),
            None => req,
        };
        let resp = req.send().await.map_err(|e| transport(&self.url, &e))?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| transport(&self.url, &e))?;
        let body: Option<Value> = serde_json::from_slice(&bytes).ok();
        if !status.is_success() {
            return Err(self.failure(status, &body.unwrap_or_default()));
        }
        let body = body.ok_or(AdviceError::BadAnswer)?;
        // OpenRouter reports some failures inside a 200.
        if let Some(code) = body.pointer("/error/code").and_then(Value::as_u64) {
            let status = u16::try_from(code)
                .ok()
                .and_then(|c| StatusCode::from_u16(c).ok())
                .unwrap_or(StatusCode::BAD_GATEWAY);
            return Err(self.failure(status, &body));
        }
        Ok(body)
    }

    fn failure(&self, status: StatusCode, body: &Value) -> Failure {
        let said = error_message(body);
        let low = said.to_lowercase();
        let error = match status {
            StatusCode::UNAUTHORIZED => AdviceError::KeyRejected,
            // Gemini answers a wrong key with 400.
            StatusCode::BAD_REQUEST if low.contains("api key") => AdviceError::KeyRejected,
            StatusCode::PAYMENT_REQUIRED => AdviceError::NeedsPlan(self.name()),
            StatusCode::TOO_MANY_REQUESTS => AdviceError::RateLimited,
            // OpenRouter: the model exists, but the account's privacy
            // settings leave no provider for it. Its own words say so.
            StatusCode::NOT_FOUND if !low.contains("endpoints") => {
                AdviceError::ModelNotFound(self.model.clone())
            }
            _ if said.is_empty() => AdviceError::Other(status.to_string()),
            _ => AdviceError::Other(said),
        };
        let no_schema = matches!(
            status,
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
        ) && ["response_format", "response format", "json_schema"]
            .iter()
            .any(|w| low.contains(w));
        Failure { error, no_schema }
    }

    /// What error messages call the service.
    fn name(&self) -> String {
        match self.service.name() {
            Some(n) => n.to_owned(),
            None => self.url.clone(),
        }
    }

    async fn ask(
        &self,
        ctx: &AdviceContext,
        images: &[Image],
        schema: bool,
    ) -> Result<String, Failure> {
        let text = context_text(ctx);
        let content = if self.vision && !images.is_empty() {
            let b64 = base64::engine::general_purpose::STANDARD;
            let mut parts = vec![json!({"type": "text", "text": text})];
            parts.extend(images.iter().map(|i| {
                let url = format!("data:image/png;base64,{}", b64.encode(&i.png));
                json!({"type": "image_url", "image_url": {"url": url}})
            }));
            Value::Array(parts)
        } else {
            Value::String(text)
        };
        let (system, format) = if schema {
            (
                INSTRUCTIONS.to_owned(),
                json!({"type": "json_schema", "json_schema": {
                    "name": "print_advice", "strict": true, "schema": answer_schema(),
                }}),
            )
        } else {
            (
                format!("{INSTRUCTIONS}\nThe JSON schema:\n{}", answer_schema()),
                json!({"type": "json_object"}),
            )
        };
        let body = json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": content},
            ],
            "response_format": format,
        });
        let req = self
            .http
            .post(format!("{}/chat/completions", self.url))
            .header("content-type", "application/json")
            .body(body.to_string());
        let v = self.send(req).await?;
        Ok(answer_text(&v)?)
    }

    /// The service's models that can give advice, each with whether it reads
    /// pictures. Only free ones where the service says which are.
    pub async fn models(&self) -> Result<Vec<(String, bool)>, AdviceError> {
        let req = self
            .http
            .get(format!("{}/models", self.url))
            .timeout(Duration::from_secs(20));
        let v = self.send(req).await.map_err(|f| f.error)?;
        Ok(usable_models(self.service, &v))
    }
}

/// A failed request.
struct Failure {
    error: AdviceError,
    /// The model can't be held to a schema; asking for plain JSON may work.
    no_schema: bool,
}

impl From<AdviceError> for Failure {
    fn from(error: AdviceError) -> Failure {
        Failure {
            error,
            no_schema: false,
        }
    }
}

impl AdviceProvider for Online {
    fn label(&self) -> String {
        self.model.clone()
    }

    fn reads_images(&self) -> bool {
        self.vision
    }

    fn max_images(&self) -> usize {
        match self.service {
            Service::Groq => GROQ_IMAGES,
            _ => usize::MAX,
        }
    }

    fn advise<'a>(&'a self, ctx: &'a AdviceContext, images: &'a [Image]) -> AdviceFuture<'a> {
        Box::pin(async move {
            match self.ask(ctx, images, true).await {
                Err(f) if f.no_schema => self.ask(ctx, images, false).await,
                r => r,
            }
            .map_err(|f| f.error)
        })
    }
}

/// The service's own words for an error, in the shapes they come in.
fn error_message(body: &Value) -> String {
    // Gemini wraps the error object in a list.
    let body = body.get(0).unwrap_or(body);
    let text = ["/error/message", "/message", "/detail", "/error"]
        .iter()
        .find_map(|p| body.pointer(p).and_then(Value::as_str))
        .unwrap_or_default();
    text.trim().chars().take(MAX_ERROR).collect()
}

/// The answer's text in a chat completion.
fn answer_text(v: &Value) -> Result<String, AdviceError> {
    let choice = v.pointer("/choices/0").ok_or(AdviceError::BadAnswer)?;
    match choice.get("finish_reason").and_then(Value::as_str) {
        Some("content_filter") => return Err(AdviceError::Refused),
        Some("length") => return Err(AdviceError::BadAnswer),
        _ => {}
    }
    if choice
        .pointer("/message/refusal")
        .and_then(Value::as_str)
        .is_some_and(|r| !r.is_empty())
    {
        return Err(AdviceError::Refused);
    }
    let text = match choice.pointer("/message/content") {
        Some(Value::String(s)) => s.clone(),
        // Mistral's reasoning models answer in chunks; "thinking" ones have
        // no text of their own.
        Some(Value::Array(chunks)) => chunks
            .iter()
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .collect(),
        _ => String::new(),
    };
    if text.trim().is_empty() {
        return Err(AdviceError::BadAnswer);
    }
    Ok(text)
}

/// Words in the names of models that don't chat.
const NOT_CHAT: [&str; 13] = [
    "whisper",
    "orpheus",
    "guard",
    "tts",
    "live",
    "image",
    "audio",
    "transcribe",
    "translate",
    "embed",
    "moderation",
    "ocr",
    "rerank",
];

/// Groq's list doesn't say which models read pictures; its docs name this
/// one (checked 2027-01-01).
const GROQ_VISION: &str = "qwen/qwen3.8-27b";

fn usable_models(service: Service, v: &Value) -> Vec<(String, bool)> {
    let has = |m: &Value, at: &str, what: &str| {
        m.pointer(at)
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(what)))
    };
    let mut out: Vec<(String, bool)> = Vec::new();
    for m in v
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = m.get("id").and_then(Value::as_str) else {
            continue;
        };
        let id = id.strip_prefix("models/").unwrap_or(id);
        let keep = match service {
            Service::OpenRouter => {
                id.ends_with(":free")
                    && (has(m, "/supported_parameters", "response_format")
                        || has(m, "/supported_parameters", "structured_outputs"))
            }
            Service::Mistral => {
                id.ends_with("-latest")
                    && m.pointer("/capabilities/completion_chat") == Some(&Value::Bool(true))
            }
            Service::Gemini => id.starts_with("gemini-"),
            Service::Groq | Service::Other => true,
        };
        if !keep
            || NOT_CHAT.iter().any(|w| id.contains(w))
            || out.iter().any(|(known, _)| known == id)
        {
            continue;
        }
        let vision = match service {
            Service::Gemini => true,
            _ => {
                has(m, "/architecture/input_modalities", "image")
                    || m.pointer("/capabilities/vision") == Some(&Value::Bool(true))
                    || (service == Service::Groq && id == GROQ_VISION)
            }
        };
        out.push((id.to_owned(), vision));
    }
    out.sort();
    if service == Service::OpenRouter {
        // Picks a free model that fits each request; kept first.
        let (model, vision) = service.default_model();
        out.insert(0, (model.to_owned(), vision));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advice::test_http::{ctx, stub, stub_recording};

    fn online(service: Service, url: &str, vision: bool) -> Online {
        let mut o = Online::new(service, "", "some-model", vision, Some("k-123".into()));
        o.url = url.to_owned();
        o
    }

    fn said(content: &str) -> String {
        json!({"choices": [{"finish_reason": "stop", "message": {"content": content}}]}).to_string()
    }

    async fn fails(service: Service, status: u16, body: &str) -> AdviceError {
        let url = stub(vec![(status, body.to_owned())]).await;
        online(service, &url, false)
            .advise(&ctx(), &[])
            .await
            .unwrap_err()
    }

    #[tokio::test]
    async fn sends_key_schema_and_pictures() {
        let (url, seen) = stub_recording(vec![(200, said("{}"))]).await;
        let o = online(Service::Mistral, &url, true);
        let png = Image { png: vec![1, 2, 3] };
        assert_eq!(o.advise(&ctx(), &[png]).await.unwrap(), "{}");
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /chat/completions "), "{req}");
        assert!(
            req.to_lowercase().contains("authorization: bearer k-123"),
            "{req}"
        );
        let body: Value = serde_json::from_str(req.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["model"], "some-model");
        assert_eq!(
            body["response_format"]["json_schema"]["schema"],
            answer_schema()
        );
        assert_eq!(
            body["messages"][1]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AQID"
        );
    }

    #[tokio::test]
    async fn no_pictures_for_a_text_model() {
        let (url, seen) = stub_recording(vec![(200, said("{}"))]).await;
        let o = online(Service::Other, &url, false);
        o.advise(&ctx(), &[Image { png: vec![1] }]).await.unwrap();
        assert!(!seen.lock().unwrap()[0].contains("image_url"));
    }

    #[tokio::test]
    async fn falls_back_to_plain_json_without_schema_support() {
        let (url, seen) = stub_recording(vec![
            (
                400,
                r#"{"error":{"message":"This model does not support response format `json_schema`"}}"#
                    .into(),
            ),
            (200, said("{}")),
        ])
        .await;
        let o = online(Service::Groq, &url, false);
        assert_eq!(o.advise(&ctx(), &[]).await.unwrap(), "{}");
        let second = seen.lock().unwrap()[1].clone();
        assert!(second.contains(r#""response_format":{"type":"json_object"}"#));
        assert!(second.contains("The JSON schema:"));
    }

    #[tokio::test]
    async fn failures_have_their_own_error() {
        use AdviceError as E;
        // Mistral's free mode: the key works, the API isn't included.
        assert_eq!(
            fails(
                Service::Mistral,
                402,
                r#"{"message":"You need a subscription to access this API.","code":"2314"}"#
            )
            .await,
            E::NeedsPlan("Mistral".into())
        );
        assert_eq!(
            fails(Service::Groq, 401, r#"{"error":{"message":"no"}}"#).await,
            E::KeyRejected
        );
        assert_eq!(
            fails(
                Service::Gemini,
                400,
                r#"[{"error":{"code":400,"message":"API key not valid."}}]"#
            )
            .await,
            E::KeyRejected
        );
        assert_eq!(fails(Service::Groq, 429, "{}").await, E::RateLimited);
        assert_eq!(
            fails(
                Service::OpenRouter,
                200,
                r#"{"error":{"code":429,"message":"x"}}"#
            )
            .await,
            E::RateLimited
        );
        assert_eq!(
            fails(Service::Groq, 404, "{}").await,
            E::ModelNotFound("some-model".into())
        );
        let policy = "No endpoints found matching your data policy";
        assert_eq!(
            fails(
                Service::OpenRouter,
                404,
                &json!({"error": {"message": policy}}).to_string()
            )
            .await,
            E::Other(policy.into())
        );
        assert_eq!(
            fails(Service::Other, 500, "<html>").await,
            E::Other("500 Internal Server Error".into())
        );
    }

    #[test]
    fn answers_read_from_text_and_chunks() {
        let chunks = json!({"choices": [{"message": {"content": [
            {"type": "thinking", "thinking": [{"type": "text", "text": "hm"}]},
            {"type": "text", "text": "{}"},
        ]}}]});
        assert_eq!(answer_text(&chunks).unwrap(), "{}");
        let cut = json!({"choices": [{"finish_reason": "length", "message": {"content": "{"}}]});
        assert_eq!(answer_text(&cut), Err(AdviceError::BadAnswer));
        let no = json!({"choices": [{"finish_reason": "content_filter", "message": {}}]});
        assert_eq!(answer_text(&no), Err(AdviceError::Refused));
    }

    #[test]
    fn openrouter_lists_free_models_that_can_answer() {
        let v = json!({"data": [
            {"id": "big/paid", "supported_parameters": ["response_format"]},
            {"id": "a/see:free", "supported_parameters": ["response_format"],
             "architecture": {"input_modalities": ["text", "image"]}},
            {"id": "b/prose:free", "supported_parameters": []},
        ]});
        assert_eq!(
            usable_models(Service::OpenRouter, &v),
            vec![
                ("openrouter/free".into(), true),
                ("a/see:free".into(), true)
            ]
        );
    }

    #[test]
    fn other_services_list_only_chat_models() {
        let v = json!({"data": [
            {"id": "mistral-small-latest",
             "capabilities": {"completion_chat": true, "vision": true}},
            {"id": "mistral-small-2603",
             "capabilities": {"completion_chat": true, "vision": true}},
            {"id": "mistral-embed-latest", "capabilities": {"completion_chat": false}},
        ]});
        assert_eq!(
            usable_models(Service::Mistral, &v),
            vec![("mistral-small-latest".into(), true)]
        );
        let v = json!({"data": [
            {"id": "models/gemini-3.8-flash"}, {"id": "models/gemini-3.8-flash-tts"},
            {"id": "models/imagen-9"},
        ]});
        assert_eq!(
            usable_models(Service::Gemini, &v),
            vec![("gemini-3.8-flash".into(), true)]
        );
        let v = json!({"data": [
            {"id": "qwen/qwen3.8-27b"}, {"id": "openai/gpt-oss-120b"},
            {"id": "whisper-large-v3"},
        ]});
        assert_eq!(
            usable_models(Service::Groq, &v),
            vec![
                ("openai/gpt-oss-120b".into(), false),
                ("qwen/qwen3.8-27b".into(), true)
            ]
        );
    }
}
