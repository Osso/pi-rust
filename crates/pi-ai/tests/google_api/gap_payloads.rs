//! Payload replacement, stream part handling, thinking levels, retry metadata, and ADC quota headers.

use super::*;

#[tokio::test]
async fn gap_declaration_behavior_is_backend_specific_and_precedes_tool_config() {
    for behavior in [Value::Null, json!("NON_BLOCKING")] {
        let tools = json!([{"functionDeclarations":[{"name":"lookup", "behavior":behavior}]}]);
        let config = json!({"tools":tools,"toolConfig":{"includeServerSideToolInvocations":true}});
        let payload = replacement_config(config);
        assert_payload_rejected(
            "google-vertex",
            payload.clone(),
            "behavior parameter is not supported in Gemini Enterprise Agent Platform (previously known as Vertex AI).",
        )
        .await;
        let body: Value = serde_json::from_str(&sent_payload("google-generative-ai", payload).await).unwrap();
        assert_eq!(body["tools"], tools);
    }
}

#[tokio::test]
async fn gap_stream_parts_split_within_chunk_and_merge_across_chunks() {
    let events = [
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"A\"},{\"text\":\"B\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"C\"},{\"thought\":true,\"text\":\"D\"},{\"thought\":true,\"text\":\"E\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"text\":\"F\"}]},\"finishReason\":\"STOP\"}]}\n\n",
    ];
    for api in GOOGLE_APIS {
        let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&events)]);
        let result = collect(scripted_adapter(api, fetch, None)).await;
        assert_eq!(result.stop_reason, pi_ai::types::StopReason::Stop);
        assert_eq!(
            serde_json::to_value(result.content).unwrap(),
            json!([
                {"type":"text","text":"A"}, {"type":"text","text":"BC"},
                {"type":"thinking","thinking":"D"}, {"type":"thinking","thinking":"EF"}
            ])
        );
    }
}

#[tokio::test]
async fn gap_signature_only_parts_and_function_calls_have_distinct_blocks() {
    let events = [
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"thought\":true,\"thoughtSignature\":\"SIG_ONLY\"},{\"thoughtSignature\":\"TEXT_SIG\"},{\"thoughtSignature\":\"TOOL_SIG\",\"functionCall\":{\"id\":\"call_sig\",\"name\":\"lookup\",\"args\":{}}}]},\"finishReason\":\"STOP\"}]}\n\n",
    ];
    for api in GOOGLE_APIS {
        let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&events)]);
        let result = collect(scripted_adapter(api, fetch, None)).await;
        assert_eq!(result.stop_reason, pi_ai::types::StopReason::ToolUse);
        assert_eq!(
            serde_json::to_value(result.content).unwrap(),
            json!([
                {"type":"thinking","thinking":"","thinkingSignature":"SIG_ONLY"},
                {"type":"text","text":"","textSignature":"TEXT_SIG"},
                {"type":"toolCall","id":"call_sig","name":"lookup","arguments":{},"thoughtSignature":"TOOL_SIG"}
            ])
        );
    }
}

#[tokio::test]
async fn gap_finish_reason_promotes_only_stop_with_tool_calls() {
    use pi_ai::types::StopReason;
    for api in GOOGLE_APIS {
        for (reason, expected) in [
            ("STOP", StopReason::ToolUse),
            ("MAX_TOKENS", StopReason::Length),
            ("SAFETY", StopReason::Error),
        ] {
            let event = format!(
                "data: {{\"candidates\":[{{\"content\":{{\"parts\":[{{\"functionCall\":{{\"id\":\"call_1\",\"name\":\"lookup\",\"args\":{{}}}}}}]}},\"finishReason\":\"{reason}\"}}]}}\n\n"
            );
            let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&[&event])]);
            let result = collect(scripted_adapter(api, fetch, None)).await;
            assert_eq!(result.stop_reason, expected, "{api}: {reason}");
            assert_eq!(
                serde_json::to_value(result.content).unwrap(),
                json!([
                    {"type":"toolCall","id":"call_1","name":"lookup","arguments":{}}
                ])
            );
        }
    }
}

