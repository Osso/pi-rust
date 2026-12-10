//! Subscription usage HTTP and native claimable event handlers.
use super::{
    account_profiles,
    credentials::{AccessToken, DEFAULT_ACCOUNT},
    provider::BridgeProvider,
};
use crate::core::extensions::types::{
    CustomMessageContent, CustomMessagePayload, ExtensionApi, ExtensionCommandContext, ExtensionContext, HandlerError,
    NotifyType,
};
use pi_ai::request::{BoxFuture, Fetch, HttpRequest};
use pi_js_compat::{
    abort::AbortSignal,
    js_json::{self, JsString, JsValue},
};
use std::sync::Arc;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const MAX_ATTEMPTS: usize = 3;
const MAX_WAIT_MS: f64 = 5000.0;
#[derive(Clone)]
pub(super) struct UsageRuntime {
    pub fetch: Arc<dyn Fetch>,
    pub now: Arc<dyn Fn() -> f64 + Send + Sync>,
    pub random: Arc<dyn Fn() -> Result<f64, JsString> + Send + Sync>,
    pub sleep: Arc<dyn Fn(f64) -> BoxFuture<'static, ()> + Send + Sync>,
}
impl Default for UsageRuntime {
    fn default() -> Self {
        Self {
            fetch: pi_ai::http::global_fetch(),
            now: Arc::new(|| pi_ai::request::now_millis() as f64),
            random: Arc::new(|| {
                let bits = getrandom::u64().map_err(|e| JsString::from(e.to_string()))? >> 11;
                Ok(bits as f64 / (1_u64 << 53) as f64)
            }),
            sleep: Arc::new(|delay| {
                Box::pin(async move {
                    tokio::time::sleep(std::time::Duration::from_secs_f64(delay / 1000.0)).await;
                })
            }),
        }
    }
}
#[derive(Clone, Debug)]
pub(super) struct UsageError {
    pub message: JsString,
}
impl UsageError {
    fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
        }
    }
}
#[derive(Clone)]
pub(super) struct UsageAccount {
    pub name: String,
}

