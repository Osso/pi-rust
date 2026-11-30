use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use pi_ai::request::{BoxFuture, CallbackError, OnDiagnostic, OnRetry};
use pi_ai::types::{
    Model, ProviderDiagnosticEvent, ProviderDiagnosticFailureKind, ProviderDiagnosticTransport, ProviderRetryEvent,
    Transport,
};
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::number as js_number;
use serde::Serialize;

const PROVIDER_DIAGNOSTICS_API: &str = "openai-codex-responses";
const PROVIDER_DIAGNOSTICS_WARNING: &str = "Provider diagnostics could not be written.";
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const MAX_IDENTIFIER_LENGTH: usize = 128;

type WarningSink = Arc<dyn Fn(&str) + Send + Sync>;
type SessionRetryNotifier = Arc<dyn Fn(ProviderRetryEvent) + Send + Sync>;

#[derive(Clone)]
pub(crate) struct ProviderDiagnosticRequest {
    api: String,
    provider: String,
    id: String,
    context: ProviderDiagnosticContext,
}

impl ProviderDiagnosticRequest {
    pub(crate) fn new(model: &Model, context: ProviderDiagnosticContext) -> Self {
        Self {
            api: model.api.clone(),
            provider: model.provider.clone(),
            id: model.id.clone(),
            context,
        }
    }
}

#[derive(Clone)]
pub(crate) struct ProviderDiagnosticContext {
    session_id: JsString,
    logical_request_number: u64,
}

impl ProviderDiagnosticContext {
    pub(crate) fn for_next_request(session_id: JsString, counter: &AtomicU64) -> Self {
        Self {
            session_id,
            logical_request_number: counter.fetch_add(1, Ordering::Relaxed) + 1,
        }
    }
}

pub(crate) struct ProviderDiagnosticsLogger {
    directory: PathBuf,
    file: PathBuf,
    warned: AtomicBool,
    warn: WarningSink,
}

impl ProviderDiagnosticsLogger {
    pub(crate) fn new(agent_dir: &JsString, warn: impl Fn(&str) + Send + Sync + 'static) -> Self {
        let directory = PathBuf::from(encode_node_utf8(agent_dir))
            .join("logs")
            .join("provider-diagnostics");
        let file = directory.join("codex.jsonl");
        Self {
            directory,
            file,
            warned: AtomicBool::new(false),
            warn: Arc::new(warn),
        }
    }

    pub(crate) fn append_error(
        &self,
        event: &ProviderDiagnosticEvent,
        model: &Model,
        context: &ProviderDiagnosticContext,
    ) {
        self.append_record(serialize_error_record(event, model_identity(model), context));
    }

    pub(crate) fn append_retry(&self, event: &ProviderRetryEvent, model: &Model, context: &ProviderDiagnosticContext) {
        let Some(timestamp) = current_timestamp_ms() else {
            return;
        };
        self.append_record(serialize_retry_record(event, model_identity(model), context, timestamp));
    }

    pub(crate) fn append_session_retry(
        &self,
        request: &ProviderDiagnosticRequest,
        attempt: u64,
        max_attempts: u64,
        delay_ms: f64,
    ) {
        let Some(timestamp) = current_timestamp_ms() else {
            return;
        };
        self.append_record(serialize_session_retry_record(
            request,
            attempt,
            max_attempts,
            delay_ms,
            timestamp,
        ));
    }

    fn append_record(&self, result: Result<Option<String>, serde_json::Error>) {
        match result {
            Ok(Some(line)) if self.write_line(&line).is_err() => self.warn_once(),
            Ok(Some(_)) | Ok(None) => {}
            Err(_) => self.warn_once(),
        }
    }

    fn write_line(&self, line: &str) -> io::Result<()> {
        create_private_directory(&self.directory)?;
        set_directory_mode(&self.directory)?;
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&self.file)?;
        set_file_mode(&file)?;
        file.write_all(format!("{line}\n").as_bytes())
    }

    fn warn_once(&self) {
        if self.warned.swap(true, Ordering::Relaxed) {
            return;
        }
        (self.warn)(PROVIDER_DIAGNOSTICS_WARNING);
    }
}

pub(crate) fn wrap_on_diagnostic(
    logger: Arc<ProviderDiagnosticsLogger>,
    context: ProviderDiagnosticContext,
    callback: Option<OnDiagnostic>,
) -> OnDiagnostic {
    Arc::new(move |event, model| {
        logger.append_error(&event, &model, &context);
        match &callback {
            Some(callback) => callback(event, model),
            None => {
                let completed: BoxFuture<'static, Result<(), CallbackError>> = Box::pin(async { Ok(()) });
                Ok(completed)
            }
        }
    })
}

