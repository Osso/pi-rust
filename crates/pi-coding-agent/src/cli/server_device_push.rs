//! Content-free FCM wake-ups for paired devices: settings, change detection, coalescing, and delivery.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use pi_ai::request::{Fetch, HttpRequest, read_body_text};
use pi_ai::utils::provider_retry::ProviderErrorHeaders;
use pi_ai::utils::retry_after::get_retry_after_ms;
use pi_js_compat::js_json::{self, JsString, JsValue};
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::server_command::ServerState;
use super::server_devices::{DeviceRegistry, PushTarget};

const FCM_ENDPOINT: &str = "https://fcm.googleapis.com";
/// Tests point FCM at a local mock; the token endpoint always comes from the key file.
const FCM_ENDPOINT_ENV: &str = "PI_FCM_ENDPOINT";
const FCM_SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const JWT_GRANT_TYPE: &str = "urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer";
const ASSERTION_LIFETIME_SECS: u64 = 3600;
const TOKEN_REFRESH_MARGIN: Duration = Duration::from_secs(60);
const COALESCE_WINDOW: Duration = Duration::from_secs(10);
const MAX_ATTEMPTS: u32 = 3;
const FIRST_RETRY_DELAY: Duration = Duration::from_millis(500);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);
/// FCM error codes meaning the installation ID will never work again.
const DEAD_TOKEN_CODES: [&str; 2] = ["UNREGISTERED", "INVALID_ARGUMENT"];
const NOT_FOUND_STATUS: u16 = 404;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PushKind {
    Question,
    AskAnswer,
}

impl PushKind {
    const ALL: [Self; 2] = [Self::Question, Self::AskAnswer];

