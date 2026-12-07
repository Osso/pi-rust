use pi_js_compat::number::is_safe_integer;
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
        if let Some(callback) = &callback {
            callback(event, model)
        } else {
            let completed: BoxFuture<'static, Result<(), CallbackError>> = Box::pin(async { Ok(()) });
            Ok(completed)
        }
    })
}

pub(crate) fn wrap_on_retry(
    logger: Arc<ProviderDiagnosticsLogger>,
    context: ProviderDiagnosticContext,
    callback: Option<OnRetry>,
) -> OnRetry {
    Arc::new(move |event, model| {
        logger.append_retry(&event, model, &context);
        match &callback {
            Some(callback) => callback(event, model),
            None => Ok(()),
        }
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
mod tests;
