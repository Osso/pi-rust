use pi_js_compat::js_json::{JsString, JsValue, object_entries_lossless};
use regex::Regex;
use std::sync::{Arc, OnceLock};

use crate::request::{OnDiagnostic, now_millis};
use crate::types::{
    Model, ProviderDiagnosticEvent, ProviderDiagnosticFailureKind, ProviderDiagnosticPhase, ProviderDiagnosticTransport,
};

struct Attempt {
    transport: ProviderDiagnosticTransport,
    number: f64,
    max_attempts: Option<f64>,
    started_at: f64,
}

struct Response {
    status: f64,
    request_id: Option<JsString>,
    retry_after_ms: Option<f64>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct DiagnosticMetadata {
    upstream_error_code: Option<String>,
    request_id: Option<String>,
}

/// Emits one metadata-only event for each failed Codex transport attempt.
pub(crate) struct CodexDiagnosticObserver {
    callback: OnDiagnostic,
    model: Model,
    attempt: Option<Attempt>,
    response: Option<Response>,
    emitted: bool,
}

impl CodexDiagnosticObserver {
    pub(crate) fn new(callback: OnDiagnostic, model: Model) -> Self {
        Self {
            callback,
            model,
            attempt: None,
            response: None,
            emitted: false,
        }
    }

    pub(crate) fn begin(&mut self, transport: ProviderDiagnosticTransport, number: f64, max_attempts: Option<f64>) {
        self.attempt = Some(Attempt {
            transport,
            number,
            max_attempts,
            started_at: now_millis() as f64,
        });
        self.response = None;
        self.emitted = false;
    }

    pub(crate) fn set_transport(&mut self, transport: ProviderDiagnosticTransport) {
        if let Some(attempt) = &mut self.attempt {
            attempt.transport = transport;
        }
    }

    pub(crate) fn receive_response(&mut self, status: u16, request_id: Option<&str>, retry_after_ms: Option<f64>) {
        self.response = Some(Response {
            status: f64::from(status),
            request_id: request_id.map(JsString::from),
            retry_after_ms,
        });
    }

    pub(crate) fn fail_http(&mut self, body: &str) {
        let payload = serde_json::from_str::<JsValue>(body).ok();
        self.emit(ProviderDiagnosticFailureKind::Api, payload.as_ref());
    }

    pub(crate) fn fail(&mut self, failure_kind: ProviderDiagnosticFailureKind, payload: Option<&JsValue>) {
        self.emit(failure_kind, payload);
    }

    fn emit(&mut self, failure_kind: ProviderDiagnosticFailureKind, payload: Option<&JsValue>) {
        let Some(attempt) = &self.attempt else {
            return;
        };
        if self.emitted {
            return;
        }
        self.emitted = true;

        let event = error_event(attempt, self.response.as_ref(), failure_kind, payload);
        let callback = Arc::clone(&self.callback);
        let model = self.model.clone();
        let future = if let Ok(future) = callback(event, model) {
            future
        } else {
            warn_observer_failure();
            return;
        };

        tokio::spawn(async move {
            if future.await.is_err() {
                warn_observer_failure();
            }
        });
    }
}

/// Error-phase diagnostic for `attempt`, enriched with the HTTP response and error payload.
fn error_event(
    attempt: &Attempt,
    response: Option<&Response>,
    failure_kind: ProviderDiagnosticFailureKind,
    payload: Option<&JsValue>,
) -> ProviderDiagnosticEvent {
    let timestamp = now_millis() as f64;
    let metadata = extract_metadata(payload, response.and_then(|response| response.request_id.as_ref()));
    ProviderDiagnosticEvent {
        phase: ProviderDiagnosticPhase::Error,
        timestamp,
        elapsed_ms: (timestamp - attempt.started_at).max(0.0),
        transport: attempt.transport,
        attempt: attempt.number,
        max_attempts: attempt.max_attempts,
        failure_kind,
        http_status: response.map(|response| response.status),
        retry_after_ms: response
            .and_then(|response| response.retry_after_ms)
            .filter(|delay| delay.is_finite()),
        upstream_error_code: metadata.upstream_error_code,
        request_id: metadata.request_id,
    }
}

fn extract_metadata(payload: Option<&JsValue>, supplied_id: Option<&JsString>) -> DiagnosticMetadata {
    let event = payload.and_then(JsValue::as_object);
    let response = event.and_then(|event| object_field(event, "response"));
    let error = event
        .and_then(|event| object_field(event, "error"))
        .or_else(|| response.and_then(|response| object_field(response, "error")));
    let header_id = event.and_then(header_request_id);

    let code = metadata_error_code(event, error);
    let supplied_id = supplied_id.cloned().map(JsValue::String);
    let candidate_id = supplied_id
        .as_ref()
        .or_else(|| header_id.filter(|value| !value.is_null()))
        .or_else(|| event.and_then(|event| non_nullish(event.get("request_id"))))
        .or_else(|| error.and_then(|error| non_nullish(error.get("request_id"))))
        .or_else(|| response.and_then(|response| non_nullish(response.get("request_id"))));
    let message = non_nullish(event.and_then(|event| event.get("message")))
        .or_else(|| error.and_then(|error| non_nullish(error.get("message"))))
        .and_then(JsValue::as_string);

    let request_id = parse_request_id(candidate_id, message);

    DiagnosticMetadata {
        upstream_error_code: validated_ascii_string(code, error_code_pattern()),
        request_id,
    }
}

fn metadata_error_code<'a>(
    event: Option<&'a pi_js_compat::js_json::JsObject>,
    error: Option<&'a pi_js_compat::js_json::JsObject>,
) -> Option<&'a JsValue> {
    non_nullish(event.and_then(|event| event.get("code")))
        .or_else(|| error.and_then(|error| non_nullish(error.get("code"))))
        .or_else(|| error.and_then(|error| non_nullish(error.get("type"))))
}

