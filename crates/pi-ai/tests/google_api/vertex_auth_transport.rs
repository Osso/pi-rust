//! Vertex credential tokens, retries, aborts, and timeouts.

use super::*;

#[tokio::test]
async fn service_account_tokens_are_signed_rs256_with_the_google_claims() {
    let credentials = format!("{FIXTURES}/service-account.json");
    let fetch = RecordingFetch::new(vec![token_response(), text_stream()]);
    let options = vertex_options(
        json!({"GOOGLE_APPLICATION_CREDENTIALS": credentials}),
        None,
        fetch.clone(),
    );
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Stop, "{message:?}");

    let requests = fetch.requests();
    assert_eq!(requests.len(), 2);
    let body = String::from_utf8(requests[0].body.clone().expect("token body")).expect("utf8");
    assert!(body.starts_with("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion="));
    let assertion = body
        .split('&')
        .find_map(|pair| pair.strip_prefix("assertion="))
        .expect("assertion");
    let mut parts = assertion.split('.');
    let header: Value = serde_json::from_slice(&base64url_decode(parts.next().unwrap())).expect("header");
    let claims: Value = serde_json::from_slice(&base64url_decode(parts.next().unwrap())).expect("claims");
    let signature = base64url_decode(parts.next().unwrap());
    assert_eq!(header, json!({"alg": "RS256"}));
    assert_eq!(claims["iss"], "test@test-project.iam.gserviceaccount.com");
    assert_eq!(claims["scope"], "https://www.googleapis.com/auth/cloud-platform");
    assert_eq!(claims["aud"], "https://oauth2.googleapis.com/token");
    assert_eq!(claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(), 3600);

    let private_key = std::fs::read_to_string(format!("{FIXTURES}/service-account-key.pem")).expect("key");
    let key = rsa::RsaPrivateKey::from_pkcs8_pem(&private_key).expect("private key");
    let verifying_key = VerifyingKey::<rsa::sha2::Sha256>::new(key.to_public_key());
    let signing_input = assertion.rsplit_once('.').expect("signature").0;
    verifying_key
        .verify(
            signing_input.as_bytes(),
            &Signature::try_from(signature.as_slice()).expect("signature"),
        )
        .expect("RS256 signature verifies");

    assert_eq!(requests[0].url, "https://oauth2.googleapis.com/token");
    assert_eq!(
        requests[1].headers.iter().find(|(name, _)| name == "authorization"),
        Some(&("authorization".to_owned(), "Bearer test-token".to_owned()))
    );
}

#[tokio::test]
async fn authorized_user_tokens_use_the_refresh_token_grant() {
    let credentials = format!("{FIXTURES}/authorized-user-form-encoding.json");
    let fetch = RecordingFetch::new(vec![token_response(), text_stream()]);
    let options = vertex_options(
        json!({"GOOGLE_APPLICATION_CREDENTIALS": credentials}),
        None,
        fetch.clone(),
    );
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Stop, "{message:?}");

    let body = String::from_utf8(fetch.requests()[0].body.clone().expect("token body")).expect("utf8");
    assert_eq!(
        body,
        "refresh_token=Az09+*_-.%7E%21%2B%27%28%29%2F%25%26%3D%C3%A9%F0%9F%98%80&client_id=id&client_secret=since+%2B%7E%3A*%27%C3%B1%F0%9F%9A%80&grant_type=refresh_token"
    );
    assert_eq!(
        fetch.requests()[0].headers,
        vec![
            ("accept".to_owned(), "*/*".to_owned()),
            (
                "content-type".to_owned(),
                "application/x-www-form-urlencoded;charset=UTF-8".to_owned()
            )
        ]
    );
}

#[tokio::test]
async fn sdk_error_text_vertex_refresh_uses_the_oauth_error_unless_reauth_is_required() {
    let cases = [
        (
            r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#,
            "invalid_grant",
        ),
        (
            r#"{ "error":"invalid_grant", "error_description":"reauth required", "error_subtype":"invalid_rapt" }"#,
            r#"{"error":"invalid_grant","error_description":"reauth required","error_subtype":"invalid_rapt"}"#,
        ),
        (
            r#"{"error":"invalid_request","error_description":"reauth required"}"#,
            "invalid_request",
        ),
    ];
    let credentials = format!("{FIXTURES}/authorized-user.json");
    for (body, expected) in cases {
        let (base_url, server) =
            sdk_error_http::serve_error_once("400 Bad Request", &[("content-type", "application/json")], body).await;
        let options = vertex_options(
            json!({"GOOGLE_APPLICATION_CREDENTIALS": credentials}),
            None,
            Arc::new(TokenLoopbackFetch(base_url)),
        );
        let message = collect(vertex_stream(
            vertex_model("gemini-3-flash-preview"),
            context(),
            options,
        ))
        .await;
        server.await.expect("OAuth error server");
        assert_eq!(message.stop_reason, pi_ai::types::StopReason::Error);
        assert_eq!(message.error_message, Some(expected.into()));
    }
}

