//! DeepSeek-pool usage readers and report formatting.

use futures_util::future::join_all;
use pi_ai::request::{Fetch, HttpRequest, read_body_text};
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::number::{parse_float_utf16, to_fixed};

use crate::core::auth_storage::GetApiKeyOptions;
use crate::core::extensions::types::{ExtensionApi, ExtensionCommandContext, HandlerError};

use super::bridge::{self, UsageCell, UsageSection};

const DEEPSEEK_POOL_PROVIDERS: [&str; 6] = [
    "opencode-go",
    "commandcode",
    "open-grove",
    "deepseek",
    "openrouter",
    "openrouter-gc",
];
const OPENCODE_GO_USAGE_URL: &str = "https://opencode.ai/zen/go/v1/usage";
const OPEN_GROVE_USAGE_URL: &str = "https://api.pgsgrove.com/v1/usage";
const OPENROUTER_KEY_URL: &str = "https://openrouter.ai/api/v1/key";
const OPENROUTER_CREDITS_URL: &str = "https://openrouter.ai/api/v1/credits";
const DEEPSEEK_BALANCE_URL: &str = "https://api.deepseek.com/user/balance";
const COMMANDCODE_BASE: &str = "https://api.commandcode.ai";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeepseekWindow {
    pub percent: f64,
    pub resets_at: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeepseekUsageData {
    pub day: Option<DeepseekWindow>,
    pub week: Option<DeepseekWindow>,
    pub month: Option<DeepseekWindow>,
    pub balance: Option<JsString>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeepseekRow {
    pub provider: String,
    pub day: Option<DeepseekWindow>,
    pub week: Option<DeepseekWindow>,
    pub month: Option<DeepseekWindow>,
    pub balance: Option<JsString>,
    pub status: Option<JsString>,
}

impl DeepseekRow {
    fn empty(provider: &str) -> Self {
        Self {
            provider: provider.to_owned(),
            day: None,
            week: None,
            month: None,
            balance: None,
            status: None,
        }
    }

    fn with_status(mut self, status: impl Into<JsString>) -> Self {
        self.status = Some(status.into());
        self
    }

    fn with_usage(mut self, usage: DeepseekUsageData) -> Self {
        self.day = usage.day;
        self.week = usage.week;
        self.month = usage.month;
        self.balance = usage.balance;
        self
    }
}

fn record(value: Option<&JsValue>) -> Option<&JsValue> {
    value.filter(|value| matches!(value, JsValue::Object(_)))
}

fn finite_number(value: Option<&JsValue>) -> Option<f64> {
    value.and_then(JsValue::as_f64).filter(|number| number.is_finite())
}

fn iso_epoch_seconds(value: Option<&JsValue>) -> Option<f64> {
    let text = value.and_then(JsValue::as_string)?;
    let millis = pi_js_compat::date::date_parse_utf16(text.units());
    (millis.is_finite() && millis > 0.0).then(|| (millis / 1000.0).round())
}

fn window(percent: Option<&JsValue>, resets_at: Option<f64>) -> Option<DeepseekWindow> {
    Some(DeepseekWindow {
        percent: finite_number(percent)?,
        resets_at,
    })
}

fn percent_window(value: Option<&JsValue>) -> Option<DeepseekWindow> {
    let source = record(value)?;
    window(source.get("percent"), iso_epoch_seconds(source.get("resetsAt")))
}

pub fn format_usd(value: f64) -> String {
    format!("${}", to_fixed(value, 2))
}

pub fn map_opencode_go_usage(payload: &JsValue) -> DeepseekUsageData {
    let usage = record(payload.get("usage"));
    DeepseekUsageData {
        day: usage.and_then(|usage| percent_window(usage.get("rolling"))),
        week: usage.and_then(|usage| percent_window(usage.get("weekly"))),
        month: usage.and_then(|usage| percent_window(usage.get("monthly"))),
        balance: None,
    }
}

pub fn map_open_grove_usage(payload: &JsValue) -> DeepseekUsageData {
    DeepseekUsageData {
        day: window(
            payload.get("daily_used_percent"),
            iso_epoch_seconds(payload.get("daily_resets_at")),
        ),
        week: window(
            payload.get("weekly_used_percent"),
            iso_epoch_seconds(payload.get("weekly_resets_at")),
        ),
        month: None,
        balance: None,
    }
}

pub fn map_openrouter_usage(key_payload: &JsValue, credits_payload: &JsValue) -> DeepseekUsageData {
    let key = record(key_payload.get("data"));
    let limit = key.and_then(|key| finite_number(key.get("limit")));
    let remaining = key.and_then(|key| finite_number(key.get("limit_remaining")));
    let resets_at = key
        .and_then(|key| record(key.get("effective_budget")))
        .and_then(|budget| iso_epoch_seconds(budget.get("resets_at")));
    let usage_window = limit
        .filter(|limit| *limit > 0.0)
        .zip(remaining)
        .map(|(limit, remaining)| DeepseekWindow {
            percent: ((limit - remaining) / limit) * 100.0,
            resets_at,
        });

    let mut usage = DeepseekUsageData::default();
    match key.and_then(|key| key.get("limit_reset")) {
        None => usage.week = usage_window,
        Some(JsValue::String(reset)) if reset == "daily" => usage.day = usage_window,
        Some(JsValue::String(reset)) if reset == "weekly" => usage.week = usage_window,
        Some(JsValue::String(reset)) if reset == "monthly" => usage.month = usage_window,
        Some(_) => {}
    }

    let credits = record(credits_payload.get("data"));
    let total = credits.and_then(|credits| finite_number(credits.get("total_credits")));
    let spent = credits.and_then(|credits| finite_number(credits.get("total_usage")));
    usage.balance = total.zip(spent).map(|(total, spent)| format_usd(total - spent).into());
    usage
}

pub fn map_deepseek_balance(payload: &JsValue) -> DeepseekUsageData {
    let infos = payload.get("balance_infos").and_then(JsValue::as_array);
    let info = infos
        .into_iter()
        .flatten()
        .find(|info| {
            info.get("currency")
                .and_then(JsValue::as_string)
                .is_some_and(|value| value == "USD")
        })
        .or_else(|| infos.and_then(|entries| entries.first()));
    let balance = info.and_then(|info| {
        let total = info
            .get("total_balance")
            .and_then(JsValue::as_string)
            .map(|text| parse_float_utf16(text.units()))
            .filter(|number| number.is_finite())?;
        let currency = info
            .get("currency")
            .map(pi_js_compat::js_json::to_js_string)
            .transpose()
            .ok()?
            .unwrap_or_else(|| "undefined".into());
        let balance = if info
            .get("currency")
            .and_then(JsValue::as_string)
            .is_some_and(|value| value == "USD")
        {
            format_usd(total).into()
        } else {
            pi_js_compat::js_format!("{} {}", to_fixed(total, 2), currency)
        };
        Some(balance)
    });
    DeepseekUsageData {
        balance,
        ..DeepseekUsageData::default()
    }
}

fn command_code_window(value: Option<&JsValue>) -> Option<DeepseekWindow> {
    let value = record(value)?;
    let used = finite_number(value.get("used"))?;
    let cap = finite_number(value.get("cap")).filter(|cap| *cap > 0.0)?;
    let reset_ms = finite_number(value.get("resetAt")).filter(|reset| *reset > 0.0);
    Some(DeepseekWindow {
        percent: (used / cap) * 100.0,
        resets_at: reset_ms.map(|reset| (reset / 1000.0).round()),
    })
}

pub fn map_command_code_usage(
    credits_payload: &JsValue,
    subscription_payload: &JsValue,
    summary_payload: &JsValue,
) -> DeepseekUsageData {
    let credits = record(Some(credits_payload));
    let windows = credits.and_then(|credits| record(credits.get("windowLimits")));
    let monthly = credits.and_then(|credits| record(credits.get("credits")));
    let subscription = record(subscription_payload.get("data"));
    let summary = record(Some(summary_payload));
    let remaining = monthly.and_then(|credits| finite_number(credits.get("monthlyCredits")));
    let used = summary.and_then(|summary| finite_number(summary.get("totalMonthlyCredits")));
    let period_end = subscription.and_then(|subscription| iso_epoch_seconds(subscription.get("currentPeriodEnd")));
    let allowance = remaining.zip(used).map(|(remaining, used)| remaining + used);

    DeepseekUsageData {
        day: windows.and_then(|windows| command_code_window(windows.get("fiveHour"))),
        week: windows.and_then(|windows| command_code_window(windows.get("weekly"))),
        month: allowance
            .filter(|allowance| *allowance > 0.0)
            .zip(used)
            .map(|(allowance, used)| DeepseekWindow {
                percent: (used / allowance) * 100.0,
                resets_at: period_end,
            }),
        balance: remaining.map(|remaining| format_usd(remaining).into()),
    }
}

fn display_percent(window: Option<DeepseekWindow>) -> JsString {
    window
        .map(|window| super::format_percent(window.percent).into())
        .unwrap_or_else(|| "-".into())
}

fn display_reset(window: Option<DeepseekWindow>) -> JsString {
    let cell = window.map(|window| UsageCell {
        percent: window.percent,
        resets_at: window.resets_at,
    });
    bridge::format_usage_reset(cell.as_ref()).into()
}

pub fn format_deepseek_usage(rows: &[DeepseekRow]) -> JsString {
    let balance_width = rows
        .iter()
        .map(|row| row.balance.as_ref().map_or(0, |balance| balance.units().len()))
        .max()
        .unwrap_or(0)
        .max("Balance".len());
    let provider_width = rows
        .iter()
        .map(|row| row.provider.encode_utf16().count())
        .max()
        .unwrap_or(0)
        .max("Provider".len());
    let header = format_deepseek_columns(
        [
            "Day",
            "Week",
            "Month",
            "Balance",
            "Provider",
            "Resets Central (day | week | month)",
        ]
        .map(JsString::from),
        balance_width,
        provider_width,
    );
    let rows = rows
        .iter()
        .map(|row| format_deepseek_row(row, balance_width, provider_width));
    JsString::join(std::iter::once(header).chain(rows), "\n")
}

fn format_deepseek_row(row: &DeepseekRow, balance_width: usize, provider_width: usize) -> JsString {
    let resets = pi_js_compat::js_format!(
        "{} | {} | {}",
        display_reset(row.day),
        display_reset(row.week),
        display_reset(row.month)
    );
    let status = row.status.clone().unwrap_or(resets);
    format_deepseek_columns(
        [
            display_percent(row.day),
            display_percent(row.week),
            display_percent(row.month),
            row.balance.clone().unwrap_or_else(|| "-".into()),
            row.provider.clone().into(),
            status,
        ],
        balance_width,
        provider_width,
    )
}

fn format_deepseek_columns(cells: [JsString; 6], balance_width: usize, provider_width: usize) -> JsString {
    let widths = [6, 6, 6, balance_width, provider_width, 0];
    JsString::join(
        cells.into_iter().zip(widths).map(|(cell, width)| cell.pad_end(width)),
        "  ",
    )
    .trim_end()
}

pub(super) fn format_deepseek_report(rows: &[DeepseekRow]) -> UsageSection {
    UsageSection {
        title: "DeepSeek pool usage; - = not reported".into(),
        table: format_deepseek_usage(rows),
    }
}

pub(super) async fn read_deepseek_rows(ctx: &ExtensionCommandContext, fetch: &dyn Fetch) -> Vec<DeepseekRow> {
    join_all(
        DEEPSEEK_POOL_PROVIDERS
            .iter()
            .map(|provider| read_deepseek_row(ctx, fetch, provider)),
    )
    .await
}

async fn read_deepseek_row(ctx: &ExtensionCommandContext, fetch: &dyn Fetch, provider: &str) -> DeepseekRow {
    let row = DeepseekRow::empty(provider);
    let api_key = match read_provider_api_key(ctx, provider).await {
        Ok(Some(api_key)) => api_key,
        Ok(None) => return row.with_status("not logged in"),
        Err(error) => {
            return row.with_status(JsString::from("error: ") + bridge::sanitize_usage_text(&error.message));
        }
    };
    match read_provider_usage(fetch, provider, &api_key).await {
        Ok(usage) => row.with_usage(usage),
        Err(error) => row.with_status(JsString::from("error: ") + bridge::sanitize_usage_text(&error.message)),
    }
}

async fn read_provider_api_key(
    ctx: &ExtensionCommandContext,
    provider: &str,
) -> Result<Option<JsString>, HandlerError> {
    let registry = ctx.model_registry()?;
    if !registry.auth_storage().has(provider) {
        return Ok(None);
    }
    registry
        .auth_storage()
        .get_api_key(
            provider,
            GetApiKeyOptions {
                include_fallback: false,
                ..Default::default()
            },
        )
        .await
        .map(|api_key| api_key.filter(|api_key| !api_key.is_empty()))
        .map_err(|error| HandlerError::new(error.message()))
}

async fn read_provider_usage(
    fetch: &dyn Fetch,
    provider: &str,
    api_key: &JsString,
) -> Result<DeepseekUsageData, HandlerError> {
    match provider {
        "opencode-go" => fetch_usage_json(fetch, OPENCODE_GO_USAGE_URL, api_key, "OpenCode Go")
            .await
            .map(|value| map_opencode_go_usage(&value)),
        "commandcode" => read_command_code_usage(fetch, api_key).await,
        "open-grove" => fetch_usage_json(fetch, OPEN_GROVE_USAGE_URL, api_key, "Open Grove")
            .await
            .map(|value| map_open_grove_usage(&value)),
        "openrouter" | "openrouter-gc" => read_openrouter_usage(fetch, api_key).await,
        "deepseek" => fetch_usage_json(fetch, DEEPSEEK_BALANCE_URL, api_key, "DeepSeek")
            .await
            .map(|value| map_deepseek_balance(&value)),
        _ => Ok(DeepseekUsageData::default()),
    }
}

async fn read_openrouter_usage(fetch: &dyn Fetch, api_key: &JsString) -> Result<DeepseekUsageData, HandlerError> {
    let key = fetch_usage_json(fetch, OPENROUTER_KEY_URL, api_key, "OpenRouter");
    let credits = fetch_usage_json(fetch, OPENROUTER_CREDITS_URL, api_key, "OpenRouter");
    let (key, credits) = futures_util::join!(key, credits);
    Ok(map_openrouter_usage(&key?, &credits?))
}

async fn read_command_code_usage(fetch: &dyn Fetch, api_key: &JsString) -> Result<DeepseekUsageData, HandlerError> {
    let whoami = fetch_command_code_json(fetch, "/alpha/whoami", api_key).await?;
    let org_id = whoami
        .get("org")
        .and_then(|org| org.get("id"))
        .and_then(JsValue::as_string);
    let org_query = org_id
        .map(|id| pi_js_compat::string::encode_uri_component(id).map(|id| format!("?orgId={id}")))
        .transpose()
        .map_err(|error| HandlerError::new(error.to_string()))?
        .unwrap_or_default();
    let credits_path = format!("/alpha/billing/credits{org_query}");
    let subscription_path = format!("/alpha/billing/subscriptions{org_query}");
    let credits = fetch_command_code_json(fetch, &credits_path, api_key);
    let subscription = fetch_command_code_json(fetch, &subscription_path, api_key);
    let (credits, subscription) = futures_util::join!(credits, subscription);
    let (credits, subscription) = (credits?, subscription?);
    let period_start = subscription
        .get("data")
        .and_then(|value| value.get("currentPeriodStart"))
        .and_then(JsValue::as_string);
    let summary_query = command_code_summary_query(org_id, period_start)?;
    let summary = fetch_command_code_json(fetch, &format!("/alpha/usage/summary{summary_query}"), api_key).await?;
    Ok(map_command_code_usage(&credits, &subscription, &summary))
}

fn command_code_summary_query(
    org_id: Option<&JsString>,
    period_start: Option<&JsString>,
) -> Result<String, HandlerError> {
    let entries = [
        org_id.map(|value| ("orgId", value)),
        period_start.map(|value| ("since", value)),
    ];
    let mut values = Vec::new();
    for (key, value) in entries.into_iter().flatten() {
        let value = value.to_utf8().map_err(|_| HandlerError::new("URI malformed"))?;
        values.push(format!("{key}={}", encode_search_param(&value)));
    }
    Ok(if values.is_empty() {
        String::new()
    } else {
        format!("?{}", values.join("&"))
    })
}

fn encode_search_param(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => encoded.push(char::from(byte)),
            b' ' => encoded.push('+'),
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FetchJsonMode {
    Provider,
    CommandCode,
}

async fn fetch_command_code_json(fetch: &dyn Fetch, path: &str, api_key: &JsString) -> Result<JsValue, HandlerError> {
    let url = format!("{COMMANDCODE_BASE}{path}");
    fetch_json(fetch, &url, api_key, "Command Code", FetchJsonMode::CommandCode).await
}

async fn fetch_usage_json(
    fetch: &dyn Fetch,
    url: &str,
    api_key: &JsString,
    label: &str,
) -> Result<JsValue, HandlerError> {
    fetch_json(fetch, url, api_key, label, FetchJsonMode::Provider).await
}

async fn fetch_json(
    fetch: &dyn Fetch,
    url: &str,
    api_key: &JsString,
    label: &str,
    mode: FetchJsonMode,
) -> Result<JsValue, HandlerError> {
    let authorization = JsString::from("Bearer ") + api_key;
    let mut headers = vec![(
        "authorization".to_owned(),
        pi_ai::request::header_value(&authorization).map_err(super::callback_error)?,
    )];
    if mode == FetchJsonMode::CommandCode {
        headers.push(("accept".to_owned(), "application/json".to_owned()));
    }
    let response = fetch
        .fetch(
            HttpRequest {
                method: "GET".to_owned(),
                url: url.to_owned(),
                headers,
                body: None,
            },
            None,
        )
        .await
        .map_err(super::callback_error)?;
    parse_usage_response(response, label, mode).await
}

async fn parse_usage_response(
    response: pi_ai::request::HttpResponse,
    label: &str,
    mode: FetchJsonMode,
) -> Result<JsValue, HandlerError> {
    let status = response.status;
    let status_text = response.status_text.clone();
    let text = read_body_text(response.body).await.map_err(super::callback_error)?;
    if !(200..300).contains(&status) {
        let error = match mode {
            FetchJsonMode::CommandCode => format!("{label} usage request failed ({status})"),
            FetchJsonMode::Provider => {
                let detail = if text.is_empty() { status_text } else { text };
                format!("{label} usage request failed ({status}): {detail}")
            }
        };
        return Err(HandlerError::new(error));
    }
    if text.is_empty() && mode == FetchJsonMode::Provider {
        return Ok(JsValue::object(std::iter::empty::<(&str, JsValue)>()));
    }
    pi_js_compat::js_json::parse_lossless(&text).map_err(|error| HandlerError::new(error.into_message()))
}

pub(super) async fn handle_usage_deepseek(
    ctx: &ExtensionCommandContext,
    pi: &ExtensionApi,
    fetch: &dyn Fetch,
) -> Result<(), HandlerError> {
    let rows = read_deepseek_rows(ctx, fetch).await;
    let section = format_deepseek_report(&rows);
    let content = pi_js_compat::js_format!("{}\n\n```\n{}\n```", section.title, section.table);
    let notification = pi_js_compat::js_format!("{}\n{}", section.title, section.table);
    bridge::send_usage_report(ctx, pi, "usage-deepseek", content, notification)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn value(value: serde_json::Value) -> JsValue {
        JsValue::from(value)
    }

    fn epoch_seconds(value: &str) -> f64 {
        let units: Vec<_> = value.encode_utf16().collect();
        pi_js_compat::date::date_parse_utf16(&units) / 1000.0
    }

    #[test]
    fn maps_opencode_go_and_open_grove_windows() {
        let opencode = value(json!({"usage": {
            "rolling": {"percent": 32.0, "resetsAt": "2026-11-05T08:07:54.000Z"},
            "weekly": {"percent": 21.0, "resetsAt": "2026-11-09T00:00:00.000Z"},
            "monthly": {"percent": 10.0, "resetsAt": "2026-12-04T21:17:30.000Z"}
        }}));
        assert_eq!(
            map_opencode_go_usage(&opencode),
            DeepseekUsageData {
                day: Some(DeepseekWindow {
                    percent: 32.0,
                    resets_at: Some(epoch_seconds("2026-11-05T08:07:54.000Z"))
                }),
                week: Some(DeepseekWindow {
                    percent: 21.0,
                    resets_at: Some(epoch_seconds("2026-11-09T00:00:00.000Z"))
                }),
                month: Some(DeepseekWindow {
                    percent: 10.0,
                    resets_at: Some(epoch_seconds("2026-12-04T21:17:30.000Z"))
                }),
                balance: None,
            }
        );

        let grove = value(json!({
            "daily_used_percent": 5.7,
            "daily_resets_at": "2026-11-06T00:27:51.234561Z",
            "weekly_used_percent": 1.7,
            "weekly_resets_at": "1970-01-01T00:00:00.000Z"
        }));
        let usage = map_open_grove_usage(&grove);
        assert_eq!(usage.day.expect("daily window").percent, 5.7);
        assert_eq!(
            usage.day.expect("daily window").resets_at,
            Some(epoch_seconds("2026-11-06T00:27:51.234561Z").round())
        );
        assert_eq!(usage.week.expect("weekly window").resets_at, None);
        assert_eq!(usage.month, None);
    }

    #[test]
    fn maps_openrouter_limit_period_and_remaining_credits() {
        let credits = value(json!({"data": {"total_credits": 2100.0, "total_usage": 1923.314149318}}));
        let key = value(json!({"data": {
            "limit": 1000.0,
            "limit_remaining": 999.99,
            "effective_budget": {"resets_at": "2026-11-09T00:00:00.000Z"}
        }}));
        let usage = map_openrouter_usage(&key, &credits);
        let week = usage.week.expect("missing reset defaults to weekly");
        assert!((week.percent - 0.001).abs() < 0.000_001);
        assert_eq!(week.resets_at, Some(epoch_seconds("2026-11-09T00:00:00.000Z")));
        assert_eq!(usage.balance, Some(JsString::from("$176.69")));

        let monthly = value(json!({"data": {"limit": 100.0, "limit_remaining": 75.0, "limit_reset": "monthly"}}));
        let mapped = map_openrouter_usage(&monthly, &credits);
        assert_eq!(mapped.month.expect("monthly reset column").percent, 25.0);
        assert_eq!(mapped.week, None);

        let reset = epoch_seconds("2026-12-01T00:00:00.000Z").round();
        let daily = value(json!({"data": {
            "limit": 100.0, "limit_remaining": 75.0, "limit_reset": "daily",
            "effective_budget": {"resets_at": "2026-12-01T00:00:00.000Z"}
        }}));
        assert_eq!(
            map_openrouter_usage(&daily, &credits),
            DeepseekUsageData {
                day: Some(DeepseekWindow {
                    percent: 25.0,
                    resets_at: Some(reset)
                }),
                balance: Some("$176.69".into()),
                ..DeepseekUsageData::default()
            }
        );

        let unknown = value(json!({"data": {"limit": 100.0, "limit_remaining": 75.0, "limit_reset": null}}));
        assert_eq!(
            map_openrouter_usage(&unknown, &credits),
            DeepseekUsageData {
                balance: Some("$176.69".into()),
                ..DeepseekUsageData::default()
            }
        );

        let epoch_zero = value(json!({"data": {
            "limit": 100.0, "limit_remaining": 50.0,
            "effective_budget": {"resets_at": "1970-01-01T00:00:00.000Z"}
        }}));
        let epoch_window = map_openrouter_usage(&epoch_zero, &credits)
            .week
            .expect("weekly reset column");
        assert_eq!(epoch_window.percent, 50.0);
        assert_eq!(epoch_window.resets_at, None);

        let no_limit = value(json!({"data": {"limit": 0.0, "limit_remaining": 0.0, "limit_reset": "daily"}}));
        assert_eq!(map_openrouter_usage(&no_limit, &credits).day, None);
    }

    #[test]
    fn maps_command_code_windows_monthly_allowance_and_balance() {
        let credits = value(json!({
            "credits": {"monthlyCredits": 10.0},
            "windowLimits": {
                "fiveHour": {"used": 1.0, "cap": 2.0, "resetAt": 0.0},
                "weekly": {"used": 1.0, "cap": 4.0, "resetAt": 1_800_604_800_000.0}
            }
        }));
        let subscription = value(json!({"data": {"currentPeriodEnd": "2026-12-04T21:58:11.000Z"}}));
        let summary = value(json!({"totalMonthlyCredits": 5.0}));
        let usage = map_command_code_usage(&credits, &subscription, &summary);
        assert_eq!(usage.day.expect("five hour window").resets_at, None);
        assert_eq!(usage.week.expect("weekly window").resets_at, Some(1_800_604_800.0));
        assert!((usage.month.expect("monthly window").percent - (5.0 / 15.0) * 100.0).abs() < 0.000_001);
        assert_eq!(
            usage.month.expect("monthly window").resets_at,
            Some(epoch_seconds("2026-12-04T21:58:11.000Z"))
        );
        let epoch_zero = value(json!({"data": {"currentPeriodEnd": "1970-01-01T00:00:00.000Z"}}));
        assert_eq!(
            map_command_code_usage(&credits, &epoch_zero, &summary)
                .month
                .expect("monthly window")
                .resets_at,
            None
        );
        assert_eq!(usage.balance, Some(JsString::from("$10.00")));
    }

    #[test]
    fn formats_provider_column_width_in_utf16_units() {
        let rows = [DeepseekRow {
            provider: "opencode-😀".to_owned(),
            day: None,
            week: None,
            month: None,
            balance: None,
            status: None,
        }];
        let table = format_deepseek_usage(&rows).to_utf8().expect("UTF-8 report");
        assert!(table.contains("Provider     Resets Central"));
        assert!(table.contains("opencode-😀  - | - | -"));
    }

    #[test]
    fn maps_deepseek_usd_balance_and_formats_unreported_cells() {
        let balance = value(json!({"balance_infos": [
            {"currency": "CNY", "total_balance": "500"},
            {"currency": "USD", "total_balance": "50.00"}
        ]}));
        assert_eq!(map_deepseek_balance(&balance).balance, Some(JsString::from("$50.00")));
        assert_eq!(map_deepseek_balance(&value(json!({"balance_infos": []}))).balance, None);

        let cny_balance = value(json!({"balance_infos": [{"currency": "CNY", "total_balance": "500"}]}));
        assert_eq!(
            map_deepseek_balance(&cny_balance).balance,
            Some(JsString::from("500.00 CNY"))
        );
        let unicode_currency = value(json!({"balance_infos": [{"currency": "💴", "total_balance": "12"}]}));
        assert_eq!(
            map_deepseek_balance(&unicode_currency).balance,
            Some(JsString::from("12.00 💴"))
        );
        let rows = [
            DeepseekRow {
                provider: "opencode-go".to_owned(),
                day: Some(DeepseekWindow {
                    percent: 32.0,
                    resets_at: None,
                }),
                week: None,
                month: None,
                balance: None,
                status: None,
            },
            DeepseekRow {
                provider: "commandcode".to_owned(),
                day: None,
                week: None,
                month: None,
                balance: None,
                status: Some("not reported".into()),
            },
        ];
        let table = format_deepseek_usage(&rows).to_utf8().expect("ASCII report");
        assert!(table.contains("Resets Central (day | week | month)"));
        assert!(table.contains("32%"));
        assert!(table.contains("not reported"));
        assert_eq!(format_usd(176.6859), "$176.69");
        assert_eq!(super::super::format_percent(99.95), "99.9%");
        assert_eq!(super::super::format_percent(100.0), "100%");
    }
}