#[tokio::test]
async fn gap_stream_eof_without_truthy_finish_closes_text_before_error() {
    use pi_ai::types::{AssistantMessageEvent, StopReason};
    for api in GOOGLE_APIS {
        for reason in ["", ",\"finishReason\":null", ",\"finishReason\":\"\""] {
            let event = format!(
                "data: {{\"candidates\":[{{\"content\":{{\"parts\":[{{\"text\":\"partial\"}}]}}{reason}}}]}}\n\n"
            );
            let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&[&event])]);
            let mut stream = scripted_adapter(api, fetch, None);
            assert!(matches!(
                stream.next().await,
                Some(Ok(AssistantMessageEvent::Start { .. }))
            ));
            assert!(matches!(
                stream.next().await,
                Some(Ok(AssistantMessageEvent::TextStart { content_index: 0, .. }))
            ));
            assert!(
                matches!(stream.next().await, Some(Ok(AssistantMessageEvent::TextDelta { content_index:0, delta, .. })) if delta == "partial")
            );
            assert!(
                matches!(stream.next().await, Some(Ok(AssistantMessageEvent::TextEnd { content_index:0, content, .. })) if content == "partial")
            );
            assert!(matches!(
                stream.next().await,
                Some(Ok(AssistantMessageEvent::Error { .. }))
            ));
            assert!(stream.next().await.is_none());
            let result = stream.result().await.unwrap();
            assert_eq!(result.stop_reason, StopReason::Error);
            assert_eq!(
                result.error_message,
                Some("Google stream ended without finishReason".into())
            );
        }
    }
}

#[tokio::test]
async fn gap_replacement_contents_omit_null_fields_preserve_empty_and_false() {
    let input = json!([{"role":null,"parts":[
        {"functionCall":null,"functionResponse":null,"inlineData":null,"text":null,"thought":null,"thoughtSignature":null},
        {"text":"","thoughtSignature":"","thought":false}, {"text":"last"}
    ]}]);
    let expected = json!({"contents":[{"parts":[{}, {"text":"","thoughtSignature":"","thought":false}, {"text":"last"}]}],"generationConfig":{}});
    for api in GOOGLE_APIS {
        let payload = replacement(input.clone(), json!({}));
        let body: Value = serde_json::from_str(&sent_payload(api, payload).await).unwrap();
        assert_eq!(body, expected, "{api}");
    }
}

#[tokio::test]
async fn gap_nested_nulls_in_function_call_and_inline_data_are_filtered_only_in_studio() {
    let input = json!([{"role":"user","parts":[
        {"functionCall":{"id":null,"args":null,"name":null}},
        {"inlineData":{"data":null,"mimeType":null}},
        {"functionCall":{"id":null,"name":"lookup","args":{"key":null}}}
    ]}]);
    let studio_expected = json!([{"role":"user","parts":[
        {"functionCall":{}}, {"inlineData":{}}, {"functionCall":{"name":"lookup","args":{"key":null}}}
    ]}]);
    for (api, expected) in [
        ("google-generative-ai", studio_expected),
        ("google-vertex", input.clone()),
    ] {
        let body: Value =
            serde_json::from_str(&sent_payload(api, replacement(input.clone(), json!({}))).await).unwrap();
        assert_eq!(body["contents"], expected, "{api}");
    }
}

#[tokio::test]
async fn gap_studio_rejects_unsupported_part_members_in_conversion_order() {
    let partial = json!({"functionCall":{"partialArgs":null,"willContinue":null},"inlineData":{"displayName":null}});
    let will = json!({"functionCall":{"willContinue":null},"inlineData":{"displayName":null}});
    let display = json!({"inlineData":{"displayName":null}});
    let cases = [
        (json!([partial.clone()]), json!([display.clone()]), "partialArgs"),
        (json!([will.clone()]), json!([partial.clone()]), "willContinue"),
        (
            json!([display.clone(), partial.clone()]),
            json!([partial.clone()]),
            "displayName",
        ),
        (
            json!([{"text":"patched"}]),
            json!([will.clone(), partial.clone()]),
            "willContinue",
        ),
        (json!([{"text":"patched"}]), json!([partial.clone()]), "partialArgs"),
        (json!([{"text":"patched"}]), json!([display.clone()]), "displayName"),
    ];
    for (parts, system_parts, field) in cases {
        let contents = json!([{"role":"user","parts":parts}]);
        let instruction = json!({"role":"user","parts":system_parts});
        let payload = replacement(contents.clone(), json!({"systemInstruction":instruction}));
        let error = format!("{field} parameter is not supported in Gemini API.");
        assert_payload_rejected("google-generative-ai", payload.clone(), &error).await;
        let body: Value = serde_json::from_str(&sent_payload("google-vertex", payload).await).unwrap();
        assert_eq!(
            body,
            json!({"contents":contents,"systemInstruction":instruction,"generationConfig":{}})
        );
    }
}

