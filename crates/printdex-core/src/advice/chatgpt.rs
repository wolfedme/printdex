//! Advice on the user's own ChatGPT plan, through OpenAI's "Sign in with
//! ChatGPT" for open-source apps (spec addendum 2027-01-02):
//! <https://developers.openai.com/siwc/token-sharing-open-source>.
//!
//! The browser signs in and comes back to a one-time listener on this
//! computer. The refresh token lives in the OS keychain, the one-hour
//! access token only in memory. There is never a fallback to another way
//! of paying.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::advice::ollama::{client, transport};
use crate::advice::provider::{
    AdviceError, AdviceFuture, AdviceProvider, INSTRUCTIONS, Image, context_text,
};
use crate::advice::{AdviceContext, answer_schema};
use crate::backup::secrets::Store;

/// Where the user sees and limits what apps use of the plan.
pub const USAGE_PAGE: &str = "https://chatgpt.com/settings/usage";

const AUTH: &str = "https://auth.openai.com";
const API: &str = "https://api.openai.com/v1";
/// What tokens are asked for, whatever address the requests go to.
const RESOURCE: &str = "https://api.openai.com/v1";
/// The client id of an app that has none yet; the sign-in issues one.
const NEW_CLIENT: &str = "dynamic_agent_client";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The port OpenAI's guide uses; any free one when it is taken.
const PORT: u16 = 1455;
const CALLBACK: &str = "/auth/callback";

/// The account's ids, and its refresh token apart: Windows keeps at most
/// 2,560 bytes per credential.
const ACCOUNT_SLOT: &str = "ai-chatgpt-account";
const REFRESH_SLOT: &str = "ai-chatgpt-refresh";

const TIMEOUT: Duration = Duration::from_secs(120);
/// How long a sign-in page may stay open.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);
/// An access token this close to its end is replaced first.
const EARLY: u64 = 120;
const MAX_ERROR: usize = 300;

/// Who signs in from this computer. Not secret, but kept with the token.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Account {
    /// A random id for this computer, made once.
    host: String,
    /// The client id OpenAI issued for this computer and account.
    client: Option<String>,
    /// The account's id at OpenAI.
    subject: String,
    email: String,
}

impl Account {
    fn load(secrets: &Store) -> Account {
        let mut a: Account = secrets
            .get(ACCOUNT_SLOT)
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if a.host.is_empty() {
            a.host = format!("urn:uuid:{}", uuid::Uuid::new_v4());
            a.save(secrets);
        }
        a
    }

    fn save(&self, secrets: &Store) {
        if let Ok(t) = serde_json::to_string(self) {
            secrets.set(ACCOUNT_SLOT, &t, true);
        }
    }
}

/// The known account's email, and whether it is signed in.
pub(crate) fn account(secrets: &Store) -> Option<(String, bool)> {
    let a: Account = serde_json::from_str(&secrets.get(ACCOUNT_SLOT)?).ok()?;
    a.client?;
    Some((a.email, secrets.get(REFRESH_SLOT).is_some()))
}

/// Forgets the account but not this computer's id.
pub(crate) fn forget_account(secrets: &Store) {
    secrets.delete(REFRESH_SLOT);
    Account {
        host: Account::load(secrets).host,
        ..Account::default()
    }
    .save(secrets);
}

#[derive(Clone)]
struct Access {
    token: String,
    until: u64,
}

// By hand, so a log line can't show the token.
impl std::fmt::Debug for Access {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Access(until {})", self.until)
    }
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
}

impl Tokens {
    fn access(&self) -> Access {
        Access {
            token: self.access_token.clone(),
            until: now() + self.expires_in.unwrap_or(3600),
        }
    }
}

/// The sign-in and the current access token.
#[derive(Clone, Debug)]
pub struct ChatGpt {
    auth: String,
    api: String,
    port: u16,
    http: reqwest::Client,
    /// Held across a refresh: each one replaces the refresh token, so two
    /// at once would end the session.
    access: Arc<tokio::sync::Mutex<Option<Access>>>,
}