pub(crate) fn wrap_on_retry(
    logger: Arc<ProviderDiagnosticsLogger>,
    context: ProviderDiagnosticContext,
    callback: Option<OnRetry>,
    session_notifier: SessionRetryNotifier,
) -> OnRetry {
    Arc::new(move |event, model| {
        logger.append_retry(&event, model, &context);
        let callback_result = match &callback {
            Some(callback) => callback(event.clone(), model),
            None => Ok(()),
        };
        session_notifier(event);
        callback_result
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderDiagnosticRecord {
    phase: &'static str,
    #[serde(serialize_with = "js_number::serialize")]
    timestamp: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    logical_request_number: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    attempt: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    max_attempts: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    elapsed_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transport: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_kind: Option<&'static str>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    http_status: Option<f64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    retry_after_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upstream_error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_layer: Option<&'static str>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "js_number::serialize_option"
    )]
    delay_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fallback_transport: Option<&'static str>,
}

impl ProviderDiagnosticRecord {
    fn base(
        phase: &'static str,
        timestamp: f64,
        model: ModelIdentity<'_>,
        context: &ProviderDiagnosticContext,
    ) -> Self {
        Self {
            phase,
            timestamp,
            provider: validated_identifier(model.provider, MAX_IDENTIFIER_LENGTH),
            model: validated_identifier(model.id, MAX_IDENTIFIER_LENGTH),
            session_id: validated_identifier_js(&context.session_id, MAX_IDENTIFIER_LENGTH),
            logical_request_number: positive_counter(context.logical_request_number),
            attempt: None,
            max_attempts: None,
            elapsed_ms: None,
            transport: None,
            failure_kind: None,
            http_status: None,
            retry_after_ms: None,
            upstream_error_code: None,
            request_id: None,
            retry_layer: None,
            delay_ms: None,
            fallback_transport: None,
        }
    }
}

#[derive(Clone, Copy)]
struct ModelIdentity<'a> {
    api: &'a str,
    provider: &'a str,
    id: &'a str,
}

fn model_identity(model: &Model) -> ModelIdentity<'_> {
    ModelIdentity {
        api: &model.api,
        provider: &model.provider,
        id: &model.id,
    }
}

fn serialize_error_record(
    event: &ProviderDiagnosticEvent,
    model: ModelIdentity<'_>,
    context: &ProviderDiagnosticContext,
) -> Result<Option<String>, serde_json::Error> {
    if model.api != PROVIDER_DIAGNOSTICS_API {
        return Ok(None);
    }
    let Some(timestamp) = safe_timestamp(event.timestamp) else {
        return Ok(None);
    };

    let record = ProviderDiagnosticRecord {
        attempt: positive_integer(event.attempt),
        max_attempts: event.max_attempts.and_then(positive_integer),
        elapsed_ms: nonnegative_number(event.elapsed_ms),
        transport: Some(diagnostic_transport(event.transport)),
        failure_kind: Some(failure_kind(event.failure_kind)),
        http_status: event.http_status.and_then(http_status),
        retry_after_ms: event.retry_after_ms.and_then(nonnegative_number),
        upstream_error_code: event
            .upstream_error_code
            .as_deref()
            .and_then(|value| validated_identifier(value, 64)),
        request_id: event
            .request_id
            .as_deref()
            .and_then(|value| validated_identifier(value, MAX_IDENTIFIER_LENGTH)),
        ..ProviderDiagnosticRecord::base("error", timestamp, model, context)
    };
    serde_json::to_string(&record).map(Some)
}

fn serialize_retry_record(
    event: &ProviderRetryEvent,
    model: ModelIdentity<'_>,
    context: &ProviderDiagnosticContext,
    timestamp: f64,
) -> Result<Option<String>, serde_json::Error> {
    if model.api != PROVIDER_DIAGNOSTICS_API {
        return Ok(None);
    }
    let Some(timestamp) = safe_timestamp(timestamp) else {
        return Ok(None);
    };

    let record = ProviderDiagnosticRecord {
        attempt: positive_integer(event.attempt),
        max_attempts: event.max_attempts.and_then(positive_integer),
        retry_layer: Some("provider"),
        delay_ms: event.delay_ms.and_then(nonnegative_number),
        fallback_transport: event.fallback_transport.and_then(validated_fallback_transport),
        ..ProviderDiagnosticRecord::base("retry", timestamp, model, context)
    };
    serde_json::to_string(&record).map(Some)
}