    fn as_str(self) -> &'static str {
        match self {
            Self::Question => "question",
            Self::AskAnswer => "ask_answer",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PushSettings {
    service_account_file: PathBuf,
}

#[derive(Deserialize)]
struct ServiceAccountFile {
    project_id: String,
    client_email: String,
    private_key: String,
    token_uri: String,
}

/// A Google service-account key loaded from `server.push.serviceAccountFile`.
pub(super) struct ServiceAccount {
    project_id: String,
    client_email: String,
    token_uri: String,
    key: RsaKeyPair,
}

impl ServiceAccount {
    /// Loads `server.push`; absent means no pushes.
    pub fn read_setting(value: Option<&JsValue>) -> Result<Option<Self>, JsString> {
        let Some(value) = value else { return Ok(None) };
        Self::load(value)
            .map(Some)
            .map_err(|error| format!("server.push: {error}").into())
    }

    fn load(value: &JsValue) -> Result<Self, String> {
        let settings: PushSettings = js_json::from_value(value).map_err(|error| error.to_string())?;
        let path = settings.service_account_file;
        if !path.is_absolute() {
            return Err("serviceAccountFile must be an absolute path".into());
        }
        let text = std::fs::read_to_string(&path).map_err(|error| format!("reading {}: {error}", path.display()))?;
        let file: ServiceAccountFile = serde_json::from_str(&text)
            .map_err(|error| format!("{} is not a service-account key: {error}", path.display()))?;
        let key = decode_private_key(&file.private_key)
            .ok_or_else(|| format!("{} has an invalid private_key", path.display()))?;
        url::Url::parse(&file.token_uri)
            .map_err(|error| format!("{} has an invalid token_uri: {error}", path.display()))?;
        Ok(Self {
            project_id: file.project_id,
            client_email: file.client_email,
            token_uri: file.token_uri,
            key,
        })
    }

    /// RS256 JWT asking the token endpoint for an FCM access token.
    fn sign_assertion(&self, issued_at: u64) -> Result<String, aws_lc_rs::error::Unspecified> {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = serde_json::json!({
            "iss": self.client_email,
            "scope": FCM_SCOPE,
            "aud": self.token_uri,
            "iat": issued_at,
            "exp": issued_at + ASSERTION_LIFETIME_SECS,
        });
        let signing_input = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut signature,
        )?;
        Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}

/// Google keys carry an unencrypted PKCS#8 PEM block.
fn decode_private_key(pem: &str) -> Option<RsaKeyPair> {
    let body = pem
        .trim()
        .strip_prefix("-----BEGIN PRIVATE KEY-----")?
        .strip_suffix("-----END PRIVATE KEY-----")?;
    let base64: String = body.split_whitespace().collect();
    let der = STANDARD.decode(base64).ok()?;
    RsaKeyPair::from_pkcs8(&der).ok()
}

/// Cheap handle for requesting a push from synchronous daemon code.
#[derive(Clone)]
pub(super) struct PushNotifier(mpsc::UnboundedSender<PushKind>);

impl PushNotifier {
    pub fn notify(&self, kind: PushKind) {
        // The sender task only stops at daemon shutdown.
        let _ = self.0.send(kind);
    }
}

/// Requests from [`PushNotifier`] waiting for the sender task.
pub(super) struct PushQueue {
    account: ServiceAccount,
    requests: mpsc::UnboundedReceiver<PushKind>,
}

pub(super) fn open_push_queue(account: ServiceAccount) -> (PushNotifier, PushQueue) {
    let (sender, requests) = mpsc::unbounded_channel();
    (PushNotifier(sender), PushQueue { account, requests })
}

/// Pushable question ids and open user-to-agent questions seen in the previous local poll.
/// Questions already pending when the daemon starts count as newly visible.
#[derive(Default)]
pub(super) struct LocalPushTriggers {
    visible_questions: HashSet<JsString>,
    open_asks: HashSet<i64>,
}

pub(super) struct LocalChanges {
    pub question_became_visible: bool,
    /// User-to-agent questions that left the `open` state since the last poll.
    pub closed_asks: Vec<i64>,
}

impl LocalPushTriggers {
    pub fn observe<'a>(
        &mut self,
        questions: impl Iterator<Item = &'a JsValue>,
        open_asks: HashSet<i64>,
    ) -> LocalChanges {
        let visible: HashSet<JsString> = questions
            .filter(|q| is_user_visible(q))
            .filter_map(question_id)
            .collect();
        let previous_visible = std::mem::replace(&mut self.visible_questions, visible);
        let previous_asks = std::mem::replace(&mut self.open_asks, open_asks);
        LocalChanges {
            question_became_visible: !self.visible_questions.is_subset(&previous_visible),
            closed_asks: previous_asks.difference(&self.open_asks).copied().collect(),
        }
    }
}

/// Visible questions relayed from linked spokes, keyed by `(hostId, questionId)`.
#[derive(Default)]
pub(super) struct RelayedPushTriggers {
    visible: HashSet<(JsString, JsString)>,
}

impl RelayedPushTriggers {
    /// Returns true when a relayed `question_updated` event makes a question newly visible.
    pub fn observe(&mut self, frame: &JsValue) -> bool {
        let is_question_event = frame
            .get("type")
            .and_then(JsValue::as_string)
            .is_some_and(|kind| kind == "question_updated");
        let host = frame.get("hostId").and_then(JsValue::as_string);
        let question = frame.get("question");
        let (true, Some(host), Some(question)) = (is_question_event, host, question) else {
            return false;
        };
        let Some(id) = question_id(question) else { return false };
        let key = (host.clone(), id);
        if is_user_visible(question) {
            self.visible.insert(key)
        } else {
            self.visible.remove(&key);
            false
        }
    }
}

/// A question the user sees in `list_questions`: pending, answerable, and not held for Supervisor review.
fn is_user_visible(question: &JsValue) -> bool {
    let text = |key| question.get(key).and_then(JsValue::as_string);
    let pending = text("state").is_some_and(|state| state == "pending");
    let answerable = question.get("answerable") == Some(&JsValue::Bool(true));
    let reviewed = text("review").is_some_and(|review| review == "none" || review == "escalated");
    pending && answerable && reviewed
}

fn question_id(question: &JsValue) -> Option<JsString> {
    question.get("questionId").and_then(JsValue::as_string).cloned()
}

/// When each kind was last sent and whether a request arrived inside its window.
#[derive(Default, Clone, Copy)]
struct CoalesceWindow {
    last_sent: Option<Instant>,
    pending: bool,
}

#[derive(Default)]
struct CoalesceWindows([CoalesceWindow; 2]);

impl CoalesceWindows {
    fn window(&mut self, kind: PushKind) -> &mut CoalesceWindow {
        &mut self.0[kind as usize]
    }

    /// Returns true when `kind` may be sent now; otherwise it is sent when its window ends.
    fn request(&mut self, kind: PushKind, now: Instant) -> bool {
        let window = self.window(kind);
        let open = window.last_sent.is_some_and(|sent| now < sent + COALESCE_WINDOW);
        if open {
            window.pending = true;
        } else {
            *window = CoalesceWindow {
                last_sent: Some(now),
                pending: false,
            };
        }
        !open
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.0
            .iter()
            .filter(|window| window.pending)
            .filter_map(|window| window.last_sent)
            .map(|sent| sent + COALESCE_WINDOW)
            .min()
    }