impl Default for ChatGpt {
    fn default() -> ChatGpt {
        ChatGpt::at(AUTH, API, PORT)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 244 random bits from the OS, in characters PKCE allows.
fn random() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn form(pairs: &[(&str, &str)]) -> String {
    Url::parse_with_params("http://form/", pairs)
        .ok()
        .and_then(|u| u.query().map(str::to_owned))
        .unwrap_or_default()
}

fn other(e: impl std::fmt::Display) -> AdviceError {
    AdviceError::Other(e.to_string())
}

impl ChatGpt {
    fn at(auth: &str, api: &str, port: u16) -> ChatGpt {
        ChatGpt {
            auth: auth.to_owned(),
            api: api.to_owned(),
            port,
            http: client(TIMEOUT),
            access: Arc::default(),
        }
    }

    pub(crate) fn provider(&self, secrets: Arc<Store>, model: String, vision: bool) -> Provider {
        Provider {
            gpt: self.clone(),
            secrets,
            model,
            vision,
        }
    }

    /// See [`crate::Engine::chatgpt_sign_in`].
    pub(crate) async fn sign_in(
        &self,
        secrets: &Store,
        open: impl FnOnce(String) -> Result<(), String>,
    ) -> Result<String, AdviceError> {
        let mut account = Account::load(secrets);
        let listener = match TcpListener::bind(("127.0.0.1", self.port)).await {
            Ok(l) => l,
            Err(_) => TcpListener::bind(("127.0.0.1", 0)).await.map_err(other)?,
        };
        let port = listener.local_addr().map_err(other)?.port();
        let back = format!("http://127.0.0.1:{port}{CALLBACK}");
        let (state, nonce, verifier) = (random(), random(), random());
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));

        let mut query = vec![
            ("response_type", "code"),
            ("client_id", account.client.as_deref().unwrap_or(NEW_CLIENT)),
            ("ext_agent_host_id", &account.host),
            ("redirect_uri", &back),
            ("scope", SCOPES),
            ("resource", RESOURCE),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ];
        if account.client.is_none() {
            query.push(("agent_name_hint", "Printdex"));
        } else if !account.email.is_empty() {
            query.push(("login_hint", &account.email));
        }
        let page = Url::parse_with_params(&format!("{}/api/accounts/authorize", self.auth), &query)
            .map_err(other)?;
        open(page.into()).map_err(AdviceError::Other)?;

        let answer = tokio::time::timeout(SIGN_IN_TIMEOUT, callback(&listener, &state))
            .await
            .map_err(|_| AdviceError::TimedOut)??;
        drop(listener);
        let client = match (account.client.clone(), answer.client) {
            (Some(known), Some(new)) if known != new => {
                return Err(other("ChatGPT answered for another app"));
            }
            (Some(known), _) => known,
            (None, Some(new)) => new,
            (None, None) => return Err(other("ChatGPT sent no client id")),
        };
        let tokens = self
            .token(&[
                ("grant_type", "authorization_code"),
                ("client_id", &client),
                ("code", &answer.code),
                ("code_verifier", &verifier),
                ("redirect_uri", &back),
                ("resource", RESOURCE),
            ])
            .await?;
        let id = tokens
            .id_token
            .as_deref()
            .ok_or_else(|| other("ChatGPT sent no identity"))?;
        let who = self.identity(id, &client, &nonce).await?;
        // A saved client id belongs to one account.
        if account.client.is_some() && account.subject != who.subject {
            return Err(other(
                "that is another ChatGPT account than the one known here",
            ));
        }
        account.client = Some(client);
        account.subject = who.subject;
        account.email = who.email;
        account.save(secrets);
        // Left out, the scopes are the ones asked for (RFC 6749, 5.1).
        let shares = tokens
            .scope
            .as_deref()
            .is_none_or(|s| s.split_whitespace().any(|x| x == PLAN_SCOPE));
        if !shares {
            return Err(AdviceError::NoPlanUse);
        }
        let refresh = tokens
            .refresh_token
            .as_deref()
            .ok_or_else(|| other("ChatGPT sent no lasting sign-in"))?;
        let mut access = self.access.lock().await;
        secrets.set(REFRESH_SLOT, refresh, true);
        *access = Some(tokens.access());
        Ok(account.email)
    }