fn retry_after_ms(value: &str, now: f64) -> Option<f64> {
    let number = pi_js_compat::js_json::to_js_number(&JsValue::String(value.into())).ok()?;
    if !value.trim().is_empty() && number.is_finite() && number >= 0.0 {
        return Some(number * 1000.0);
    }
    let deadline = pi_js_compat::date::date_parse(value);
    deadline.is_finite().then(|| (deadline - now).max(0.0))
}
fn http_error(status: u16, delay: Option<f64>, now: f64) -> UsageError {
    if status == 401 {
        return UsageError::new("Claude usage HTTP 401: current account OAuth token expired or rejected");
    }
    if status == 403 {
        return UsageError::new(
            "Claude usage HTTP 403: token not authorized to read usage (full Claude subscription login in Pi grants user:profile)",
        );
    }
    let retry = delay
        .map(|d| format!("; retry after {} seconds", (d / 1000.0).ceil()))
        .unwrap_or_default();
    let deadline = delay
        .filter(|d| *d <= 8.64e15 - now)
        .and_then(|d| pi_js_compat::date::to_iso_string_value(now + d).ok())
        .map(|iso| format!(" ({iso})"))
        .unwrap_or_default();
    UsageError::new(format!("Claude usage HTTP {status}{retry}{deadline}"))
}
async fn fetch_response(token: &JsString, runtime: &UsageRuntime) -> Option<pi_ai::request::HttpResponse> {
    let token = pi_ai::request::header_value(&(JsString::from("Bearer ") + token)).ok()?;
    let request = HttpRequest {
        method: "GET".into(),
        url: USAGE_URL.into(),
        headers: vec![
            ("Authorization".into(), token),
            ("anthropic-beta".into(), "oauth-2025-04-20".into()),
        ],
        body: None,
    };
    runtime
        .fetch
        .fetch(request, Some(AbortSignal::timeout(5000.0).ok()?))
        .await
        .ok()
}
async fn read_response(response: pi_ai::request::HttpResponse) -> Result<JsValue, UsageError> {
    let invalid = || UsageError::new("Invalid Claude usage response: expected JSON subscription windows");
    let text = pi_ai::request::read_body_text(response.body)
        .await
        .map_err(|_| invalid())?;
    js_json::parse_lossless(text).map_err(|_| invalid())
}
pub(super) async fn fetch_subscription(token: &JsString, runtime: &UsageRuntime) -> Result<JsValue, UsageError> {
    let deadline = (runtime.now)() + MAX_WAIT_MS;
    for attempt in 0..MAX_ATTEMPTS {
        let backoff = 250.0 * 2_f64.powi(attempt as i32) * (1.0 + (runtime.random)().map_err(UsageError::new)?);
        let response = fetch_response(token, runtime).await;
        if response.as_ref().is_some_and(|r| (200..300).contains(&r.status)) {
            return read_response(response.expect("checked response")).await;
        }
        let now = (runtime.now)();
        let delay = response
            .as_ref()
            .and_then(|r| {
                r.headers
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))
            })
            .and_then(|(_, value)| retry_after_ms(value, now));
        let error = response.as_ref().map_or_else(
            || UsageError::new("Claude usage network request failed after bounded attempts"),
            |r| http_error(r.status, delay, now),
        );
        let transient = response
            .as_ref()
            .is_none_or(|r| r.status == 429 || (500..600).contains(&r.status));
        let wait = backoff.max(delay.unwrap_or(0.0));
        if !transient || now + wait > deadline || attempt + 1 == MAX_ATTEMPTS {
            return Err(error);
        }
        (runtime.sleep)(wait).await;
    }
    Err(UsageError::new("Claude usage request failed"))
}
async fn read_access_token(account: &UsageAccount, bridge: &BridgeProvider) -> Result<JsString, UsageError> {
    let credentials = bridge
        .credentials
        .as_ref()
        .map_err(|error| UsageError::new(error.message.clone()))?;
    match credentials
        .access_token(&account.name)
        .await
        .map_err(|error| UsageError::new(error.message))?
    {
        AccessToken::Ready(token) => Ok(token),
        AccessToken::LoginRequired(message) => Err(UsageError::new(message)),
    }
}
fn window_percent(window: &JsValue) -> Result<f64, UsageError> {
    if window.as_object().is_none() {
        return Err(UsageError::new(
            "Invalid Claude usage response: expected subscription window",
        ));
    }
    window
        .get("utilization")
        .and_then(JsValue::as_f64)
        .filter(|p| p.is_finite() && (0.0..=100.0).contains(p))
        .ok_or_else(|| UsageError::new("Invalid Claude usage response: invalid percent"))
}
fn read_reset(reset: Option<&JsValue>) -> Result<JsValue, UsageError> {
    use std::sync::LazyLock;
    static ISO: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})$")
            .expect("static ISO regex")
    });
    if matches!(reset, Some(JsValue::Null)) {
        return Ok(JsValue::Null);
    }
    let invalid = || UsageError::new("Invalid Claude usage response: invalid reset");
    let text = reset
        .and_then(JsValue::as_string)
        .ok_or_else(invalid)?
        .to_utf8()
        .map_err(|_| invalid())?;
    if !ISO.is_match(&text) {
        return Err(invalid());
    }
    let millis = pi_js_compat::date::date_parse(&text);
    let iso = pi_js_compat::date::to_iso_string_value(millis).map_err(|_| invalid())?;
    Ok(JsValue::String(iso.into()))
}
fn read_window(window: Option<&JsValue>) -> Result<JsValue, UsageError> {
    if matches!(window, Some(JsValue::Null)) {
        return Ok(JsValue::Null);
    }
    let window =
        window.ok_or_else(|| UsageError::new("Invalid Claude usage response: expected subscription window"))?;
    Ok(JsValue::object([
        ("percent", JsValue::Number(window_percent(window)?)),
        ("resetsAt", read_reset(window.get("resets_at"))?),
    ]))
}
fn render_subscription(name: &str, response: &JsValue) -> Result<JsString, UsageError> {
    if response.as_object().is_none() {
        return Err(UsageError::new(
            "Invalid Claude usage response: expected subscription windows",
        ));
    }
    let mut lines: Vec<JsString> = vec![
        format!("Claude account: {name}").into(),
        "Subscription quota (not session token usage)".into(),
    ];
    for (field, label, optional) in [
        ("five_hour", "5-hour", false),
        ("seven_day", "7-day", false),
        ("seven_day_opus", "7-day Opus", true),
        ("seven_day_sonnet", "7-day Sonnet", true),
    ] {
        let window = if optional && response.get(field).is_none() {
            JsValue::Null
        } else {
            read_window(response.get(field))?
        };
        lines.push(render_window_line(label, &window)?);
    }
    Ok(JsString::join(lines, "\n"))
}
/// `window` is a validated window from [`read_window`], or null when unavailable.
fn render_window_line(label: &str, window: &JsValue) -> Result<JsString, UsageError> {
    if matches!(window, JsValue::Null) {
        return Ok(format!("{label}: unavailable").into());
    }
    let percent = window
        .get("percent")
        .and_then(JsValue::as_f64)
        .expect("validated percent");
    let reset = match window.get("resetsAt").and_then(JsValue::as_string) {
        Some(iso) => pi_js_compat::js_format!("resets {} (UTC)", iso),
        None => "reset unavailable".into(),
    };
    Ok(pi_js_compat::js_format!(
        "{}: {}% — {}",
        label,
        pi_js_compat::js_json::to_js_string(&JsValue::Number(percent)).map_err(UsageError::new)?,
        reset
    ))
}
#[derive(Clone)]
pub(super) struct UsageService {
    pub bridge: BridgeProvider,
    pub runtime: UsageRuntime,
}
impl UsageService {
    fn configured_names(&self) -> Result<Option<Vec<String>>, JsString> {
        if self
            .bridge
            .settings
            .get("accountProfiles")
            .is_some_and(|v| v.as_array().is_none())
        {
            return Err("Invalid Claude account profiles configuration".into());
        }
        account_profiles::configured_names(&self.bridge.settings)
            .map_err(|e| e.message)?
            .map(|names| {
                names
                    .iter()
                    .map(|s| s.to_utf8().map_err(|e| e.to_string().into()))
                    .collect()
            })
            .transpose()
    }
    fn current_account(&self) -> Result<Option<UsageAccount>, JsString> {
        if self.configured_names()?.is_none() {
            return Ok(Some(UsageAccount {
                name: DEFAULT_ACCOUNT.into(),
            }));
        }
        let mut accounts = self
            .bridge
            .accounts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let selected = accounts
            .as_mut()
            .map_err(|e| e.message.clone())?
            .as_mut()
            .map(super::account_state::AccountManager::selected_profile)
            .transpose()
            .map_err(|e| e.message)?
            .flatten();
        Ok(selected.map(|name| UsageAccount { name }))
    }
    async fn response(&self, account: &UsageAccount) -> Result<JsValue, UsageError> {
        let token = read_access_token(account, &self.bridge).await?;
        fetch_subscription(&token, &self.runtime).await
    }
    pub async fn all(&self) -> Result<JsValue, JsString> {
        let names = self.configured_names()?;
        let current = self.current_account()?;
        let accounts = match names {
            Some(names) => names.into_iter().map(|name| UsageAccount { name }).collect(),
            None => vec![
                current
                    .clone()
                    .ok_or_else(|| JsString::from("No selected Claude account profile"))?,
            ],
        };
        let mut results = Vec::new();
        for account in accounts {
            let mut row = vec![
                ("account", JsValue::String(account.name.as_str().into())),
                (
                    "selected",
                    JsValue::Bool(current.as_ref().is_some_and(|c| c.name == account.name)),
                ),
            ];
            match self.five_hour_and_weekly(&account).await {
                Ok((five, weekly)) => row.extend([("fiveHour", five), ("weekly", weekly)]),
                Err(e) => row.push(("error", JsValue::String(e.message))),
            }
            results.push(JsValue::object(row));
        }
        Ok(JsValue::Array(results))
    }
    async fn five_hour_and_weekly(&self, account: &UsageAccount) -> Result<(JsValue, JsValue), UsageError> {
        let response = self.response(account).await?;
        if response.as_object().is_none() {
            return Err(UsageError::new(
                "Invalid Claude usage response: expected subscription windows",
            ));
        }
        Ok((
            read_window(response.get("five_hour"))?,
            read_window(response.get("seven_day"))?,
        ))
    }
    pub(super) async fn recheck(&self, model: &str, signal: &AbortSignal) -> Result<(), JsString> {
        let names = self
            .configured_names()?
            .ok_or_else(|| JsString::from(super::account_state::ACCOUNTS_EXHAUSTED))?;
        let mut failures = Vec::new();
        for name in names {
            assert_recheck_active(signal)?;
            let checked_at = (self.runtime.now)() / 1000.0;
            let result = self
                .response(&UsageAccount { name: name.clone() })
                .await
                .and_then(|response| has_capacity(&response, model));
            assert_recheck_active(signal)?;
            match result {
                Ok(true) => {
                    let mut accounts = self
                        .bridge
                        .accounts
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(manager) = accounts.as_mut().map_err(|e| e.message.clone())?
                        && manager.recover(&name, checked_at).map_err(|e| e.message)?
                    {
                        return Ok(());
                    }
                }
                Ok(false) => {}
                Err(error) => {
                    failures.push(pi_js_compat::js_format!("{}: {}", name, error.message));
                }
            }
        }
        let detail = if failures.is_empty() {
            JsString::default()
        } else {
            JsString::from(" Live quota recheck failed — ") + JsString::join(failures, "; ")
        };
        Err(JsString::from(super::account_state::ACCOUNTS_EXHAUSTED) + detail)
    }

