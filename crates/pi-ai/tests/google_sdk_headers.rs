use serde_json::{Value, json};
use std::collections::BTreeSet;

fn normalize_sdk_runtime_versions(capture: &mut Value, model: &Value, stream: &Value) {
    let configured: BTreeSet<_> = [model.get("headers"), stream.get("headers")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .flat_map(|headers| headers.keys().map(|key| key.to_ascii_lowercase()))
        .collect();
    let Some(requests) = capture.get_mut("requests").and_then(Value::as_array_mut) else {
        return;
    };
    let sdk_header_names = ["user-agent", "x-goog-api-client"];
    let normalized_names: Vec<_> = sdk_header_names
        .into_iter()
        .filter(|name| !configured.contains(*name))
        .collect();
    for request in requests {
        for name in &normalized_names {
            if let Some(Value::String(value)) = request.get_mut("headers").and_then(|headers| headers.get_mut(*name)) {
                *value = mask_node_runtime_version(value);
            }
        }
    }
}

/// Replaces the `gl-node/<version>` component, which varies with the host Node.
fn mask_node_runtime_version(header: &str) -> String {
    header
        .split(' ')
        .map(|component| {
            if component.starts_with("gl-node/") {
                "gl-node/<host-version>"
            } else {
                component
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn runtime_normalization_preserves_sdk_identity_and_explicit_headers() {
    let mut captured = json!({"requests":[{"headers":{
        "user-agent":"google-genai-sdk/1.52.0 gl-node/v26.11.1",
        "x-goog-api-client":"google-genai-sdk/9.9.9 gl-rust/1 gl-node/v26.11.1"
    }}]});
    normalize_sdk_runtime_versions(&mut captured, &json!({}), &json!({}));
    assert_eq!(
        captured["requests"][0]["headers"]["user-agent"],
        "google-genai-sdk/1.52.0 gl-node/<host-version>"
    );
    assert_eq!(
        captured["requests"][0]["headers"]["x-goog-api-client"],
        "google-genai-sdk/9.9.9 gl-rust/1 gl-node/<host-version>"
    );
    let mut explicit = json!({"requests":[{"headers":{"user-agent":"custom gl-node/v26.11.1"}}]});
    let original = explicit.clone();
    normalize_sdk_runtime_versions(
        &mut explicit,
        &json!({"headers":{"User-Agent":"custom gl-node/v26.11.1"}}),
        &json!({}),
    );
    assert_eq!(explicit, original);
}