    /// See [`crate::Engine::chatgpt_sign_out`].
    pub(crate) async fn sign_out(&self, secrets: &Store) -> Result<(), AdviceError> {
        let mut access = self.access.lock().await;
        *access = None;
        let refresh = secrets.get(REFRESH_SLOT);
        secrets.delete(REFRESH_SLOT);
        let (Some(refresh), Some(client)) = (refresh, Account::load(secrets).client) else {
            return Ok(());
        };
        let config = self
            .json(
                self.http
                    .get(format!("{}/.well-known/openid-configuration", self.auth)),
            )
            .await?;
        let at = config
            .get("revocation_endpoint")
            .and_then(Value::as_str)
            .ok_or(AdviceError::BadAnswer)?;
        let resp = self
            .http
            .post(at)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form(&[
                ("token", &refresh),
                ("token_type_hint", "refresh_token"),
                ("client_id", &client),
            ]))
            .send()
            .await
            .map_err(|e| transport(&self.auth, &e))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(other(resp.status()))
        }
    }

    async fn json(&self, req: reqwest::RequestBuilder) -> Result<Value, AdviceError> {
        let resp = req
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| transport(&self.auth, &e))?;
        if !resp.status().is_success() {
            return Err(other(resp.status()));
        }
        let bytes = resp.bytes().await.map_err(|e| transport(&self.auth, &e))?;
        serde_json::from_slice(&bytes).map_err(|_| AdviceError::BadAnswer)
    }

    /// Asks the token endpoint. [`AdviceError::SignedOut`] when the sign-in
    /// is over for good.
    async fn token(&self, pairs: &[(&str, &str)]) -> Result<Tokens, AdviceError> {
        let resp = self
            .http
            .post(format!("{}/api/accounts/oauth/token", self.auth))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form(pairs))
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| transport(&self.auth, &e))?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| transport(&self.auth, &e))?;
        if status.is_success() {
            return serde_json::from_slice(&bytes).map_err(|_| AdviceError::BadAnswer);
        }
        let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let (code, said) = error_of(&body);
        Err(match code.as_str() {
            "invalid_grant"
            | "invalid_refresh_token"
            | "token_expired"
            | "refresh_token_expired"
            | "refresh_token_invalidated"
            | "refresh_token_reused" => AdviceError::SignedOut,
            _ if !said.is_empty() => AdviceError::Other(said),
            _ if !code.is_empty() => AdviceError::Other(code),
            _ => other(status),
        })
    }

    /// Who an ID token names, once its signature and claims hold.
    async fn identity(
        &self,
        token: &str,
        client: &str,
        nonce: &str,
    ) -> Result<Identity, AdviceError> {
        let keys = self
            .json(
                self.http
                    .get(format!("{}/.well-known/jwks.json", self.auth)),
            )
            .await?;
        check_id_token(token, &keys, &self.auth, client, nonce, now())
            .ok_or_else(|| other("ChatGPT's identity couldn't be verified"))
    }

    /// An access token that is good for a while, refreshed when it isn't.
    async fn bearer(&self, secrets: &Arc<Store>) -> Result<String, AdviceError> {
        // On its own task: cancelling the question must not lose the new
        // refresh token after the old one was spent.
        let (gpt, secrets) = (self.clone(), secrets.clone());
        tokio::spawn(async move { gpt.fresh(&secrets).await })
            .await
            .map_err(other)?
    }

    async fn fresh(&self, secrets: &Store) -> Result<String, AdviceError> {
        let mut access = self.access.lock().await;
        if let Some(a) = access.as_ref().filter(|a| a.until > now() + EARLY) {
            return Ok(a.token.clone());
        }
        let refresh = secrets.get(REFRESH_SLOT).ok_or(AdviceError::SignedOut)?;
        let client = Account::load(secrets)
            .client
            .ok_or(AdviceError::SignedOut)?;
        let tokens = self
            .token(&[
                ("grant_type", "refresh_token"),
                ("client_id", &client),
                ("refresh_token", &refresh),
                ("resource", RESOURCE),
            ])
            .await;
        let tokens = match tokens {
            Err(AdviceError::SignedOut) => {
                *access = None;
                secrets.delete(REFRESH_SLOT);
                return Err(AdviceError::SignedOut);
            }
            t => t?,
        };
        if let Some(r) = &tokens.refresh_token {
            secrets.set(REFRESH_SLOT, r, true);
        }
        let a = tokens.access();
        *access = Some(a.clone());
        Ok(a.token)
    }

    /// The account's models, each with whether it reads pictures, in
    /// OpenAI's order.
    pub(crate) async fn models(
        &self,
        secrets: &Arc<Store>,
    ) -> Result<Vec<(String, bool)>, AdviceError> {
        let bearer = self.bearer(secrets).await?;
        let resp = self
            .http
            .get(format!("{}/models", self.api))
            .bearer_auth(bearer)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| transport(&self.api, &e))?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(|e| transport(&self.api, &e))?;
        let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        if !status.is_success() {
            return Err(failure(status, &body, ""));
        }
        Ok(listed_models(&body))
    }
}

struct Identity {
    subject: String,
    email: String,
}

struct Answer {
    code: String,
    client: Option<String>,
}