    async fn report(&self, args: Option<&JsString>, ctx: &ExtensionContext, pi: &ExtensionApi) -> Result<(), JsString> {
        if args.is_none_or(|a| !a.trim().is_empty()) {
            return ctx.ui().map_err(|e| e.caught_message())?.notify(&"Unsupported /usage arguments for Claude; use /usage without arguments. Claude quota reset is unsupported.".into(),Some(NotifyType::Warning)).map_err(|e| e.message);
        }
        let result = async {
            let account = self
                .current_account()
                .map_err(|_| UsageError::new("Cannot read Claude current account for subscription usage"))?
                .ok_or_else(|| {
                    UsageError::new("No selected Claude account profile available for subscription usage")
                })?;
            render_subscription(&account.name, &self.response(&account).await?)
        }
        .await;
        match result {
            Ok(content) => pi
                .send_message(
                    CustomMessagePayload {
                        custom_type: "claude-usage".into(),
                        content: CustomMessageContent::Text(content),
                        display: true,
                        details: None,
                    },
                    None,
                )
                .map_err(|e| e.caught_message()),
            Err(error) => ctx
                .ui()
                .map_err(|e| e.caught_message())?
                .notify(&error.message, Some(NotifyType::Error))
                .map_err(|e| e.message),
        }
    }
}
fn assert_recheck_active(signal: &AbortSignal) -> Result<(), JsString> {
    if signal.aborted() {
        Err("Claude account quota recheck cancelled".into())
    } else {
        Ok(())
    }
}
fn has_capacity(response: &JsValue, model: &str) -> Result<bool, UsageError> {
    if response.as_object().is_none() {
        return Err(UsageError::new(
            "Invalid Claude usage response: expected subscription windows",
        ));
    }
    let required = |field| {
        response
            .get(field)
            .ok_or_else(|| UsageError::new("Invalid Claude usage response: expected subscription window"))
            .and_then(window_percent)
    };
    let mut percentages = vec![required("five_hour")?, required("seven_day")?];
    for (family, field) in [("opus", "seven_day_opus"), ("sonnet", "seven_day_sonnet")] {
        if model.contains(family)
            && let Some(window) = response.get(field).filter(|v| !matches!(v, JsValue::Null))
        {
            percentages.push(window_percent(window)?);
        }
    }
    Ok(percentages.iter().all(|p| *p < 100.0))
}