fn object_field<'a>(
    object: &'a pi_js_compat::js_json::JsObject,
    name: &str,
) -> Option<&'a pi_js_compat::js_json::JsObject> {
    object.get(name).and_then(JsValue::as_object)
}

fn header_request_id(event: &pi_js_compat::js_json::JsObject) -> Option<&JsValue> {
    event.get("headers").and_then(JsValue::as_object).and_then(|headers| {
        object_entries_lossless(headers)
            .into_iter()
            .find(|(name, _)| name.to_lowercase() == "x-request-id")
            .map(|(_, value)| value)
    })
}

fn parse_request_id(candidate_id: Option<&JsValue>, message: Option<&JsString>) -> Option<String> {
    match candidate_id {
        Some(candidate) => validated_ascii_string(Some(candidate), request_id_pattern()),
        None => message.and_then(|message| {
            let message = message.to_utf8().ok()?;
            server_message_id_pattern()
                .captures(&message)?
                .get(1)
                .map(|value| value.as_str().to_owned())
        }),
    }
}

fn non_nullish(value: Option<&JsValue>) -> Option<&JsValue> {
    value.filter(|value| !value.is_null())
}

fn validated_ascii_string(value: Option<&JsValue>, pattern: &Regex) -> Option<String> {
    value
        .and_then(JsValue::as_string)
        .and_then(|value| value.to_utf8().ok())
        .filter(|value| pattern.is_match(value))
}

fn error_code_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| Regex::new(r"^[a-z][a-z0-9_]{0,63}$").expect("constant error-code regex is valid"))
}

fn request_id_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i-u)^(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|req[_-][a-z0-9_-]{1,96})$")
            .expect("constant request-id regex is valid")
    })
}

fn server_message_id_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i-u)Please include the request ID ([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}) in your message\.")
            .expect("constant server-message regex is valid")
    })
}

fn warn_observer_failure() {
    use std::io::Write;

    // Like the source console.warn guard, a failed secondary warning sink must not change provider behavior.
    let _ = writeln!(std::io::stderr().lock(), "Provider diagnostic observer failed");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn metadata_accepts_only_bounded_codes_and_request_ids() {
        let payload = JsValue::from(json!({
            "error": {
                "code": "server_error",
                "request_id": "req_source_1",
                "message": "Please include the request ID 123e4567-e89b-12d3-a456-426614174000 in your message.",
                "secret": "not metadata"
            }
        }));
        let metadata = extract_metadata(Some(&payload), None);
        assert_eq!(metadata.upstream_error_code.as_deref(), Some("server_error"));
        assert_eq!(metadata.request_id.as_deref(), Some("req_source_1"));

        let invalid = JsValue::from(json!({
            "error": {
                "code": "Secret\nBearer",
                "request_id": "not an id",
                "message": "arbitrary prose contains 123e4567-e89b-12d3-a456-426614174000"
            }
        }));
        assert_eq!(extract_metadata(Some(&invalid), None), DiagnosticMetadata::default());
    }

    #[test]
    fn request_id_phrase_and_metadata_bounds_match_the_source_patterns() {
        let request_id = "123e4567-e89b-12d3-a456-426614174000";
        let phrase = JsValue::from(json!({
            "error": {
                "type": "server_error",
                "message": format!("Please include the request ID {request_id} in your message."),
            }
        }));
        let metadata = extract_metadata(Some(&phrase), None);
        assert_eq!(metadata.upstream_error_code.as_deref(), Some("server_error"));
        assert_eq!(metadata.request_id.as_deref(), Some(request_id));

        let maximum = JsValue::from(json!({
            "code": format!("a{}", "b".repeat(63)),
            "request_id": format!("req_{}", "x".repeat(96)),
        }));
        let metadata = extract_metadata(Some(&maximum), None);
        assert_eq!(metadata.upstream_error_code.as_ref().map(String::len), Some(64));
        assert_eq!(metadata.request_id.as_ref().map(String::len), Some(100));

        let too_long = JsValue::from(json!({
            "code": format!("a{}", "b".repeat(64)),
            "request_id": format!("req_{}", "x".repeat(97)),
        }));
        assert_eq!(extract_metadata(Some(&too_long), None), DiagnosticMetadata::default());
    }

    #[test]
    fn request_id_case_folding_matches_javascript_without_unicode_folding() {
        let uppercase = JsValue::from(json!({"request_id": "REQ_ABC"}));
        assert_eq!(
            extract_metadata(Some(&uppercase), None).request_id.as_deref(),
            Some("REQ_ABC")
        );

        let unicode_fold = JsValue::from(json!({"request_id": "reK_abc"}));
        assert_eq!(
            extract_metadata(Some(&unicode_fold), None),
            DiagnosticMetadata::default()
        );

        let request_id = "123e4567-e89b-12d3-a456-426614174000";
        let unicode_phrase = JsValue::from(json!({
            "message": format!("Pleaſe include the request ID {request_id} in your message."),
        }));
        assert_eq!(
            extract_metadata(Some(&unicode_phrase), None),
            DiagnosticMetadata::default()
        );
    }

    #[test]
    fn supplied_request_id_takes_precedence_and_must_pass_validation() {
        let payload = JsValue::from(json!({"error":{"code":"server_error","request_id":"req_body"}}));
        let valid = JsString::from("req_header");
        assert_eq!(
            extract_metadata(Some(&payload), Some(&valid)).request_id.as_deref(),
            Some("req_header")
        );

        let invalid = JsString::from("secret header");
        assert_eq!(extract_metadata(Some(&payload), Some(&invalid)).request_id, None);
    }
}