/// Waits for the browser to come back with `state`. Anything else that
/// knocks is turned away.
async fn callback(listener: &TcpListener, state: &str) -> Result<Answer, AdviceError> {
    loop {
        let (mut s, _) = listener.accept().await.map_err(other)?;
        // A connection that sends nothing must not block the real one.
        let Ok(Some(path)) =
            tokio::time::timeout(Duration::from_secs(5), request_path(&mut s)).await
        else {
            continue;
        };
        let url = Url::parse("http://127.0.0.1")
            .and_then(|u| u.join(&path))
            .ok()
            .filter(|u| u.path() == CALLBACK);
        let get = |name: &str| {
            url.as_ref()?
                .query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        if get("state").as_deref() != Some(state) {
            respond(&mut s, "404 Not Found", "Nothing here.").await;
            continue;
        }
        if let Some(e) = get("error") {
            respond(
                &mut s,
                "200 OK",
                "Not signed in. You can close this page and go back to Printdex.",
            )
            .await;
            return Err(if e == "access_denied" {
                AdviceError::Declined
            } else {
                let said = get("error_description").unwrap_or(e);
                AdviceError::Other(said.chars().take(MAX_ERROR).collect())
            });
        }
        let Some(code) = get("code") else {
            respond(&mut s, "400 Bad Request", "No code.").await;
            continue;
        };
        respond(
            &mut s,
            "200 OK",
            "You can close this page and go back to Printdex.",
        )
        .await;
        return Ok(Answer {
            code,
            client: get("client_id").filter(|c| !c.is_empty()),
        });
    }
}

/// The path and query of a GET request.
async fn request_path(s: &mut tokio::net::TcpStream) -> Option<String> {
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while !got.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = s.read(&mut buf).await.ok()?;
        if n == 0 || got.len() > 64 * 1024 {
            return None;
        }
        got.extend_from_slice(buf.get(..n)?);
    }
    let text = String::from_utf8_lossy(&got);
    let mut line = text.lines().next()?.split(' ');
    (line.next()? == "GET").then(|| line.next().map(str::to_owned))?
}

async fn respond(s: &mut tokio::net::TcpStream, status: &str, text: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Printdex</title>\
         <body style=\"font:16px sans-serif;margin:3em\">{text}"
    );
    let _ = s
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\ncontent-type: text/html\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
    let _ = s.shutdown().await;
}

/// Checks an ID token as OpenID Connect asks: RS256 signature by one of
/// `keys`, issuer, audience, expiry and nonce. `None` when any fails.
fn check_id_token(
    token: &str,
    keys: &Value,
    issuer: &str,
    client: &str,
    nonce: &str,
    now: u64,
) -> Option<Identity> {
    let (signed, signature) = token.rsplit_once('.')?;
    let (head, claims) = signed.split_once('.')?;
    let part = |p: &str| -> Option<Value> {
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(p).ok()?).ok()
    };
    let head = part(head)?;
    if head.get("alg")?.as_str()? != "RS256" {
        return None;
    }
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    let verified = keys
        .get("keys")?
        .as_array()?
        .iter()
        .filter(|k| k.get("kty").and_then(Value::as_str) == Some("RSA"))
        .filter(|k| head.get("kid").is_none() || k.get("kid") == head.get("kid"))
        .any(|k| {
            let number = |name: &str| {
                let n = URL_SAFE_NO_PAD.decode(k.get(name)?.as_str()?).ok()?;
                // Without leading zeros, as the library asks.
                Some(n.into_iter().skip_while(|b| *b == 0).collect::<Vec<u8>>())
            };
            let (Some(n), Some(e)) = (number("n"), number("e")) else {
                return false;
            };
            RsaPublicKeyComponents { n, e }
                .verify(&RSA_PKCS1_2048_8192_SHA256, signed.as_bytes(), &signature)
                .is_ok()
        });
    let claims = part(claims)?;
    let text = |name: &str| claims.get(name).and_then(Value::as_str);
    let for_us = match claims.get("aud")? {
        Value::String(a) => a == client,
        Value::Array(a) => a.iter().any(|a| a.as_str() == Some(client)),
        _ => false,
    };
    // A minute for clocks that differ.
    let fresh = claims.get("exp")?.as_u64()? + 60 > now;
    (verified && for_us && fresh && text("iss") == Some(issuer) && text("nonce") == Some(nonce))
        .then(|| {
            Some(Identity {
                subject: text("sub")?.to_owned(),
                email: text("email").unwrap_or_default().to_owned(),
            })
        })?
}

/// An error's code and words, in the shapes OpenAI sends.
fn error_of(body: &Value) -> (String, String) {
    let first = |at: &[&str]| -> String {
        at.iter()
            .find_map(|p| body.pointer(p).and_then(Value::as_str))
            .unwrap_or_default()
            .chars()
            .take(MAX_ERROR)
            .collect()
    };
    (
        first(&["/error/code", "/code", "/error"]),
        first(&[
            "/error/message",
            "/error_description",
            "/message",
            "/detail",
        ]),
    )
}