#[tokio::test]
async fn vertex_does_not_add_provider_retries_after_token_authentication() {
    let credentials = format!("{FIXTURES}/service-account.json");
    let fetch = RecordingFetch::new(vec![
        token_response(),
        ScriptedResponse::json(500, r#"{"error":{"message":"boom"}}"#).with_header("retry-after", "0.001"),
        text_stream(),
    ]);
    let options = vertex_options(
        json!({"GOOGLE_APPLICATION_CREDENTIALS": credentials}),
        Some(1.0),
        fetch.clone(),
    );
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Error, "{message:?}");
    assert_eq!(
        message.error_message.as_ref().unwrap(),
        r#"{"error":{"message":"boom"}}"#
    );
    let requests = fetch.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url, "https://oauth2.googleapis.com/token");
    assert!(requests[1].url.contains(":streamGenerateContent"));
}

#[tokio::test]
async fn vertex_transport_failures_are_not_retried() {
    let fetch = RecordingFetch::new(vec![ScriptedResponse::throw("TypeError", "fetch failed")]);
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some(("AIzaSyRealKey".to_owned()).into()),
            fetch: Some(fetch.clone()),
            max_retries: Some(2.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Error);
    assert_eq!(
        message.error_message.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("fetch failed"))
    );
    assert_eq!(fetch.requests().len(), 1);
}

#[tokio::test]
async fn aborted_vertex_streams_report_an_aborted_message() {
    let signal_controller = pi_js_compat::abort::AbortController::new();
    let signal = signal_controller.signal();
    let fetch = RecordingFetch::with_abort_after_chunks(
        vec![ScriptedResponse::sse(&[
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\" more\"}]},\"finishReason\":\"STOP\"}]}\n\n",
        ])],
        1,
        signal_controller.clone(),
    );
    let options = StreamOptions {
        request: ProviderRequestOptions {
            api_key: Some(("AIzaSyRealKey".to_owned()).into()),
            fetch: Some(fetch),
            signal: Some(signal),
            ..Default::default()
        },
        ..Default::default()
    };
    let message = collect(pi_ai::api::google_vertex::stream(
        vertex_model("gemini-3-flash-preview"),
        context(),
        options,
    ))
    .await;
    assert_eq!(message.stop_reason, pi_ai::types::StopReason::Aborted);
    assert_eq!(
        message.error_message.as_ref(),
        Some(&pi_js_compat::js_json::JsString::from("This operation was aborted"))
    );
}

#[tokio::test(start_paused = true)]
async fn google_timeout_covers_response_headers_but_not_stream_body() {
    for api in ["google-generative-ai", "google-vertex"] {
        let timed_out = collect_timed_google_stream(api, Duration::from_millis(300), Duration::ZERO, None).await;
        assert_eq!(timed_out.stop_reason, pi_ai::types::StopReason::Error);
        assert!(
            timed_out
                .error_message
                .as_ref()
                .expect("timeout message")
                .to_utf8()
                .expect("valid timeout text")
                .contains("timed out after 40ms")
        );
        assert!(timed_out.content.is_empty());

        let completed = collect_timed_google_stream(api, Duration::ZERO, Duration::from_millis(120), None).await;
        assert_eq!(completed.stop_reason, pi_ai::types::StopReason::Stop);
        assert_eq!(
            serde_json::to_value(completed).unwrap()["content"],
            json!([{"type":"text","text":"late"}])
        );

        let controller = AbortController::new();
        let abort_controller = controller.clone();
        let abort_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            abort_controller.abort(None);
        });
        let aborted = collect_timed_google_stream(
            api,
            Duration::ZERO,
            Duration::from_millis(120),
            Some(controller.signal()),
        )
        .await;
        abort_task.await.expect("abort task");
        assert_eq!(aborted.stop_reason, pi_ai::types::StopReason::Aborted);
        assert!(aborted.content.is_empty());
    }
}