#[tokio::test]
async fn gap_replacement_null_config_fields_are_omitted_and_zero_temperature_survives() {
    let payload = replacement_config(json!({"systemInstruction":null,"toolConfig":null,"tools":null,"temperature":0}));
    for api in GOOGLE_APIS {
        let body: Value = serde_json::from_str(&sent_payload(api, payload.clone()).await).unwrap();
        assert_eq!(
            body,
            json!({"contents":[{"role":"user","parts":[{"text":"patched"}]}],"generationConfig":{"temperature":0}})
        );
    }
}

#[tokio::test]
async fn gap_declarations_filter_and_order_vertex_fields_but_pass_studio_fields_through() {
    let declaration = json!({
        "responseJsonSchema":{"default":null}, "response":{"type":"OBJECT"},
        "parametersJsonSchema":{"default":null}, "parameters":{"type":"OBJECT"},
        "name":"lookup", "description":"Find key", "unknown":null
    });
    let tools = json!([{"functionDeclarations":[declaration, {"name":"second","description":null,"parameters":null,"parametersJsonSchema":null,"response":null,"responseJsonSchema":null}]}]);
    let payload = replacement_config(json!({"tools":tools}));
    let studio: Value = serde_json::from_str(&sent_payload("google-generative-ai", payload.clone()).await).unwrap();
    assert_eq!(studio["tools"], tools);
    let vertex = sent_payload("google-vertex", payload).await;
    assert_eq!(
        vertex,
        concat!(
            r#"{"contents":[{"parts":[{"text":"patched"}],"role":"user"}],"tools":[{"functionDeclarations":["#,
            r#"{"description":"Find key","name":"lookup","parameters":{"type":"OBJECT"},"parametersJsonSchema":{"default":null},"response":{"type":"OBJECT"},"responseJsonSchema":{"default":null}},"#,
            r#"{"name":"second"}]}],"generationConfig":{}}"#
        )
    );
}

#[tokio::test]
async fn gap_enhanced_civic_answers_checks_follow_model_and_contents_validation() {
    for value in [json!(false), Value::Null] {
        let payload = replacement_config(json!({"enableEnhancedCivicAnswers":value}));
        assert_payload_rejected("google-vertex", payload.clone(), "enableEnhancedCivicAnswers parameter is not supported in Gemini Enterprise Agent Platform (previously known as Vertex AI).").await;
        let studio: Value = serde_json::from_str(&sent_payload("google-generative-ai", payload.clone()).await).unwrap();
        let expected = if value.is_null() {
            json!({})
        } else {
            json!({"enableEnhancedCivicAnswers":false})
        };
        assert_eq!(studio["generationConfig"], expected);
        let mut empty_contents = payload;
        empty_contents["contents"] = json!([]);
        assert_payload_rejected("google-vertex", empty_contents.clone(), "contents are required").await;
        empty_contents["model"] = json!("");
        assert_payload_rejected(
            "google-vertex",
            empty_contents,
            "model is required and must be a string",
        )
        .await;
    }
}

#[tokio::test]
async fn gap_tool_config_retains_empty_objects_and_orders_non_null_fields() {
    let cases = [
        (json!({}), r"{}"),
        (json!({"retrievalConfig":null,"functionCallingConfig":null}), r"{}"),
        (
            json!({"functionCallingConfig":{"mode":"ANY"},"retrievalConfig":null}),
            r#"{"functionCallingConfig":{"mode":"ANY"}}"#,
        ),
        (
            json!({"retrievalConfig":{"disableAttribution":true},"functionCallingConfig":null}),
            r#"{"retrievalConfig":{"disableAttribution":true}}"#,
        ),
        (
            json!({"functionCallingConfig":{"mode":"ANY"},"retrievalConfig":{"disableAttribution":true}}),
            r#"{"retrievalConfig":{"disableAttribution":true},"functionCallingConfig":{"mode":"ANY"}}"#,
        ),
    ];
    for api in GOOGLE_APIS {
        for (input, expected) in &cases {
            let body = sent_payload(api, replacement_config(json!({"toolConfig":input}))).await;
            assert_eq!(
                body,
                format!(
                    r#"{{"contents":[{{"parts":[{{"text":"patched"}}],"role":"user"}}],"toolConfig":{expected},"generationConfig":{{}}}}"#
                )
            );
        }
    }
}