fn failure(status: StatusCode, body: &Value, model: &str) -> AdviceError {
    let (code, said) = error_of(body);
    match code.as_str() {
        "subscription_sharing_user_not_eligible" => return AdviceError::NoPlanUse,
        "subscription_sharing_usage_limit_exceeded" => return AdviceError::PlanLimit,
        "subscription_sharing_invalid_user" => return AdviceError::SignedOut,
        "model_not_found" => return AdviceError::ModelNotFound(model.to_owned()),
        _ => {}
    }
    match status {
        StatusCode::UNAUTHORIZED => AdviceError::SignedOut,
        StatusCode::TOO_MANY_REQUESTS => AdviceError::RateLimited,
        _ if !said.is_empty() => AdviceError::Other(said),
        _ if !code.is_empty() => AdviceError::Other(code),
        _ => other(status),
    }
}

fn listed_models(body: &Value) -> Vec<(String, bool)> {
    body.get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("visibility").and_then(Value::as_str) == Some("list"))
        .filter_map(|m| {
            let slug = m.get("slug").and_then(Value::as_str)?;
            // Said only when a model can't.
            let vision = m
                .get("input_modalities")
                .and_then(Value::as_array)
                .is_none_or(|a| a.iter().any(|x| x.as_str() == Some("image")));
            Some((slug.to_owned(), vision))
        })
        .collect()
}

/// One model on the signed-in account.
pub struct Provider {
    gpt: ChatGpt,
    secrets: Arc<Store>,
    model: String,
    vision: bool,
}

impl Provider {
    async fn ask(
        &self,
        ctx: &AdviceContext,
        images: &[Image],
        schema: bool,
    ) -> Result<String, Failed> {
        let bearer = self.gpt.bearer(&self.secrets).await?;
        let mut content = vec![json!({"type": "input_text", "text": context_text(ctx)})];
        if self.vision {
            content.extend(images.iter().map(|i| {
                let url = format!("data:image/png;base64,{}", STANDARD.encode(&i.png));
                json!({"type": "input_image", "image_url": url})
            }));
        }
        // The plan route takes no other settings (OpenAI's "Preview
        // limitations"), and only unstored, streamed answers.
        let (instructions, format) = if schema {
            (
                INSTRUCTIONS.to_owned(),
                json!({
                    "type": "json_schema", "name": "print_advice", "strict": true,
                    "schema": answer_schema(),
                }),
            )
        } else {
            (
                format!("{INSTRUCTIONS}\nThe JSON schema:\n{}", answer_schema()),
                json!({"type": "text"}),
            )
        };
        let body = json!({
            "model": self.model,
            "instructions": instructions,
            "input": [{"type": "message", "role": "user", "content": content}],
            "text": {"format": format},
            "store": false,
            "stream": true,
        });
        let resp = self
            .gpt
            .http
            .post(format!("{}/responses", self.gpt.api))
            .bearer_auth(bearer)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| transport(&self.gpt.api, &e))?;
        let status = resp.status();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| transport(&self.gpt.api, &e))?;
        if !status.is_success() {
            let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let about_text = ["/error/param", "/param"]
                .iter()
                .find_map(|p| body.pointer(p).and_then(Value::as_str))
                .is_some_and(|p| p.starts_with("text"));
            return Err(Failed {
                error: failure(status, &body, &self.model),
                no_schema: status == StatusCode::BAD_REQUEST && about_text,
            });
        }
        Ok(streamed_text(
            &String::from_utf8_lossy(&bytes),
            &self.model,
        )?)
    }
}

/// A failed question.
struct Failed {
    error: AdviceError,
    /// The plan route turned down the answer's schema.
    no_schema: bool,
}

impl From<AdviceError> for Failed {
    fn from(error: AdviceError) -> Failed {
        Failed {
            error,
            no_schema: false,
        }
    }
}

/// The text of a streamed answer. Only a stream that says it completed
/// counts.
fn streamed_text(stream: &str, model: &str) -> Result<String, AdviceError> {
    let mut text = String::new();
    for line in stream.lines() {
        let Some(v) = line
            .strip_prefix("data:")
            .and_then(|d| serde_json::from_str::<Value>(d.trim()).ok())
        else {
            continue;
        };
        match v.get("type").and_then(Value::as_str).unwrap_or_default() {
            "response.output_text.delta" => {
                text.push_str(v.get("delta").and_then(Value::as_str).unwrap_or_default());
            }
            "response.refusal.delta" | "response.refusal.done" => {
                return Err(AdviceError::Refused);
            }
            "response.completed" if !text.trim().is_empty() => return Ok(text),
            "response.failed" => {
                let inner = v.get("response").unwrap_or(&Value::Null);
                return Err(failure(StatusCode::BAD_GATEWAY, inner, model));
            }
            "error" => return Err(failure(StatusCode::BAD_GATEWAY, &v, model)),
            _ => {}
        }
    }
    Err(AdviceError::BadAnswer)
}

