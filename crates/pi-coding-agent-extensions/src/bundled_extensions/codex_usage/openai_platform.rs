//! OpenAI API platform spend from a separately stored organization admin key.

use std::path::Path;

use futures_util::future::join_all;
use pi_ai::request::{Fetch, HttpRequest, read_body_text};
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::number::parse_float_utf16;

use crate::core::auth_storage::GetApiKeyOptions;
use crate::core::extensions::types::{ExtensionCommandContext, HandlerError};
use crate::utils::paths::node_join;

use super::bridge::{self, UsageSection};
use super::deepseek::format_usd;

const OPENAI_PLATFORM_BASE: &str = "https://api.openai.com/v1";
const OPENAI_PLATFORM_TITLE: &str =
    "OpenAI API platform spend; prepaid credit balance is not exposed by the OpenAI API; - = not reported";
const OPENAI_COSTS_BUCKET_WIDTH: &str = "1d";
const OPENAI_COSTS_MONTH_BUCKETS: &str = "31";
const PLATFORM_AMOUNT_WIDTH: usize = 8;
const MILLISECONDS_PER_DAY: f64 = 86_400_000.0;

#[derive(Debug, Clone, PartialEq)]
pub struct OpenAiPlatformRow {
    pub provider: String,
    pub account: JsString,
    pub today: Option<String>,
    pub month: Option<String>,
    pub status: Option<JsString>,
}

impl OpenAiPlatformRow {
    fn empty(provider: &str) -> Self {
        Self {
            provider: provider.to_owned(),
            account: provider.into(),
            today: None,
            month: None,
            status: None,
        }
    }

    fn with_status(mut self, status: impl Into<JsString>) -> Self {
        self.status = Some(status.into());
        self
    }
}

fn openai_platform_providers(ctx: &ExtensionCommandContext) -> Result<Vec<String>, HandlerError> {
    let registry = ctx.model_registry()?;
    let providers = registry
        .get_all()
        .into_iter()
        .filter(|model| {
            model
                .base_url
                .to_utf8()
                .ok()
                .is_some_and(|base_url| base_url.strip_suffix('/').unwrap_or(&base_url) == OPENAI_PLATFORM_BASE)
        })
        .map(|model| model.provider)
        .filter(|provider| registry.auth_storage().has(provider.as_str()));
    let mut unique = Vec::new();
    for provider in providers {
        if !unique.contains(&provider) {
            unique.push(provider);
        }
    }
    Ok(unique)
}

pub(super) async fn read_openai_platform_rows(
    ctx: &ExtensionCommandContext,
    fetch: &dyn Fetch,
    configured_agent_dir: Option<&JsString>,
) -> Result<Vec<OpenAiPlatformRow>, HandlerError> {
    let providers = openai_platform_providers(ctx)?;
    if providers.is_empty() {
        return Ok(Vec::new());
    }
    let agent_dir = match configured_agent_dir {
        Some(path) => path.clone(),
        None => crate::config::get_agent_dir().map_err(|error| HandlerError::new(error.to_string()))?,
    };
    Ok(join_all(
        providers
            .iter()
            .map(|provider| read_openai_platform_row(ctx, fetch, &agent_dir, provider)),
    )
    .await)
}

async fn read_openai_platform_row(
    ctx: &ExtensionCommandContext,
    fetch: &dyn Fetch,
    agent_dir: &JsString,
    provider: &str,
) -> OpenAiPlatformRow {
    let row = OpenAiPlatformRow::empty(provider);
    let api_key = match read_openai_api_key(ctx, provider).await {
        Ok(Some(api_key)) if !api_key.is_empty() => api_key,
        Ok(_) => return row.with_status("not logged in"),
        Err(error) => return error_row(row, &error),
    };
    let email = match read_openai_account_email(fetch, &api_key).await {
        Ok(email) => email,
        Err(error) => return error_row(row, &error),
    };
    let row = OpenAiPlatformRow {
        account: bridge::sanitize_usage_text(&email.unwrap_or_else(|| provider.into())),
        ..row
    };
    let admin_key_path = node_join(agent_dir, format!("{provider}-admin.key"));
    let admin_key = match read_optional_text(&admin_key_path) {
        Ok(Some(admin_key)) => admin_key,
        Ok(None) => return row.with_status(JsString::from("no admin key: ") + admin_key_path),
        Err(error) => return error_row(row, &error),
    };
    let (today, month) = match read_openai_spend(fetch, &admin_key, pi_js_compat::date::js_now_millis).await {
        Ok(spend) => spend,
        Err(error) => return error_row(row, &error),
    };
    OpenAiPlatformRow {
        today: Some(today),
        month: Some(month),
        ..row
    }
}