#[tokio::test]
async fn gap_function_calling_config_filters_and_orders_studio_fields_only() {
    let cases = [
        (
            json!({"mode":"ANY","allowedFunctionNames":["lookup"],"unknown":null}),
            r#"{"allowedFunctionNames":["lookup"],"mode":"ANY"}"#,
        ),
        (json!({"mode":null,"allowedFunctionNames":null,"unknown":true}), "{}"),
    ];
    for (input, studio) in cases {
        let payload = replacement_config(json!({"toolConfig":{"functionCallingConfig":input}}));
        let vertex = serde_json::to_string(&input).unwrap();
        for (api, expected) in [("google-generative-ai", studio), ("google-vertex", vertex.as_str())] {
            let body = sent_payload(api, payload.clone()).await;
            assert_eq!(
                body,
                format!(
                    r#"{{"contents":[{{"parts":[{{"text":"patched"}}],"role":"user"}}],"toolConfig":{{"functionCallingConfig":{expected}}},"generationConfig":{{}}}}"#
                )
            );
        }
    }
}

#[tokio::test]
async fn gap_stream_function_call_arguments_is_vertex_only_even_when_null() {
    for value in [json!(true), json!(false), Value::Null] {
        let config = json!({"functionCallingConfig":{"mode":"ANY","streamFunctionCallArguments":value}});
        let payload = replacement_config(json!({"toolConfig":config}));
        assert_payload_rejected(
            "google-generative-ai",
            payload.clone(),
            "streamFunctionCallArguments parameter is not supported in Gemini API.",
        )
        .await;
        let body: Value = serde_json::from_str(&sent_payload("google-vertex", payload).await).unwrap();
        assert_eq!(body["toolConfig"], config);
    }
}

#[tokio::test]
async fn gap_include_server_side_tool_invocations_is_studio_only_even_when_null() {
    for value in [json!(true), json!(false), Value::Null] {
        let config = json!({"includeServerSideToolInvocations":value});
        let payload = replacement_config(json!({"toolConfig":config}));
        assert_payload_rejected("google-vertex", payload.clone(), "includeServerSideToolInvocations parameter is not supported in Gemini Enterprise Agent Platform (previously known as Vertex AI).").await;
        let expected = if value.is_null() { json!({}) } else { config };
        let body: Value = serde_json::from_str(&sent_payload("google-generative-ai", payload).await).unwrap();
        assert_eq!(body["toolConfig"], expected);
    }
}

#[tokio::test]
async fn gap_payload_headers_fail_with_exact_validation_errors_before_http() {
    let cases = [
        (
            json!({"Bad Name":"value"}),
            "Headers.append: \"Bad Name\" is an invalid header name.",
        ),
        (
            json!({"x-invalid":" \tfirst\nsecond\t "}),
            "Headers.append: \"first\nsecond\" is an invalid header value.",
        ),
        (
            json!({"x-invalid":" \tfirst\rsecond\t "}),
            "Headers.append: \"first\rsecond\" is an invalid header value.",
        ),
        (
            json!({"x-invalid":" \tfirst\u{0}second\t "}),
            "Headers.append: \"first\u{0}second\" is an invalid header value.",
        ),
    ];
    for api in GOOGLE_APIS {
        for (headers, error) in &cases {
            let payload = replacement_config(json!({"httpOptions":{"headers":headers}}));
            assert_payload_rejected(api, payload, error).await;
        }
    }
}

#[tokio::test]
async fn gap_prompt_block_reason_retains_unpaired_utf16_units() {
    let chunk =
        "data: {\"candidates\":[{\"finishReason\":\"STOP\"}],\"promptFeedback\":{\"blockReason\":\"\\ud800\"}}\n\n";
    let mut stream = open_scripted_google_stream(&[chunk]).await;
    let feedback = stream.next_chunk().await.unwrap().unwrap().prompt_feedback.unwrap();
    let block_reason: pi_js_compat::js_json::JsString = feedback.block_reason.unwrap();
    assert_eq!(block_reason.units(), [0xd800]);
    let mut expected: Vec<u16> = "Prompt blocked: ".encode_utf16().collect();
    expected.push(0xd800);
    for api in GOOGLE_APIS {
        let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&[chunk])]);
        let result = collect(scripted_adapter(api, fetch, None)).await;
        assert_eq!(result.stop_reason, pi_ai::types::StopReason::Error);
        assert_eq!(result.error_message.unwrap().units(), expected);
    }
}