pub(super) fn register(pi: &ExtensionApi, bridge: BridgeProvider) -> Result<(), HandlerError> {
    let service = UsageService {
        bridge,
        runtime: UsageRuntime::default(),
    };
    let all_service = service.clone();
    let unsubscribe_all = pi
        .events
        .on_request(
            &"claude-bridge:usage-all-request".into(),
            Arc::new(move |request| {
                if request.response.is_none() {
                    let service = all_service.clone();
                    request.response = Some(Box::pin(async move { service.all().await }));
                }
                Ok(())
            }),
        )
        .map_err(HandlerError::new)?;
    let api = pi.clone();
    let unsubscribe = pi
        .events
        .on_request(
            &"claude-bridge:usage-request".into(),
            Arc::new(move |request| {
                if request.response.is_some() {
                    return Ok(());
                }
                let ctx = request
                    .context
                    .as_ref()
                    .and_then(|ctx| ctx.downcast_ref::<ExtensionCommandContext>())
                    .map(|c| c.context.clone())
                    .or_else(|| {
                        request
                            .context
                            .as_ref()
                            .and_then(|ctx| ctx.downcast_ref::<ExtensionContext>())
                            .cloned()
                    });
                let args = request.data.get("args").and_then(JsValue::as_string).cloned();
                let service = service.clone();
                let pi = api.clone();
                request.response = Some(Box::pin(async move {
                    let ctx = ctx.ok_or_else(|| JsString::from("Claude usage request context unavailable"))?;
                    service.report(args.as_ref(), &ctx, &pi).await?;
                    Ok(JsValue::Null)
                }));
                Ok(())
            }),
        )
        .map_err(HandlerError::new)?;
    pi.on_session_shutdown(
        move |_, _| -> crate::core::extensions::types::BoxFuture<'static, Result<Option<()>, HandlerError>> {
            unsubscribe();
            unsubscribe_all();
            Box::pin(async { Ok(None) })
        },
    )
    .map_err(HandlerError::new)
}

#[cfg(test)]
mod tests;