impl AdviceProvider for Provider {
    fn label(&self) -> String {
        self.model.clone()
    }

    fn reads_images(&self) -> bool {
        self.vision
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::advice::test_http::{ctx, serve};
    use crate::backup::secrets::MemoryBackend;
    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::rsa::{KeyPair, KeySize, PublicKeyComponents};
    use aws_lc_rs::signature::{KeyPair as _, RSA_PKCS1_SHA256};

    /// An RSA key and its public half as OpenAI publishes them.
    struct Signer(KeyPair);

    impl Signer {
        fn new() -> Signer {
            Signer(KeyPair::generate(KeySize::Rsa2048).unwrap())
        }

        fn keys(&self) -> Value {
            let c: PublicKeyComponents<Vec<u8>> = self.0.public_key().into();
            json!({"keys": [{"kty": "RSA", "kid": "1",
                "n": URL_SAFE_NO_PAD.encode(&c.n), "e": URL_SAFE_NO_PAD.encode(&c.e)}]})
        }

        fn sign(&self, claims: &Value) -> String {
            let b = |v: &Value| URL_SAFE_NO_PAD.encode(v.to_string());
            let signed = format!("{}.{}", b(&json!({"alg": "RS256", "kid": "1"})), b(claims));
            let mut sig = vec![0; self.0.public_modulus_len()];
            self.0
                .sign(
                    &RSA_PKCS1_SHA256,
                    &SystemRandom::new(),
                    signed.as_bytes(),
                    &mut sig,
                )
                .unwrap();
            format!("{signed}.{}", URL_SAFE_NO_PAD.encode(sig))
        }
    }

    fn store() -> Arc<Store> {
        Arc::new(Store::with_backend(Some(
            Arc::new(MemoryBackend::default()),
        )))
    }

    fn query(url: &str) -> std::collections::HashMap<String, String> {
        Url::parse(url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect()
    }

    fn param(request: &str, name: &str) -> Option<String> {
        let body = request.split_once("\r\n\r\n")?.1;
        query(&format!("http://x/?{body}")).remove(name)
    }

    fn done(text: &str) -> String {
        format!(
            "event: x\ndata: {}\n\ndata: {}\n\n",
            json!({"type": "response.output_text.delta", "delta": text}),
            json!({"type": "response.completed"})
        )
    }

    /// A stand-in for OpenAI. `limit` turns answers down.
    struct OpenAi {
        url: String,
        seen: Arc<Mutex<Vec<String>>>,
        nonce: Arc<Mutex<String>>,
        subject: Arc<Mutex<String>>,
    }

    impl OpenAi {
        async fn start(scope: &'static str, expires_in: u64) -> OpenAi {
            let nonce = Arc::new(Mutex::new(String::new()));
            let subject = Arc::new(Mutex::new("user-1".to_owned()));
            let base = Arc::new(Mutex::new(String::new()));
            let signer = Signer::new();
            let (n, b, sub) = (nonce.clone(), base.clone(), subject.clone());
            let mut turn = 0;
            let (url, seen) = serve(move |req| {
                let path = req.split(' ').nth(1).unwrap_or_default();
                let base = b.lock().unwrap().clone();
                match path {
                    "/api/accounts/oauth/token" => {
                        turn += 1;
                        let id = signer.sign(&json!({
                            "iss": base, "aud": "oaiapp_1", "exp": now() + 600,
                            "nonce": *n.lock().unwrap(), "sub": *sub.lock().unwrap(),
                            "email": "max@example.org",
                        }));
                        (200, json!({
                            "access_token": format!("access-{turn}"),
                            "refresh_token": format!("refresh-{turn}"),
                            "id_token": id, "expires_in": expires_in, "scope": scope,
                        }).to_string())
                    }
                    "/.well-known/jwks.json" => (200, signer.keys().to_string()),
                    "/.well-known/openid-configuration" => (
                        200,
                        json!({"revocation_endpoint": format!("{base}/revoke")}).to_string(),
                    ),
                    "/revoke" => (200, String::new()),
                    "/models" => (200, json!({"models": [
                        {"slug": "gpt-a", "visibility": "list"},
                        {"slug": "gpt-text", "visibility": "list", "input_modalities": ["text"]},
                        {"slug": "gpt-old", "visibility": "hide"},
                    ]}).to_string()),
                    "/responses" => (200, done("{}")),
                    _ => (404, String::new()),
                }
            })
            .await;
            *base.lock().unwrap() = url.clone();
            OpenAi {
                url,
                seen,
                nonce,
                subject,
            }
        }

        fn chatgpt(&self) -> ChatGpt {
            ChatGpt::at(&self.url, &self.url, 0)
        }

        /// Signs in, with a browser that comes back with `extra`.
        async fn sign_in(
            &self,
            gpt: &ChatGpt,
            secrets: &Store,
            extra: &str,
        ) -> (Result<String, AdviceError>, String) {
            let page = Arc::new(Mutex::new(String::new()));
            let (shown, nonce, extra) = (page.clone(), self.nonce.clone(), extra.to_owned());
            let r = gpt
                .sign_in(secrets, move |url| {
                    let q = query(&url);
                    *shown.lock().unwrap() = url;
                    *nonce.lock().unwrap() = q["nonce"].clone();
                    tokio::spawn(async move {
                        let back = &q["redirect_uri"];
                        // A stranger without the state changes nothing.
                        let bad = format!("{back}?code=evil&state=guess");
                        assert_eq!(reqwest::get(bad).await.unwrap().status(), 404);
                        let good = format!("{back}?{extra}&state={}", q["state"]);
                        assert!(reqwest::get(good).await.unwrap().status().is_success());
                    });
                    Ok(())
                })
                .await;
            let page = page.lock().unwrap().clone();
            (r, page)
        }

        fn to(&self, path: &str) -> Vec<String> {
            let seen = self.seen.lock().unwrap();
            let at = format!(" {path} ");
            seen.iter().filter(|r| r.contains(&at)).cloned().collect()
        }
    }

    #[tokio::test]
    async fn signs_in_asks_and_signs_out() {
        let ai = OpenAi::start(SCOPES, 3600).await;
        let (gpt, secrets) = (ai.chatgpt(), store());
        assert_eq!(account(&secrets), None);
        let (r, page) = ai
            .sign_in(&gpt, &secrets, "code=c1&client_id=oaiapp_1")
            .await;
        assert_eq!(r.unwrap(), "max@example.org");
        let q = query(&page);
        assert_eq!(q["client_id"], NEW_CLIENT);
        assert_eq!(q["agent_name_hint"], "Printdex");
        assert!(q["redirect_uri"].starts_with("http://127.0.0.1:"));
        assert_eq!(account(&secrets), Some(("max@example.org".into(), true)));
        // The code was proven with the verifier behind the page's challenge.
        let exchange = ai.to("/api/accounts/oauth/token")[0].clone();
        assert_eq!(param(&exchange, "code").unwrap(), "c1");
        assert_eq!(param(&exchange, "client_id").unwrap(), "oaiapp_1");
        let verifier = param(&exchange, "code_verifier").unwrap();
        assert_eq!(
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier)),
            q["code_challenge"]
        );

        assert_eq!(
            gpt.models(&secrets).await.unwrap(),
            vec![("gpt-a".into(), true), ("gpt-text".into(), false)]
        );
        let p = gpt.provider(secrets.clone(), "gpt-a".into(), true);
        let png = Image { png: vec![1, 2, 3] };
        assert_eq!(p.advise(&ctx(), &[png]).await.unwrap(), "{}");
        let asked = ai.to("/responses")[0].clone();
        assert!(
            asked
                .to_lowercase()
                .contains("authorization: bearer access-1")
        );
        let body: Value = serde_json::from_str(asked.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["text"]["format"]["schema"], answer_schema());
        assert_eq!(
            body["input"][0]["content"][1]["image_url"],
            "data:image/png;base64,AQID"
        );

        gpt.sign_out(&secrets).await.unwrap();
        assert_eq!(param(&ai.to("/revoke")[0], "token").unwrap(), "refresh-1");
        assert_eq!(account(&secrets), Some(("max@example.org".into(), false)));
        assert_eq!(gpt.models(&secrets).await, Err(AdviceError::SignedOut));

        // Signing in again keeps the issued client and this computer's id.
        let (r, again) = ai.sign_in(&gpt, &secrets, "code=c2").await;
        r.unwrap();
        let again = query(&again);
        assert_eq!(again["client_id"], "oaiapp_1");
        assert_eq!(again["ext_agent_host_id"], q["ext_agent_host_id"]);
        assert!(!again.contains_key("agent_name_hint"));

        // Another account needs its own client id.
        gpt.sign_out(&secrets).await.unwrap();
        *ai.subject.lock().unwrap() = "user-2".into();
        assert!(ai.sign_in(&gpt, &secrets, "code=c3").await.0.is_err());
        assert!(!account(&secrets).unwrap().1);
        forget_account(&secrets);
        assert_eq!(account(&secrets), None);
        let (r, other) = ai
            .sign_in(&gpt, &secrets, "code=c4&client_id=oaiapp_1")
            .await;
        r.unwrap();
        assert_eq!(query(&other)["ext_agent_host_id"], q["ext_agent_host_id"]);
    }