#[tokio::test]
async fn gap_google_thinking_level_maps_match_case_insensitively_or_use_normal_level() {
    for (model, fallback, fallback_when_low_disabled) in [
        (gemini_model("gemini-3-flash-preview"), "LOW", "MEDIUM"),
        (vertex_model("gemini-3-flash-preview"), "LOW", "MEDIUM"),
        (gemini_model("gemma-4-26b-it"), "MINIMAL", "HIGH"),
    ] {
        for (map, expected) in [
            (json!({}), fallback),
            (json!({"low":null}), fallback_when_low_disabled),
            (json!({"low":"hıgh"}), "HIGH"),
            (json!({"low":"medium"}), "MEDIUM"),
        ] {
            assert_eq!(
                mapped_thinking_level(model.clone(), map).await,
                expected,
                "{}",
                model.id
            );
        }
    }
}

#[tokio::test]
async fn gap_google_errors_preserve_retry_delay_metadata_when_available() {
    let cases = [
        (
            r#"{"error":{"code":429,"status":"RESOURCE_EXHAUSTED","details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"120.500s"}]}}"#,
            Some(120_500.0),
        ),
        (r#"{"error":{"message":"Please try again in 2m4s."}}"#, Some(124_000.0)),
        (
            r#"{"error":{"message":"Please retry in 41.297487613s."}}"#,
            Some(41_297.0),
        ),
        (r#"{"error":{"message":"Quota exceeded."}}"#, None),
    ];
    for api in GOOGLE_APIS {
        for (body, expected) in cases {
            let fetch = RecordingFetch::new(vec![ScriptedResponse::json(429, body)]);
            let result = collect(scripted_adapter(api, fetch, None)).await;
            assert_eq!(result.stop_reason, pi_ai::types::StopReason::Error);
            assert_eq!(result.retry_after_ms, expected, "{api}: {body}");
        }
    }
}

#[tokio::test]
async fn gap_vertex_adc_quota_header_respects_discovery_and_request_precedence() {
    const CHILD_HOME: &str = "PI_GOOGLE_QUOTA_TEST_HOME";
    if let Some(home) = std::env::var_os(CHILD_HOME) {
        let home = std::path::PathBuf::from(home);
        let user = home.join(".config/gcloud/application_default_credentials.json");
        let service = home.join("service.json");
        let empty = home.join("empty.json");
        assert_adc_quota_header(Some(&user), None, Some("user-billing")).await;
        assert_adc_quota_header(Some(&service), None, Some("service-billing")).await;
        assert_adc_quota_header(Some(&empty), None, None).await;
        assert_adc_quota_header(Some(&user), Some("request-billing"), Some("request-billing")).await;
        assert_adc_quota_header(Some(&user), Some(""), Some("")).await;
        assert_adc_quota_header(None, None, Some("process-billing")).await;
        let fetch = RecordingFetch::new(vec![text_stream()]);
        let result = collect(scripted_adapter("google-vertex", fetch.clone(), None)).await;
        assert_eq!(result.stop_reason, pi_ai::types::StopReason::Stop);
        assert_eq!(fetch.requests().len(), 1);
        assert_eq!(quota_header(&fetch.requests()[0]), None);
        return;
    }
    let home = std::env::temp_dir().join(format!("pi-google-quota-{}", std::process::id()));
    let gcloud = home.join(".config/gcloud");
    std::fs::create_dir_all(&gcloud).unwrap();
    write_quota_credentials(
        "authorized-user.json",
        &gcloud.join("application_default_credentials.json"),
        "user-billing",
    );
    write_quota_credentials("service-account.json", &home.join("service.json"), "service-billing");
    write_quota_credentials("authorized-user.json", &home.join("empty.json"), "");
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "google_api::gap_payloads::gap_vertex_adc_quota_header_respects_discovery_and_request_precedence",
            "--nocapture",
        ])
        .env(CHILD_HOME, &home)
        .env("HOME", &home)
        .env("GOOGLE_CLOUD_QUOTA_PROJECT", "process-billing")
        .env_remove("GOOGLE_APPLICATION_CREDENTIALS")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    assert!(
        output.status.success(),
        "quota test child: {} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