    fn take_due(&mut self, now: Instant) -> Vec<PushKind> {
        PushKind::ALL
            .into_iter()
            .filter(|kind| {
                let window = self.window(*kind);
                let due = window.pending && window.last_sent.is_some_and(|sent| now >= sent + COALESCE_WINDOW);
                if due {
                    *window = CoalesceWindow {
                        last_sent: Some(now),
                        pending: false,
                    };
                }
                due
            })
            .collect()
    }
}

/// Coalesces push requests and sends each due kind to every device with a token.
pub(super) async fn run_push_sender(queue: PushQueue, state: Arc<ServerState>) {
    let PushQueue { account, mut requests } = queue;
    let client = Arc::new(FcmClient::new(account));
    let mut windows = CoalesceWindows::default();
    loop {
        let deadline = windows.next_deadline();
        let due = tokio::select! {
            request = requests.recv() => match request {
                Some(kind) if windows.request(kind, Instant::now()) => vec![kind],
                Some(_) => Vec::new(),
                None => break,
            },
            () = sleep_until(deadline) => windows.take_due(Instant::now()),
        };
        for kind in due {
            tokio::spawn(send_to_devices(Arc::clone(&client), Arc::clone(&state), kind));
        }
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn send_to_devices(client: Arc<FcmClient>, state: Arc<ServerState>, kind: PushKind) {
    let Some(registry) = state.devices.as_ref() else { return };
    let sends = registry
        .read_push_targets()
        .into_iter()
        .map(|target| send_to_device(&client, registry, kind, target));
    futures_util::future::join_all(sends).await;
}

async fn send_to_device(client: &FcmClient, registry: &DeviceRegistry, kind: PushKind, target: PushTarget) {
    let Err(failure) = client.send(kind, &target.token).await else {
        return;
    };
    eprintln!(
        "pi server push: {} push to {} failed: {failure}",
        kind.as_str(),
        target.fingerprint
    );
    if let SendFailure::Status { dead_token: true, .. } = failure
        && let Err(error) = registry.clear_push_token(&target)
    {
        eprintln!("pi server push: clearing the token of {}: {error}", target.fingerprint);
    }
}

enum SendFailure {
    Status { status: u16, dead_token: bool },
    Transport(String),
    AccessToken(String),
}

impl std::fmt::Display for SendFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status { status, .. } => write!(formatter, "HTTP {status}"),
            Self::Transport(error) => write!(formatter, "transport error: {error}"),
            Self::AccessToken(error) => write!(formatter, "access token: {error}"),
        }
    }
}

struct AccessToken {
    value: String,
    refresh_at: Instant,
}

struct HttpReply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpReply {
    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn is_retryable(&self) -> bool {
        self.status == 429 || self.status >= 500
    }
}

struct FcmClient {
    account: ServiceAccount,
    messages_url: String,
    fetch: Arc<dyn Fetch>,
    access_token: tokio::sync::Mutex<Option<AccessToken>>,
}

impl FcmClient {
    fn new(account: ServiceAccount) -> Self {
        let endpoint = pi_js_compat::process_env::get(FCM_ENDPOINT_ENV).unwrap_or_else(|| FCM_ENDPOINT.to_owned());
        let messages_url = format!("{endpoint}/v1/projects/{}/messages:send", account.project_id);
        Self {
            account,
            messages_url,
            fetch: pi_ai::http::default_fetch(),
            access_token: tokio::sync::Mutex::new(None),
        }
    }

    async fn send(&self, kind: PushKind, device_token: &str) -> Result<(), SendFailure> {
        let access_token = self.read_access_token().await?;
        let request = HttpRequest {
            method: "POST".into(),
            url: self.messages_url.clone(),
            headers: vec![
                ("authorization".into(), format!("Bearer {access_token}")),
                ("content-type".into(), "application/json".into()),
            ],
            body: Some(fcm_message(kind, device_token)),
        };
        let reply = send_with_retry(self.fetch.as_ref(), request).await?;
        if reply.is_success() {
            return Ok(());
        }
        Err(SendFailure::Status {
            status: reply.status,
            dead_token: reports_dead_token(&reply),
        })
    }

    /// Reuses the cached access token until 60 s before it expires.
    async fn read_access_token(&self) -> Result<String, SendFailure> {
        let mut cached = self.access_token.lock().await;
        if let Some(token) = cached.as_ref().filter(|token| Instant::now() < token.refresh_at) {
            return Ok(token.value.clone());
        }
        let token = self.fetch_access_token().await?;
        let value = token.value.clone();
        *cached = Some(token);
        Ok(value)
    }