async fn read_openai_spend(
    fetch: &dyn Fetch,
    admin_key: &JsString,
    now: impl FnOnce() -> f64,
) -> Result<(String, String), HandlerError> {
    let now = now();
    let buckets = read_openai_cost_buckets(fetch, admin_key, now).await?;
    let spend = sum_openai_spend(&buckets, start_of_utc_today(now));
    Ok((format_usd(spend.0), format_usd(spend.1)))
}

fn error_row(row: OpenAiPlatformRow, error: &HandlerError) -> OpenAiPlatformRow {
    row.with_status(JsString::from("error: ") + bridge::sanitize_usage_text(&error.message))
}

async fn read_openai_api_key(ctx: &ExtensionCommandContext, provider: &str) -> Result<Option<JsString>, HandlerError> {
    let registry = ctx.model_registry()?;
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
        .map_err(|error| HandlerError::new(error.message()))
}

fn read_optional_text(path: &JsString) -> Result<Option<JsString>, HandlerError> {
    let path = encode_node_utf8(path);
    match std::fs::read(Path::new(&path)) {
        Ok(bytes) => {
            let value = String::from_utf8_lossy(&bytes);
            let value = pi_js_compat::string::js_trim(&value);
            Ok((!value.is_empty()).then(|| JsString::from(value)))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(HandlerError::new(pi_js_compat::node_fs::node_promises_read_error(
            &error,
            &JsString::from(path.as_str()),
        ))),
    }
}

async fn read_openai_account_email(fetch: &dyn Fetch, api_key: &JsString) -> Result<Option<JsString>, HandlerError> {
    let payload = fetch_usage_json(fetch, &format!("{OPENAI_PLATFORM_BASE}/me"), api_key, "OpenAI API").await?;
    let email = payload.get("email").and_then(JsValue::as_string);
    Ok(email.filter(|email| !email.is_empty()).cloned())
}

async fn read_openai_cost_buckets(
    fetch: &dyn Fetch,
    admin_key: &JsString,
    now_millis: f64,
) -> Result<Vec<JsValue>, HandlerError> {
    let start_time = (start_of_utc_month(now_millis) / 1000.0).floor();
    let url = format!(
        "{OPENAI_PLATFORM_BASE}/organization/costs?start_time={}&bucket_width={OPENAI_COSTS_BUCKET_WIDTH}&limit={OPENAI_COSTS_MONTH_BUCKETS}",
        pi_js_compat::number::js_number_to_string(start_time)
    );
    let payload = fetch_usage_json(fetch, &url, admin_key, "OpenAI API costs").await?;
    let buckets = payload
        .get("data")
        .and_then(JsValue::as_array)
        .cloned()
        .ok_or_else(|| HandlerError::new("OpenAI API costs response has no buckets"))?;
    Ok(buckets)
}

async fn fetch_usage_json(
    fetch: &dyn Fetch,
    url: &str,
    api_key: &JsString,
    label: &str,
) -> Result<JsValue, HandlerError> {
    let authorization = JsString::from("Bearer ") + api_key;
    let request = HttpRequest {
        method: "GET".to_owned(),
        url: url.to_owned(),
        headers: vec![(
            "authorization".to_owned(),
            pi_ai::request::header_value(&authorization).map_err(super::callback_error)?,
        )],
        body: None,
    };
    let response = fetch.fetch(request, None).await.map_err(super::callback_error)?;
    let status = response.status;
    let status_text = response.status_text.clone();
    let text = read_body_text(response.body).await.map_err(super::callback_error)?;
    if !(200..300).contains(&status) {
        let detail = if text.is_empty() { status_text } else { text };
        return Err(HandlerError::new(format!(
            "{label} usage request failed ({status}): {detail}"
        )));
    }
    if text.is_empty() {
        return Ok(JsValue::object(std::iter::empty::<(&str, JsValue)>()));
    }
    pi_js_compat::js_json::parse_lossless(&text).map_err(|error| HandlerError::new(error.into_message()))
}

fn start_of_utc_month(now_millis: f64) -> f64 {
    let Some(now_millis) = pi_js_compat::date::time_clip_millis(now_millis) else {
        return f64::NAN;
    };
    let Some(date) = pi_js_compat::date::utc_date_fields(now_millis) else {
        return f64::NAN;
    };
    (pi_js_compat::date::days_from_civil(date.year, date.month + 1, 1) as f64) * MILLISECONDS_PER_DAY
}

fn start_of_utc_today(now_millis: f64) -> f64 {
    let Some(now_millis) = pi_js_compat::date::time_clip_millis(now_millis) else {
        return f64::NAN;
    };
    let Some(date) = pi_js_compat::date::utc_date_fields(now_millis) else {
        return f64::NAN;
    };
    (pi_js_compat::date::days_from_civil(date.year, date.month + 1, date.day) as f64) * MILLISECONDS_PER_DAY
}

fn sum_openai_spend(buckets: &[JsValue], today_start_millis: f64) -> (f64, f64) {
    let mut today = 0.0;
    let mut month = 0.0;
    for bucket in buckets {
        let amount = sum_cost_amounts(bucket.get("results"));
        month += amount;
        let start_time = finite_number(bucket.get("start_time")).unwrap_or(0.0) * 1000.0;
        if start_time >= today_start_millis {
            today += amount;
        }
    }
    (today, month)
}

fn sum_cost_amounts(results: Option<&JsValue>) -> f64 {
    results
        .and_then(JsValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(|result| {
            let amount = result.get("amount")?;
            if amount
                .get("currency")
                .and_then(JsValue::as_string)
                .is_none_or(|currency| currency != "usd")
            {
                return None;
            }
            finite_cost_value(amount.get("value"))
        })
        .sum()
}

fn finite_cost_value(value: Option<&JsValue>) -> Option<f64> {
    let value = value?;
    let number = match value {
        JsValue::String(text) => parse_float_utf16(text.units()),
        _ => value.as_f64()?,
    };
    number.is_finite().then_some(number)
}

fn format_platform_columns(cells: [JsString; 5], provider_width: usize, account_width: usize) -> JsString {
    let widths = [
        PLATFORM_AMOUNT_WIDTH,
        PLATFORM_AMOUNT_WIDTH,
        provider_width,
        account_width,
        0,
    ];
    JsString::join(
        cells.into_iter().zip(widths).map(|(cell, width)| cell.pad_end(width)),
        "  ",
    )
    .trim_end()
}

pub(super) fn format_openai_platform_report(rows: &[OpenAiPlatformRow]) -> UsageSection {
    let provider_width = rows
        .iter()
        .map(|row| row.provider.encode_utf16().count())
        .max()
        .unwrap_or(0)
        .max("Provider".len());
    let account_width = rows
        .iter()
        .map(|row| row.account.len())
        .max()
        .unwrap_or(0)
        .max("Account".len());
    let header = format_platform_columns(
        ["Today", "Month", "Provider", "Account", "Status"].map(JsString::from),
        provider_width,
        account_width,
    );
    let rows = rows
        .iter()
        .map(|row| format_openai_platform_row(row, provider_width, account_width));
    UsageSection {
        title: OPENAI_PLATFORM_TITLE.into(),
        table: JsString::join(std::iter::once(header).chain(rows), "\n"),
    }
}

fn format_openai_platform_row(row: &OpenAiPlatformRow, provider_width: usize, account_width: usize) -> JsString {
    format_platform_columns(
        [
            row.today.as_deref().unwrap_or("-").into(),
            row.month.as_deref().unwrap_or("-").into(),
            row.provider.clone().into(),
            row.account.clone(),
            row.status.clone().unwrap_or_default(),
        ],
        provider_width,
        account_width,
    )
}

fn finite_number(value: Option<&JsValue>) -> Option<f64> {
    value.and_then(JsValue::as_f64).filter(|number| number.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_ai::request::HttpResponse;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    fn epoch_millis(value: &str) -> f64 {
        let units: Vec<_> = value.encode_utf16().collect();
        pi_js_compat::date::date_parse_utf16(&units)
    }

    struct MidnightCostFetch {
        now: Arc<AtomicU64>,
        after_millis: u64,
        body: String,
        requests: Mutex<Vec<HttpRequest>>,
    }

    impl Fetch for MidnightCostFetch {
        fn fetch(
            &self,
            request: HttpRequest,
            _signal: Option<pi_js_compat::abort::AbortSignal>,
        ) -> pi_ai::request::BoxFuture<'_, Result<HttpResponse, pi_ai::request::CallbackError>> {
            self.requests.lock().expect("request lock").push(request);
            self.now.store(self.after_millis, Ordering::SeqCst);
            let body = self.body.clone();
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: Vec::new(),
                    body: Box::new(CostBody(body)),
                })
            })
        }
    }

    struct CostBody(String);

    impl pi_ai::request::HttpBody for CostBody {
        fn next_chunk(
            &mut self,
        ) -> pi_ai::request::BoxFuture<'_, Option<Result<Vec<u8>, pi_ai::request::CallbackError>>> {
            let body = std::mem::take(&mut self.0).into_bytes();
            Box::pin(async move { (!body.is_empty()).then_some(Ok(body)) })
        }
    }

    #[tokio::test]
    async fn uses_one_clock_reading_when_the_costs_response_crosses_midnight_utc() {
        let before = epoch_millis("2026-11-30T23:59:59.900Z") as u64;
        let after = epoch_millis("2026-12-01T00:00:00.100Z") as u64;
        let month_start = epoch_millis("2026-11-01T00:00:00.000Z") / 1000.0;
        let today_start = epoch_millis("2026-11-30T00:00:00.000Z") / 1000.0;
        let body = json!({"data":[
            {"start_time":month_start,"results":[{"amount":{"value":12,"currency":"usd"}}]},
            {"start_time":today_start,"results":[{"amount":{"value":3,"currency":"usd"}}]}
        ]})
        .to_string();
        let now = Arc::new(AtomicU64::new(before));
        let fetch = MidnightCostFetch {
            now: now.clone(),
            after_millis: after,
            body,
            requests: Mutex::new(Vec::new()),
        };

        let spend = read_openai_spend(&fetch, &"sk-admin-test".into(), move || {
            now.load(Ordering::SeqCst) as f64
        })
        .await
        .expect("platform spend");

        assert_eq!(spend, ("$3.00".to_owned(), "$15.00".to_owned()));
        let requests = fetch.requests.lock().expect("request lock");
        assert_eq!(requests.len(), 1);
        let expected_start = pi_js_compat::number::js_number_to_string(month_start.floor());
        assert!(
            requests[0]
                .url
                .contains(&format!("start_time={expected_start}&bucket_width=1d&limit=31"))
        );
    }

    #[test]
    fn sums_month_and_utc_day_from_one_clock_value() {
        let now = epoch_millis("2026-11-30T23:59:59.900Z");
        let month_start = start_of_utc_month(now);
        let today_start = start_of_utc_today(now);
        assert_eq!(month_start, epoch_millis("2026-11-01T00:00:00.000Z"));
        assert_eq!(today_start, epoch_millis("2026-11-30T00:00:00.000Z"));
        let buckets = [
            JsValue::from(
                json!({"start_time": month_start / 1000.0, "results": [{"amount": {"value": 12, "currency": "usd"}}]}),
            ),
            JsValue::from(json!({"start_time": today_start / 1000.0, "results": [
                {"amount": {"value": "3.0", "currency": "usd"}},
                {"amount": {"value": 50, "currency": "credits"}}
            ]})),
        ];
        assert_eq!(sum_openai_spend(&buckets, today_start), (3.0, 15.0));
    }

    #[test]
    fn formats_provider_column_width_in_utf16_units() {
        let rows = [OpenAiPlatformRow {
            provider: "openai-😀".to_owned(),
            account: "owner@example.com".into(),
            today: None,
            month: None,
            status: None,
        }];
        let table = format_openai_platform_report(&rows)
            .table
            .to_utf8()
            .expect("UTF-8 table");
        assert!(table.contains("Provider   Account"));
        assert!(table.contains("openai-😀"));
    }

    #[test]
    fn formats_platform_rows_and_keeps_missing_values_visible() {
        let rows = [OpenAiPlatformRow {
            provider: "openai".to_owned(),
            account: "api-owner@example.com".into(),
            today: Some("$0.50".to_owned()),
            month: Some("$2.50".to_owned()),
            status: None,
        }];
        let report = format_openai_platform_report(&rows);
        let title = report.title.to_utf8().expect("ASCII title");
        let table = report.table.to_utf8().expect("ASCII table");
        assert!(title.contains("prepaid credit balance is not exposed"));
        assert!(table.contains("api-owner@example.com"));
        assert!(table.contains("$0.50"));
        assert!(
            format_openai_platform_report(&[])
                .table
                .to_utf8()
                .expect("ASCII table")
                .contains("Today")
        );
    }
}