    #[tokio::test]
    async fn refreshes_an_old_token_once_and_keeps_the_new_one() {
        // Every token is already too old, except within one wait for it.
        let ai = OpenAi::start(SCOPES, 1).await;
        let (gpt, secrets) = (ai.chatgpt(), store());
        ai.sign_in(&gpt, &secrets, "code=c&client_id=oaiapp_1")
            .await
            .0
            .unwrap();
        gpt.models(&secrets).await.unwrap();
        gpt.models(&secrets).await.unwrap();
        let asked: Vec<_> = ai
            .to("/api/accounts/oauth/token")
            .iter()
            .filter_map(|r| param(r, "refresh_token"))
            .collect();
        assert_eq!(asked, ["refresh-1", "refresh-2"]);
        assert_eq!(secrets.get(REFRESH_SLOT).unwrap(), "refresh-3");
    }

    #[tokio::test]
    async fn no_plan_scope_is_no_plan_use() {
        let ai = OpenAi::start("openid email", 3600).await;
        let (gpt, secrets) = (ai.chatgpt(), store());
        let (r, _) = ai
            .sign_in(&gpt, &secrets, "code=c&client_id=oaiapp_1")
            .await;
        assert_eq!(r, Err(AdviceError::NoPlanUse));
        assert!(!account(&secrets).unwrap().1);
    }