    async fn fetch_access_token(&self) -> Result<AccessToken, SendFailure> {
        let requested_at = Instant::now();
        let issued_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        let assertion = self
            .account
            .sign_assertion(issued_at)
            .map_err(|_| SendFailure::AccessToken("could not sign the service-account assertion".into()))?;
        let request = HttpRequest {
            method: "POST".into(),
            url: self.account.token_uri.clone(),
            headers: vec![("content-type".into(), "application/x-www-form-urlencoded".into())],
            body: Some(format!("grant_type={JWT_GRANT_TYPE}&assertion={assertion}").into_bytes()),
        };
        let reply = send_with_retry(self.fetch.as_ref(), request).await?;
        if !reply.is_success() {
            return Err(SendFailure::AccessToken(format!("HTTP {}", reply.status)));
        }
        let granted: GrantedToken = serde_json::from_str(&reply.body)
            .map_err(|error| SendFailure::AccessToken(format!("invalid token response: {error}")))?;
        let lifetime = Duration::from_secs(granted.expires_in).saturating_sub(TOKEN_REFRESH_MARGIN);
        Ok(AccessToken {
            value: granted.access_token,
            refresh_at: requested_at + lifetime,
        })
    }
}

#[derive(Deserialize)]
struct GrantedToken {
    access_token: String,
    expires_in: u64,
}

/// Data-only message to an FCM installation ID: Google learns that something changed, nothing else.
fn fcm_message(kind: PushKind, installation_id: &str) -> Vec<u8> {
    let kind = kind.as_str();
    let message = serde_json::json!({"message":{
        "fid": installation_id,
        "data": {"kind": kind},
        "android": {"priority": "high", "collapse_key": kind, "ttl": "3600s"},
    }});
    message.to_string().into_bytes()
}

/// FCM reports a dead installation ID as `UNREGISTERED` or `INVALID_ARGUMENT`, or as 404 `NOT_FOUND`.
fn reports_dead_token(reply: &HttpReply) -> bool {
    let Ok(body) = serde_json::from_str::<serde_json::Value>(&reply.body) else {
        return false;
    };
    let error = &body["error"];
    let not_found = reply.status == NOT_FOUND_STATUS && error["status"] == "NOT_FOUND";
    let details = error["details"].as_array().map(Vec::as_slice).unwrap_or_default();
    let dead_code = details
        .iter()
        .filter_map(|detail| detail["errorCode"].as_str())
        .any(|code| DEAD_TOKEN_CODES.contains(&code));
    not_found || dead_code
}

/// Sends `request`, retrying transport errors, 429 and 5xx up to [`MAX_ATTEMPTS`] times.
async fn send_with_retry(fetch: &dyn Fetch, request: HttpRequest) -> Result<HttpReply, SendFailure> {
    let mut attempt = 1;
    loop {
        let result = send_once(fetch, request.clone()).await;
        let delay = match &result {
            Ok(reply) if reply.is_retryable() => Some(retry_after(reply).unwrap_or_else(|| backoff(attempt))),
            Ok(_) => None,
            Err(_) => Some(backoff(attempt)),
        };
        match delay {
            Some(delay) if attempt < MAX_ATTEMPTS => {
                tokio::time::sleep(delay).await;
                attempt += 1;
            }
            _ => return result,
        }
    }
}

async fn send_once(fetch: &dyn Fetch, request: HttpRequest) -> Result<HttpReply, SendFailure> {
    let transport = |error: pi_ai::request::CallbackError| SendFailure::Transport(error.to_string());
    let response = fetch.fetch(request, None).await.map_err(transport)?;
    let status = response.status;
    let headers = response.headers;
    let body = read_body_text(response.body).await.map_err(transport)?;
    Ok(HttpReply { status, headers, body })
}

fn retry_after(reply: &HttpReply) -> Option<Duration> {
    let mut headers = ProviderErrorHeaders::new();
    for (name, value) in &reply.headers {
        headers.insert(name.as_str(), value.as_str());
    }
    let delay_ms = get_retry_after_ms(Some(&headers))?;
    Some(Duration::from_millis(delay_ms as u64).min(MAX_RETRY_DELAY))
}

/// Exponential backoff with up to 50% added jitter.
fn backoff(attempt: u32) -> Duration {
    let base = FIRST_RETRY_DELAY * 2u32.pow(attempt - 1);
    let jitter_ms = getrandom::u64().unwrap_or(0) % (base.as_millis() as u64 / 2 + 1);
    base + Duration::from_millis(jitter_ms)
}