fn serialize_session_retry_record(
    request: &ProviderDiagnosticRequest,
    attempt: u64,
    max_attempts: u64,
    delay_ms: f64,
    timestamp: f64,
) -> Result<Option<String>, serde_json::Error> {
    let model = ModelIdentity {
        api: &request.api,
        provider: &request.provider,
        id: &request.id,
    };
    if model.api != PROVIDER_DIAGNOSTICS_API {
        return Ok(None);
    }
    let Some(timestamp) = safe_timestamp(timestamp) else {
        return Ok(None);
    };

    let record = ProviderDiagnosticRecord {
        attempt: incremented_safe_integer(attempt),
        max_attempts: incremented_safe_integer(max_attempts),
        retry_layer: Some("session"),
        delay_ms: nonnegative_number(delay_ms),
        ..ProviderDiagnosticRecord::base("retry", timestamp, model, &request.context)
    };
    serde_json::to_string(&record).map(Some)
}

fn incremented_safe_integer(value: u64) -> Option<f64> {
    let incremented = value.checked_add(1)?;
    if incremented > MAX_SAFE_INTEGER as u64 {
        return None;
    }
    Some(incremented as f64)
}

fn safe_timestamp(value: f64) -> Option<f64> {
    if !is_safe_integer(value) {
        return None;
    }
    if value < 0.0 {
        return None;
    }
    Some(value)
}

fn positive_integer(value: f64) -> Option<f64> {
    if !is_safe_integer(value) {
        return None;
    }
    if value <= 0.0 {
        return None;
    }
    Some(value)
}

fn is_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= MAX_SAFE_INTEGER
}

fn positive_counter(value: u64) -> Option<f64> {
    if value == 0 || value > MAX_SAFE_INTEGER as u64 {
        return None;
    }
    Some(value as f64)
}

fn nonnegative_number(value: f64) -> Option<f64> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some(value)
}

fn http_status(value: f64) -> Option<f64> {
    let status = positive_integer(value)?;
    if !(100.0..=599.0).contains(&status) {
        return None;
    }
    Some(status)
}

fn validated_identifier_js(value: &JsString, max_length: usize) -> Option<String> {
    if value.units().is_empty() || value.units().len() > max_length || !value.units().iter().all(|unit| *unit < 0x80) {
        return None;
    }
    let value = value.to_utf8().ok()?;
    validated_identifier(&value, max_length)
}

fn validated_identifier(value: &str, max_length: usize) -> Option<String> {
    if value.is_empty() || value.len() > max_length || !value.is_ascii() {
        return None;
    }
    if !is_identifier(value) || has_sensitive_marker(value) {
        return None;
    }
    Some(value.to_owned())
}

fn is_identifier(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(first) = bytes.first() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'.' | b':' | b'-'))
}

fn has_sensitive_marker(value: &str) -> bool {
    const MARKERS: &[&str] = &[
        "secret",
        "password",
        "cookie",
        "authorization",
        "bearer",
        "token",
        "apikey",
        "api_key",
        "api-key",
        "sk-",
        "sk_",
    ];
    let normalized = value.to_ascii_lowercase();
    if MARKERS.iter().any(|marker| normalized.contains(marker)) {
        return true;
    }
    normalized.starts_with("eyj")
}

fn diagnostic_transport(transport: ProviderDiagnosticTransport) -> &'static str {
    match transport {
        ProviderDiagnosticTransport::Sse => "sse",
        ProviderDiagnosticTransport::Websocket => "websocket",
        ProviderDiagnosticTransport::WebsocketCached => "websocket-cached",
    }
}

fn validated_fallback_transport(transport: Transport) -> Option<&'static str> {
    match transport {
        Transport::Sse => Some("sse"),
        Transport::Websocket => Some("websocket"),
        Transport::WebsocketCached => Some("websocket-cached"),
        Transport::Auto => None,
    }
}

fn failure_kind(kind: ProviderDiagnosticFailureKind) -> &'static str {
    match kind {
        ProviderDiagnosticFailureKind::Api => "api",
        ProviderDiagnosticFailureKind::Transport => "transport",
        ProviderDiagnosticFailureKind::Protocol => "protocol",
        ProviderDiagnosticFailureKind::Aborted => "aborted",
    }
}

fn current_timestamp_ms() -> Option<f64> {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    Some(elapsed.as_millis() as f64)
}

