//! Claude through the official `anthropic` crate, with the user's own key.

use std::time::Duration;

use anthropic::types::beta::messages::{
    BetaBase64ImageSourceMediaType, BetaContentBlockParam, BetaEffortLevel, BetaFallbacksParam,
    BetaImageBlockParam, BetaJsonOutputFormat, BetaMessageParam, BetaOutputConfig, BetaStopReason,
    BetaThinkingConfigAdaptive, MessageCreateParams,
};
use anthropic::{ApiErrorKind, CallError};

use crate::advice::provider::{
    AdviceError, AdviceFuture, AdviceProvider, INSTRUCTIONS, Image, context_text,
};
use crate::advice::{AdviceContext, answer_schema};

/// Answers are short; this leaves room for thinking.
const MAX_TOKENS: i64 = 16_000;

pub const CLOUD_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Claude {
    client: anthropic::Client,
    model: String,
}

impl Claude {
    /// A client for `model` with `key`.
    pub fn new(key: &str, model: &str) -> Result<Claude, AdviceError> {
        let client = anthropic::Client::builder()
            .api_key(key)
            // The whole call, retries included (the spec's 60 s).
            .total_timeout(CLOUD_TIMEOUT)
            .build()
            .map_err(|e| AdviceError::Other(e.to_string()))?;
        Ok(Claude::with_client(client, model))
    }

    /// With a ready client (tests use the SDK's mock transport).
    pub fn with_client(client: anthropic::Client, model: &str) -> Claude {
        Claude {
            client,
            model: model.to_owned(),
        }
    }
}

impl AdviceProvider for Claude {
    fn label(&self) -> String {
        self.model.clone()
    }

    fn reads_images(&self) -> bool {
        true
    }

    fn advise<'a>(&'a self, ctx: &'a AdviceContext, images: &'a [Image]) -> AdviceFuture<'a> {
        Box::pin(async move {
            let mut content: Vec<BetaContentBlockParam> = images
                .iter()
                .map(|i| {
                    BetaImageBlockParam::from_bytes(&i.png, BetaBase64ImageSourceMediaType::Png)
                        .into()
                })
                .collect();
            content.push(BetaContentBlockParam::text(context_text(ctx)));
            let params = MessageCreateParams::new(
                self.model.as_str(),
                [BetaMessageParam::user(content)],
                MAX_TOKENS,
            )
            .system(INSTRUCTIONS)
            .thinking(BetaThinkingConfigAdaptive::new())
            .output_config(
                BetaOutputConfig::new()
                    .effort(BetaEffortLevel::Low)
                    .format(BetaJsonOutputFormat::new(answer_schema())),
            )
            .add_beta("server-side-fallback-2026-07-01")
            .fallbacks(BetaFallbacksParam::Default);
            let message =
                self.client.beta().messages().create(params).await.map_err(
                    |e| match call_error(&e) {
                        AdviceError::ModelNotFound(_) => {
                            AdviceError::ModelNotFound(self.model.clone())
                        }
                        other => other,
                    },
                )?;
            match message.stop_reason {
                Some(BetaStopReason::Refusal) => Err(AdviceError::Refused),
                Some(BetaStopReason::MaxTokens) => Err(AdviceError::BadAnswer),
                _ => Ok(message.text()),
            }
        })
    }
}

fn call_error(e: &CallError) -> AdviceError {
    match e {
        CallError::Api(api) => match api.kind() {
            ApiErrorKind::Authentication | ApiErrorKind::PermissionDenied => {
                AdviceError::KeyRejected
            }
            ApiErrorKind::RateLimit => AdviceError::RateLimited,
            ApiErrorKind::NotFound => AdviceError::ModelNotFound(String::new()),
            _ => AdviceError::Other(api.to_string()),
        },
        CallError::Timeout(_) => AdviceError::TimedOut,
        CallError::Connection(_) => AdviceError::Unreachable("api.anthropic.com".to_owned()),
        other => AdviceError::Other(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anthropic::transport::mock::MockHttpClient;

    fn ctx() -> AdviceContext {
        AdviceContext {
            moment: "starting_settings",
            model: "Benchy".into(),
            parts: vec![],
            findings: vec![],
            material: None,
            printers: vec![],
            filament: None,
            recipe: Default::default(),
            recipe_notes: vec![],
            attempt: None,
            history: vec![],
        }
    }

    fn claude(api: &MockHttpClient) -> Claude {
        let client = anthropic::Client::builder()
            .api_key("sk-test")
            .http_client(api.clone())
            .max_retries(0)
            .build()
            .unwrap();
        Claude::with_client(client, "claude-opus-5-5")
    }

    fn message(stop: &str, text: &str) -> String {
        serde_json::json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
            "content": [{"type": "text", "text": text}],
            "stop_reason": stop, "stop_sequence": null,
            "usage": {"input_tokens": 1, "output_tokens": 1}
        })
        .to_string()
    }

    #[tokio::test]
    async fn claude_parses_text() {
        let api = MockHttpClient::new();
        api.push_json(200, message("end_turn", r#"{"summary":"ok"}"#));
        let c = claude(&api);
        assert_eq!(
            c.advise(&ctx(), &[Image { png: vec![1] }]).await.unwrap(),
            r#"{"summary":"ok"}"#
        );
    }

    #[tokio::test]
    async fn claude_refusal_is_refused() {
        let api = MockHttpClient::new();
        api.push_json(200, message("refusal", ""));
        assert_eq!(
            claude(&api).advise(&ctx(), &[]).await,
            Err(AdviceError::Refused)
        );
    }

    #[tokio::test]
    async fn claude_401_is_key_rejected() {
        let api = MockHttpClient::new();
        api.push_json(
            401,
            r#"{"type":"error","error":{"type":"authentication_error","message":"bad key"}}"#,
        );
        assert_eq!(
            claude(&api).advise(&ctx(), &[]).await,
            Err(AdviceError::KeyRejected)
        );
    }

    #[tokio::test]
    async fn claude_429_is_rate_limited() {
        let api = MockHttpClient::new();
        api.push_json(
            429,
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
        );
        assert_eq!(
            claude(&api).advise(&ctx(), &[]).await,
            Err(AdviceError::RateLimited)
        );
    }
}
