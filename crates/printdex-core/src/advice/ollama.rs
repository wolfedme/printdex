//! Local AI through Ollama's HTTP API (`/api/chat`, `/api/tags`,
//! `/api/show`). No key; nothing leaves the machine unless the URL points
//! elsewhere.

use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};

use crate::advice::provider::{
    AdviceError, AdviceFuture, AdviceProvider, INSTRUCTIONS, Image, context_text,
};
use crate::advice::{AdviceContext, answer_schema};

/// Local models are slow on big prompts.
pub const LOCAL_TIMEOUT: Duration = Duration::from_secs(120);

/// An Ollama server and model.
pub struct Ollama {
    url: String,
    model: String,
    vision: bool,
    http: reqwest::Client,
}

impl Ollama {
    pub fn new(url: &str, model: &str, vision: bool) -> Ollama {
        Ollama {
            url: url.trim_end_matches('/').to_owned(),
            model: model.to_owned(),
            vision,
            http: client(LOCAL_TIMEOUT),
        }
    }
}

fn client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(5))
        .build()
        .unwrap_or_default()
}

fn transport(url: &str, e: &reqwest::Error) -> AdviceError {
    if e.is_timeout() {
        AdviceError::TimedOut
    } else if e.is_connect() || e.is_request() {
        AdviceError::Unreachable(url.to_owned())
    } else {
        AdviceError::Other(e.to_string())
    }
}

/// POSTs `body` to `url` + `path`; the reply's JSON.
async fn post(
    http: &reqwest::Client,
    url: &str,
    path: &str,
    body: &Value,
    model: &str,
) -> Result<Value, AdviceError> {
    let resp = http
        .post(format!("{url}{path}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|e| transport(url, &e))?;
    let status = resp.status();
    let bytes = resp.bytes().await.map_err(|e| transport(url, &e))?;
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(AdviceError::ModelNotFound(model.to_owned()));
    }
    if !status.is_success() {
        let msg = serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| status.to_string());
        return Err(AdviceError::Other(msg));
    }
    serde_json::from_slice(&bytes).map_err(|_| AdviceError::BadAnswer)
}

impl AdviceProvider for Ollama {
    fn label(&self) -> String {
        self.model.clone()
    }

    fn reads_images(&self) -> bool {
        self.vision
    }

    fn advise<'a>(&'a self, ctx: &'a AdviceContext, images: &'a [Image]) -> AdviceFuture<'a> {
        Box::pin(async move {
            let pictures: Vec<Value> = if self.vision {
                let b64 = base64::engine::general_purpose::STANDARD;
                images
                    .iter()
                    .map(|i| Value::String(b64.encode(&i.png)))
                    .collect()
            } else {
                Vec::new()
            };
            let user = if pictures.is_empty() {
                json!({"role": "user", "content": context_text(ctx)})
            } else {
                json!({"role": "user", "content": context_text(ctx), "images": pictures})
            };
            let body = json!({
                "model": self.model,
                "stream": false,
                "format": answer_schema(),
                "messages": [{"role": "system", "content": INSTRUCTIONS}, user],
            });
            let v = post(&self.http, &self.url, "/api/chat", &body, &self.model).await?;
            v.pointer("/message/content")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or(AdviceError::BadAnswer)
        })
    }
}

/// Whether `model` on the server reads images (`false` when unknown).
pub async fn ollama_vision(url: &str, model: &str) -> bool {
    let url = url.trim_end_matches('/');
    let http = client(Duration::from_secs(10));
    post(&http, url, "/api/show", &json!({"model": model}), model)
        .await
        .ok()
        .is_some_and(|v| {
            v.get("capabilities")
                .and_then(Value::as_array)
                .is_some_and(|c| c.iter().any(|x| x.as_str() == Some("vision")))
        })
}

/// Installed models, each with whether it reads images.
pub async fn ollama_models(url: &str) -> Result<Vec<(String, bool)>, AdviceError> {
    let url = url.trim_end_matches('/');
    let http = client(Duration::from_secs(10));
    let resp = http
        .get(format!("{url}/api/tags"))
        .send()
        .await
        .map_err(|e| transport(url, &e))?;
    let bytes = resp.bytes().await.map_err(|e| transport(url, &e))?;
    let tags: Value = serde_json::from_slice(&bytes).map_err(|_| AdviceError::BadAnswer)?;
    let names: Vec<String> = tags
        .get("models")
        .and_then(Value::as_array)
        .map(|m| {
            m.iter()
                .filter_map(|x| x.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let show = post(&http, url, "/api/show", &json!({"model": name}), &name).await;
        let vision = show.ok().is_some_and(|v| {
            v.get("capabilities")
                .and_then(Value::as_array)
                .is_some_and(|c| c.iter().any(|x| x.as_str() == Some("vision")))
        });
        out.push((name, vision));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A one-request-per-reply HTTP server answering each request with the
    /// next of `replies` (status, JSON body). Returns its base URL.
    async fn stub(replies: Vec<(u16, String)>) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            for (status, body) in replies {
                let (mut s, _) = l.accept().await.unwrap();
                let mut buf = vec![0u8; 1 << 20];
                let mut got = Vec::new();
                loop {
                    let n = s.read(&mut buf).await.unwrap();
                    got.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&got);
                    if let Some(h) = text.find("\r\n\r\n") {
                        let len = text[..h]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if got.len() >= h + 4 + len {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                let resp = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                s.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        url
    }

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

    #[tokio::test]
    async fn ollama_returns_message_content() {
        let url = stub(vec![(
            200,
            r#"{"message":{"role":"assistant","content":"{\"summary\":\"hi\"}"},"done":true}"#
                .into(),
        )])
        .await;
        let o = Ollama::new(&url, "llava", true);
        assert_eq!(
            o.advise(&ctx(), &[Image { png: vec![1, 2, 3] }])
                .await
                .unwrap(),
            r#"{"summary":"hi"}"#
        );
    }

    #[tokio::test]
    async fn ollama_404_model_is_model_not_found() {
        let url = stub(vec![(404, r#"{"error":"model 'nope' not found"}"#.into())]).await;
        let o = Ollama::new(&url, "nope", false);
        assert_eq!(
            o.advise(&ctx(), &[]).await,
            Err(AdviceError::ModelNotFound("nope".into()))
        );
    }

    #[tokio::test]
    async fn ollama_down_is_unreachable() {
        let o = Ollama::new("http://127.0.0.1:9", "m", false);
        assert!(matches!(
            o.advise(&ctx(), &[]).await,
            Err(AdviceError::Unreachable(_))
        ));
    }

    #[tokio::test]
    async fn ollama_lists_models_with_vision() {
        let url = stub(vec![
            (
                200,
                r#"{"models":[{"name":"llava:13b"},{"name":"llama3:8b"}]}"#.into(),
            ),
            (200, r#"{"capabilities":["completion","vision"]}"#.into()),
            (200, r#"{"capabilities":["completion"]}"#.into()),
        ])
        .await;
        assert_eq!(
            ollama_models(&url).await.unwrap(),
            vec![
                ("llava:13b".to_owned(), true),
                ("llama3:8b".to_owned(), false)
            ]
        );
    }
}