    #[tokio::test]
    async fn declining_in_the_browser_is_declined() {
        let ai = OpenAi::start(SCOPES, 3600).await;
        let (r, _) = ai
            .sign_in(&ai.chatgpt(), &store(), "error=access_denied")
            .await;
        assert_eq!(r, Err(AdviceError::Declined));
        assert!(ai.to("/api/accounts/oauth/token").is_empty());
    }

    #[tokio::test]
    async fn an_ended_sign_in_is_forgotten_but_an_outage_is_not() {
        for (status, body, left) in [
            (400, r#"{"error":"invalid_grant"}"#, false),
            (503, "{}", true),
        ] {
            let (url, _) = serve(move |_| (status, body.to_owned())).await;
            let secrets = store();
            Account {
                client: Some("c".into()),
                ..Account::load(&secrets)
            }
            .save(&secrets);
            secrets.set(REFRESH_SLOT, "r", true);
            let r = ChatGpt::at(&url, &url, 0).models(&secrets).await;
            assert_eq!(r == Err(AdviceError::SignedOut), !left, "{r:?}");
            assert_eq!(secrets.get(REFRESH_SLOT).is_some(), left);
        }
    }

    #[test]
    fn identity_needs_every_claim_and_the_signature() {
        let s = Signer::new();
        let good = json!({"iss": "i", "aud": ["c"], "exp": 1000, "nonce": "n", "sub": "u"});
        let ok = |claims: &Value, keys: &Value| {
            check_id_token(&s.sign(claims), keys, "i", "c", "n", 900).is_some()
        };
        assert!(ok(&good, &s.keys()));
        assert!(!ok(&good, &Signer::new().keys()), "another key");
        for (claim, bad) in [
            ("iss", json!("x")),
            ("aud", json!("x")),
            ("exp", json!(100)),
            ("nonce", json!("x")),
        ] {
            let mut claims = good.clone();
            claims[claim] = bad;
            assert!(!ok(&claims, &s.keys()), "{claim}");
        }
        let unsigned = format!(
            "{}.{}.",
            URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#),
            URL_SAFE_NO_PAD.encode(good.to_string())
        );
        assert!(check_id_token(&unsigned, &s.keys(), "i", "c", "n", 900).is_none());
    }

    #[test]
    fn only_a_completed_stream_counts() {
        assert_eq!(streamed_text(&done("hi"), "m").unwrap(), "hi");
        let cut = done("hi").replace("response.completed", "x");
        assert_eq!(streamed_text(&cut, "m"), Err(AdviceError::BadAnswer));
        let limit = format!(
            "data: {}\n",
            json!({"type": "response.failed", "response": {"error": {
                "code": "subscription_sharing_usage_limit_exceeded", "message": "x"}}})
        );
        assert_eq!(streamed_text(&limit, "m"), Err(AdviceError::PlanLimit));
    }

    #[test]
    fn failures_by_code() {
        let f = |status, code: &str| {
            failure(
                status,
                &json!({"error": {"code": code, "message": "said"}}),
                "m",
            )
        };
        let code = "subscription_sharing_user_not_eligible";
        assert_eq!(f(StatusCode::FORBIDDEN, code), AdviceError::NoPlanUse);
        assert_eq!(f(StatusCode::UNAUTHORIZED, ""), AdviceError::SignedOut);
        assert_eq!(
            f(StatusCode::SERVICE_UNAVAILABLE, "x"),
            AdviceError::Other("said".into())
        );
    }
}