fn create_private_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn set_directory_mode(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn set_file_mode(file: &fs::File) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use pi_ai::request::{CallbackError, OnDiagnostic, OnRetry};
    use pi_ai::types::{
        Model, ModelCost, ModelProperties, ProviderDiagnosticEvent, ProviderDiagnosticFailureKind,
        ProviderDiagnosticPhase, ProviderDiagnosticTransport, ProviderRetryEvent, Transport,
    };
    use pi_js_compat::js_json::JsString;
    use serde_json::{Value, json};

    use super::{
        ModelIdentity, ProviderDiagnosticContext, ProviderDiagnosticRequest, ProviderDiagnosticsLogger,
        serialize_error_record, serialize_retry_record, serialize_session_retry_record, validated_identifier,
        validated_identifier_js, wrap_on_diagnostic, wrap_on_retry,
    };

    fn model(api: &str, provider: &str, id: &str) -> Model {
        Model {
            id: id.to_owned(),
            name: JsString::from("Codex"),
            api: api.to_owned(),
            provider: provider.to_owned(),
            base_url: JsString::from("https://example.invalid"),
            reasoning: false,
            thinking_level_map: None,
            input: Vec::new(),
            cost: ModelCost::default(),
            context_window: 128_000.0,
            auto_compaction_threshold: None,
            max_tokens: 4_096.0,
            headers: None,
            compat: None,
            properties: ModelProperties::default(),
        }
    }

    fn context(session_id: &str, logical_request_number: u64) -> ProviderDiagnosticContext {
        ProviderDiagnosticContext {
            session_id: JsString::from(session_id),
            logical_request_number,
        }
    }

    fn error_event() -> ProviderDiagnosticEvent {
        ProviderDiagnosticEvent {
            phase: ProviderDiagnosticPhase::Error,
            timestamp: 1_700_000_000_123.0,
            elapsed_ms: 12.5,
            transport: ProviderDiagnosticTransport::WebsocketCached,
            attempt: 2.0,
            max_attempts: Some(4.0),
            failure_kind: ProviderDiagnosticFailureKind::Api,
            http_status: Some(429.0),
            retry_after_ms: Some(500.25),
            upstream_error_code: Some("rate_limit_exceeded".to_owned()),
            request_id: Some("req_42".to_owned()),
        }
    }

    fn retry_event() -> ProviderRetryEvent {
        ProviderRetryEvent {
            attempt: 3.0,
            max_attempts: Some(5.0),
            delay_ms: Some(0.25),
            reason: JsString::from("ignored reason"),
            fallback_transport: Some(Transport::Auto),
        }
    }

    #[test]
    fn session_retry_uses_only_exact_safe_incremented_attempts() {
        let retry_model = model("openai-codex-responses", "openai-codex", "codex-model");
        let request = ProviderDiagnosticRequest::new(&retry_model, context("session-42", 7));
        let record = |attempt, max_attempts| {
            let line = serialize_session_retry_record(&request, attempt, max_attempts, 0.0, 1_700_000_000_124.0)
                .expect("session retry record should serialize")
                .expect("Codex session retry should be logged");
            serde_json::from_str::<Value>(&line).expect("session retry record should parse")
        };

        let safe = record(1, 1);
        assert_eq!(safe["attempt"], 2);
        assert_eq!(safe["maxAttempts"], 2);
        assert_eq!(safe["retryLayer"], "session");
        assert_eq!(safe["delayMs"], 0);

        let last_safe = record(super::MAX_SAFE_INTEGER as u64 - 1, super::MAX_SAFE_INTEGER as u64 - 1);
        assert_eq!(last_safe["attempt"], super::MAX_SAFE_INTEGER as u64);
        assert_eq!(last_safe["maxAttempts"], super::MAX_SAFE_INTEGER as u64);

        let unsafe_values = record(super::MAX_SAFE_INTEGER as u64, u64::MAX);
        assert!(unsafe_values.get("attempt").is_none());
        assert!(unsafe_values.get("maxAttempts").is_none());
    }

    #[test]
    fn serialized_records_match_the_pinned_source_in_both_directions() {
        let error = error_event();
        let error_model = model("openai-codex-responses", "openai-codex", "codex-model");
        let error_context = context("session-42", 7);
        let error_identity = ModelIdentity {
            api: &error_model.api,
            provider: &error_model.provider,
            id: &error_model.id,
        };
        let error_line = serialize_error_record(&error, error_identity, &error_context)
            .expect("error record should serialize")
            .expect("Codex error record should be logged");
        let error_reference = source_oracle(json!({
            "operation": "serialize",
            "event": {
                "phase": "error",
                "timestamp": 1_700_000_000_123_u64,
                "elapsedMs": 12.5,
                "transport": "websocket-cached",
                "attempt": 2,
                "maxAttempts": 4,
                "failureKind": "api",
                "httpStatus": 429,
                "retryAfterMs": 500.25,
                "upstreamErrorCode": "rate_limit_exceeded",
                "requestId": "req_42",
                "rawError": "must not be copied"
            },
            "model": {
                "api": error_model.api.as_str(),
                "provider": error_model.provider.as_str(),
                "id": error_model.id.as_str()
            },
            "context": {"sessionId": "session-42", "logicalRequestNumber": 7}
        }));
        assert_eq!(error_reference, Value::String(error_line.clone()));
        let parsed_error: Value = serde_json::from_str(&error_line).expect("Rust must parse its JSONL record");
        assert_eq!(
            source_oracle(json!({"operation": "parse", "line": error_line})),
            parsed_error
        );

        let retry = retry_event();
        let retry_model = model("openai-codex-responses", "openai-codex", "codex-model");
        let retry_context = context("session-42", 8);
        let retry_identity = ModelIdentity {
            api: &retry_model.api,
            provider: &retry_model.provider,
            id: &retry_model.id,
        };
        let retry_line = serialize_retry_record(&retry, retry_identity, &retry_context, 1_700_000_000_124.0)
            .expect("retry record should serialize")
            .expect("Codex retry record should be logged");
        let retry_reference = source_oracle(json!({
            "operation": "serialize",
            "event": {
                "phase": "retry",
                "timestamp": 1_700_000_000_124_u64,
                "attempt": 3,
                "maxAttempts": 5,
                "delayMs": 0.25,
                "retryLayer": "provider",
                "fallbackTransport": "auto",
                "reason": "must not be copied"
            },
            "model": {
                "api": retry_model.api.as_str(),
                "provider": retry_model.provider.as_str(),
                "id": retry_model.id.as_str()
            },
            "context": {"sessionId": "session-42", "logicalRequestNumber": 8}
        }));
        assert_eq!(retry_reference, Value::String(retry_line.clone()));
        let parsed_retry: Value = serde_json::from_str(&retry_line).expect("Rust must parse its JSONL record");
        assert_eq!(
            source_oracle(json!({"operation": "parse", "line": retry_line})),
            parsed_retry
        );
    }

    #[test]
    fn invalid_api_and_timestamps_do_not_create_records() {
        let event = error_event();
        let context = context("session-42", 1);
        let non_codex_model = model("anthropic-messages", "anthropic", "claude");
        let identity = ModelIdentity {
            api: &non_codex_model.api,
            provider: &non_codex_model.provider,
            id: &non_codex_model.id,
        };
        assert_eq!(serialize_error_record(&event, identity, &context).unwrap(), None);

        let mut invalid_timestamp = error_event();
        invalid_timestamp.timestamp = f64::NAN;
        let codex_model = model("openai-codex-responses", "openai-codex", "codex-model");
        let identity = ModelIdentity {
            api: &codex_model.api,
            provider: &codex_model.provider,
            id: &codex_model.id,
        };
        assert_eq!(
            serialize_error_record(&invalid_timestamp, identity, &context).unwrap(),
            None
        );
    }

    #[test]
    fn logger_appends_jsonl_with_restricted_unix_modes() {
        let directory = tempfile::tempdir().expect("temporary agent directory should exist");
        let agent_dir = JsString::from(directory.path().to_str().expect("temporary path must be UTF-8"));
        let logger = ProviderDiagnosticsLogger::new(&agent_dir, |_| {});
        let model = model("openai-codex-responses", "openai-codex", "codex-model");
        let event = error_event();
        let context = context("session-42", 9);
        let expected = serialize_error_record(
            &event,
            ModelIdentity {
                api: &model.api,
                provider: &model.provider,
                id: &model.id,
            },
            &context,
        )
        .unwrap()
        .unwrap();

        logger.append_error(&event, &model, &context);
        let contents = fs::read_to_string(&logger.file).expect("diagnostic JSONL file should be written");
        assert_eq!(contents, format!("{expected}\n"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            assert_eq!(
                fs::metadata(&logger.directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(fs::metadata(&logger.file).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn append_failure_warns_once_and_never_escapes() {
        let directory = tempfile::tempdir().expect("temporary directory should exist");
        let blocked_path = directory.path().join("not-a-directory");
        fs::write(&blocked_path, b"file").expect("blocking file should be written");
        let agent_dir = JsString::from(blocked_path.to_str().expect("blocking path must be UTF-8"));
        let warning_count = Arc::new(AtomicUsize::new(0));
        let warning_count_for_logger = Arc::clone(&warning_count);
        let logger = ProviderDiagnosticsLogger::new(&agent_dir, move |_| {
            warning_count_for_logger.fetch_add(1, Ordering::SeqCst);
        });
        let model = model("openai-codex-responses", "openai-codex", "codex-model");
        let event = error_event();
        let context = context("session-42", 10);

        logger.append_error(&event, &model, &context);
        logger.append_error(&event, &model, &context);
        assert_eq!(warning_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn retry_callback_runs_once_and_session_notifier_runs_after_a_callback_error() {
        let directory = tempfile::tempdir().expect("temporary agent directory should exist");
        let agent_dir = JsString::from(directory.path().to_str().expect("temporary path must be UTF-8"));
        let logger = Arc::new(ProviderDiagnosticsLogger::new(&agent_dir, |_| {}));
        let model = model("openai-codex-responses", "openai-codex", "callback-model");
        let file = logger.file.clone();
        let callback_count = Arc::new(AtomicUsize::new(0));
        let callback_count_for_hook = Arc::clone(&callback_count);
        let order = Arc::new(Mutex::new(Vec::new()));
        let order_for_hook = Arc::clone(&order);
        let callback: OnRetry = Arc::new(move |event, callback_model| {
            callback_count_for_hook.fetch_add(1, Ordering::SeqCst);
            assert_eq!(callback_model.id, "callback-model");
            assert!(
                fs::read_to_string(&file)
                    .unwrap()
                    .contains("\"model\":\"callback-model\"")
            );
            order_for_hook
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push("caller");
            assert_eq!(event.attempt, 3.0);
            Err(CallbackError::new("caller retry callback failed"))
        });
        let notifier_count = Arc::new(AtomicUsize::new(0));
        let notifier_count_for_hook = Arc::clone(&notifier_count);
        let order_for_notifier = Arc::clone(&order);
        let notifier = Arc::new(move |event: ProviderRetryEvent| {
            notifier_count_for_hook.fetch_add(1, Ordering::SeqCst);
            assert_eq!(event.attempt, 3.0);
            order_for_notifier
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push("session");
        });
        let retry = wrap_on_retry(logger, context("session-42", 11), Some(callback), notifier);

        assert!(retry(retry_event(), &model).is_err());
        assert_eq!(callback_count.load(Ordering::SeqCst), 1);
        assert_eq!(notifier_count.load(Ordering::SeqCst), 1);
        assert_eq!(
            *order.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
            ["caller", "session"]
        );
    }

    #[tokio::test]
    async fn diagnostic_callback_runs_once_and_preserves_its_future_result() {
        let directory = tempfile::tempdir().expect("temporary agent directory should exist");
        let agent_dir = JsString::from(directory.path().to_str().expect("temporary path must be UTF-8"));
        let logger = Arc::new(ProviderDiagnosticsLogger::new(&agent_dir, |_| {}));
        let model = model("openai-codex-responses", "openai-codex", "callback-model");
        let file = logger.file.clone();
        let callback_count = Arc::new(AtomicUsize::new(0));
        let callback_count_for_hook = Arc::clone(&callback_count);
        let callback: OnDiagnostic = Arc::new(move |event, callback_model| {
            callback_count_for_hook.fetch_add(1, Ordering::SeqCst);
            assert_eq!(event.phase, ProviderDiagnosticPhase::Error);
            assert_eq!(callback_model.id, "callback-model");
            assert!(
                fs::read_to_string(&file)
                    .unwrap()
                    .contains("\"model\":\"callback-model\"")
            );
            Ok(Box::pin(async { Err(CallbackError::new("diagnostic future failed")) }))
        });
        let diagnostic = wrap_on_diagnostic(logger, context("session-42", 12), Some(callback));
        let future = diagnostic(error_event(), model).expect("outer callback result should be preserved");

        assert!(future.await.is_err());
        assert_eq!(callback_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn diagnostic_callback_preserves_synchronous_errors() {
        let directory = tempfile::tempdir().expect("temporary agent directory should exist");
        let agent_dir = JsString::from(directory.path().to_str().expect("temporary path must be UTF-8"));
        let logger = Arc::new(ProviderDiagnosticsLogger::new(&agent_dir, |_| {}));
        let callback_count = Arc::new(AtomicUsize::new(0));
        let callback_count_for_hook = Arc::clone(&callback_count);
        let callback: OnDiagnostic = Arc::new(move |_, _| {
            callback_count_for_hook.fetch_add(1, Ordering::SeqCst);
            Err(CallbackError::new("diagnostic callback failed"))
        });
        let diagnostic = wrap_on_diagnostic(logger, context("session-42", 13), Some(callback));

        assert!(
            diagnostic(
                error_event(),
                model("openai-codex-responses", "openai-codex", "codex-model")
            )
            .is_err()
        );
        assert_eq!(callback_count.load(Ordering::SeqCst), 1);
    }

    #[cfg(unix)]
    #[test]
    fn first_append_creates_private_log_directories_like_node_mkdir_mode() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().expect("temporary agent directory should exist");
        let agent_dir = JsString::from(directory.path().to_str().expect("temporary path must be UTF-8"));
        let logger = ProviderDiagnosticsLogger::new(&agent_dir, |_| {});
        logger.append_error(
            &error_event(),
            &model("openai-codex-responses", "openai-codex", "codex-model"),
            &context("session-42", 1),
        );
        let mode = |path: PathBuf| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(directory.path().join("logs")), 0o700);
        assert_eq!(mode(directory.path().join("logs/provider-diagnostics")), 0o700);
        let written = fs::read_to_string(directory.path().join("logs/provider-diagnostics/codex.jsonl")).unwrap();
        assert_eq!(written.lines().count(), 1);
        assert!(written.ends_with("}\n"));
    }

    #[test]
    fn invalid_metadata_is_omitted_without_inventing_a_cause() {
        let model = model("openai-codex-responses", "openai-codex", "codex-model");
        let context = context("session-42", 1);
        let identity = ModelIdentity {
            api: &model.api,
            provider: &model.provider,
            id: &model.id,
        };
        let event = ProviderDiagnosticEvent {
            elapsed_ms: -1.0,
            attempt: 0.0,
            max_attempts: Some(f64::NAN),
            http_status: Some(99.0),
            retry_after_ms: Some(f64::INFINITY),
            upstream_error_code: Some("access_token".to_owned()),
            request_id: Some("line\nbreak".to_owned()),
            ..error_event()
        };
        let line = serialize_error_record(&event, identity, &context).unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({
                "phase": "error",
                "timestamp": 1_700_000_000_123_u64,
                "provider": "openai-codex",
                "model": "codex-model",
                "sessionId": "session-42",
                "logicalRequestNumber": 1,
                "transport": "websocket-cached",
                "failureKind": "api"
            })
        );
    }

    #[test]
    fn identifiers_enforce_ascii_length_and_secret_sentinel_rules() {
        for bad in [
            "line\nbreak",
            "line\rbreak",
            "tab\tbreak",
            "null\0byte",
            "unicode\u{2028}break",
            "Bearer-secret",
            "sk-private",
            "access_token",
            "SECRET_SENTINEL",
            "password",
            "cookie",
            "authorization",
            "eyJhbGciOiJIUzI1NiJ9.payload",
            "{\"token\":\"private\"}",
            "",
            " padded ",
        ] {
            assert_eq!(validated_identifier(bad, 128), None, "identifier: {bad:?}");
        }
        assert_eq!(validated_identifier(&"c".repeat(64), 64), Some("c".repeat(64)));
        assert_eq!(validated_identifier(&"c".repeat(65), 64), None);
        assert_eq!(validated_identifier(&"r".repeat(128), 128), Some("r".repeat(128)));
        assert_eq!(validated_identifier(&"r".repeat(129), 128), None);
        assert_eq!(
            validated_identifier_js(&JsString::from("session-42"), 128),
            Some("session-42".into())
        );
        assert_eq!(validated_identifier_js(&JsString::from("séssion"), 128), None);
        assert_eq!(validated_identifier_js(&JsString::from(""), 128), None);
    }

    #[test]
    fn all_supported_transports_and_failure_kinds_are_serialized() {
        let model = model("openai-codex-responses", "openai-codex", "codex-model");
        let context = context("session-42", 1);
        let identity = ModelIdentity {
            api: &model.api,
            provider: &model.provider,
            id: &model.id,
        };
        for (transport, transport_name) in [
            (ProviderDiagnosticTransport::Sse, "sse"),
            (ProviderDiagnosticTransport::Websocket, "websocket"),
            (ProviderDiagnosticTransport::WebsocketCached, "websocket-cached"),
        ] {
            for (failure_kind, failure_name) in [
                (ProviderDiagnosticFailureKind::Api, "api"),
                (ProviderDiagnosticFailureKind::Transport, "transport"),
                (ProviderDiagnosticFailureKind::Protocol, "protocol"),
                (ProviderDiagnosticFailureKind::Aborted, "aborted"),
            ] {
                let event = ProviderDiagnosticEvent {
                    transport,
                    failure_kind,
                    ..error_event()
                };
                let line = serialize_error_record(&event, identity, &context).unwrap().unwrap();
                let record: Value = serde_json::from_str(&line).unwrap();
                assert_eq!(record["transport"], transport_name);
                assert_eq!(record["failureKind"], failure_name);
            }
        }
    }

    #[test]
    fn retry_serialization_never_copies_the_reason_or_model_headers() {
        let mut model = model("openai-codex-responses", "openai-codex", "codex-model");
        model.headers = Some(
            [("Authorization".to_owned(), "MODEL_SECRET".into())]
                .into_iter()
                .collect(),
        );
        let context = context("session-42", 8);
        let identity = ModelIdentity {
            api: &model.api,
            provider: &model.provider,
            id: &model.id,
        };
        let mut event = retry_event();
        event.reason = "Bearer PRIVATE_SECRET".into();
        let line = serialize_retry_record(&event, identity, &context, 1_700_000_000_124.0)
            .unwrap()
            .unwrap();
        assert!(!line.contains("SECRET"));
        assert!(!line.contains("reason"));
        assert!(!line.contains("headers"));
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({
                "phase": "retry",
                "timestamp": 1_700_000_000_124_u64,
                "provider": "openai-codex",
                "model": "codex-model",
                "sessionId": "session-42",
                "logicalRequestNumber": 8,
                "attempt": 3,
                "maxAttempts": 5,
                "retryLayer": "provider",
                "delayMs": 0.25
            })
        );
    }

    #[test]
    fn logical_request_numbers_are_one_based_and_independent_of_attempts() {
        let counter = AtomicU64::new(0);
        let first = ProviderDiagnosticContext::for_next_request("session-42".into(), &counter);
        let second = ProviderDiagnosticContext::for_next_request("session-42".into(), &counter);
        assert_eq!(first.logical_request_number, 1);
        assert_eq!(second.logical_request_number, 2);
        assert_eq!(counter.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn unsupported_apis_create_no_directory_or_file() {
        let directory = tempfile::tempdir().expect("temporary agent directory should exist");
        let agent_dir = JsString::from(directory.path().to_str().expect("temporary path must be UTF-8"));
        let logger = ProviderDiagnosticsLogger::new(&agent_dir, |_| {});
        let model = model("openai-completions", "openai", "gpt");
        let context = context("session-42", 1);
        logger.append_error(&error_event(), &model, &context);
        logger.append_retry(&retry_event(), &model, &context);
        assert!(!directory.path().join("logs").exists());
    }

    #[test]
    fn logger_restores_private_modes_and_appends_repeatedly() {
        let directory = tempfile::tempdir().expect("temporary agent directory should exist");
        let agent_dir = JsString::from(directory.path().to_str().expect("temporary path must be UTF-8"));
        let logger = ProviderDiagnosticsLogger::new(&agent_dir, |_| {});
        let model = model("openai-codex-responses", "openai-codex", "codex-model");
        let context = context("session-42", 9);
        logger.append_error(&error_event(), &model, &context);
        logger.append_error(&error_event(), &model, &context);
        assert_eq!(fs::read_to_string(&logger.file).unwrap().lines().count(), 2);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            fs::set_permissions(&logger.directory, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&logger.file, fs::Permissions::from_mode(0o644)).unwrap();
            logger.append_error(&error_event(), &model, &context);
            assert_eq!(
                fs::metadata(&logger.directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(fs::metadata(&logger.file).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::read_to_string(&logger.file).unwrap().lines().count(), 3);
        }
    }

    #[cfg(unix)]
    #[test]
    fn permission_denied_destination_warns_once_without_leaking_paths() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().expect("temporary agent directory should exist");
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let agent_dir = JsString::from(directory.path().to_str().expect("temporary path must be UTF-8"));
        let warnings = Arc::new(Mutex::new(Vec::new()));
        let warnings_for_logger = Arc::clone(&warnings);
        let logger = ProviderDiagnosticsLogger::new(&agent_dir, move |warning| {
            warnings_for_logger
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(warning.to_owned());
        });
        let model = model("openai-codex-responses", "openai-codex", "codex-model");
        let context = context("session-42", 1);
        logger.append_error(&error_event(), &model, &context);
        logger.append_retry(&retry_event(), &model, &context);
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            *warnings.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
            ["Provider diagnostics could not be written."]
        );
        assert!(!directory.path().join("logs").exists());
    }

    fn source_oracle(request: Value) -> Value {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let source_lock: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/porting/source-lock.json"
        )))
        .expect("source lock should be valid JSON");
        let source_worktree = PathBuf::from(
            source_lock["worktree"]
                .as_str()
                .expect("source worktree should be a string"),
        );
        let expected_commit = source_lock["commit"]
            .as_str()
            .expect("source commit should be a string");
        let actual_commit = Command::new("git")
            .arg("-C")
            .arg(&source_worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .expect("git should verify the pinned TypeScript source");
        assert!(actual_commit.status.success(), "git rev-parse must succeed");
        assert_eq!(
            String::from_utf8(actual_commit.stdout)
                .expect("git commit output must be UTF-8")
                .trim(),
            expected_commit,
            "TypeScript source must match the pinned commit"
        );

        let tsx = source_worktree.join("node_modules/.bin/tsx");
        let tsconfig = source_worktree.join("tsconfig.json");
        let source_module = source_worktree.join("packages/coding-agent/src/core/provider-diagnostics.ts");
        let oracle = manifest_dir.join("../../oracle/provider-diagnostics-oracle.ts");
        let output = Command::new(tsx)
            .arg("--tsconfig")
            .arg(tsconfig)
            .arg(oracle)
            .arg(source_module)
            .arg(serde_json::to_string(&request).expect("oracle request should serialize"))
            .output()
            .expect("pinned TypeScript oracle should start");
        assert!(
            output.status.success(),
            "pinned TypeScript oracle failed: {}",
            String::from_utf8(output.stderr).expect("oracle stderr must be UTF-8")
        );
        serde_json::from_slice(&output.stdout).expect("oracle response should be valid JSON")
    }
}
