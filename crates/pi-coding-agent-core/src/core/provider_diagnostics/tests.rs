use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pi_ai::request::{CallbackError, OnDiagnostic, OnRetry};
use pi_ai::types::{
    Model, ModelCost, ModelProperties, ProviderDiagnosticEvent, ProviderDiagnosticFailureKind, ProviderDiagnosticPhase,
    ProviderDiagnosticTransport, ProviderRetryEvent, Transport,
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
fn retry_callback_runs_once_after_logging_and_preserves_its_error() {
    let directory = tempfile::tempdir().expect("temporary agent directory should exist");
    let agent_dir = JsString::from(directory.path().to_str().expect("temporary path must be UTF-8"));
    let logger = Arc::new(ProviderDiagnosticsLogger::new(&agent_dir, |_| {}));
    let model = model("openai-codex-responses", "openai-codex", "callback-model");
    let file = logger.file.clone();
    let callback_count = Arc::new(AtomicUsize::new(0));
    let callback_count_for_hook = Arc::clone(&callback_count);
    let callback: OnRetry = Arc::new(move |event, callback_model| {
        callback_count_for_hook.fetch_add(1, Ordering::SeqCst);
        assert_eq!(callback_model.id, "callback-model");
        assert!(
            fs::read_to_string(&file)
                .unwrap()
                .contains("\"model\":\"callback-model\"")
        );
        assert_eq!(event.attempt, 3.0);
        Err(CallbackError::new("caller retry callback failed"))
    });
    let retry = wrap_on_retry(logger, context("session-42", 11), Some(callback));

    let error = retry(retry_event(), &model).expect_err("caller callback error");
    assert_eq!(error, CallbackError::new("caller retry callback failed"));
    assert_eq!(callback_count.load(Ordering::SeqCst), 1);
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
