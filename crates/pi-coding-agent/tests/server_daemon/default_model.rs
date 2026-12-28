use super::*;
use serde_json::{Value, json};

const MODELS: &str = r#"{"providers":{"local":{"baseUrl":"http://127.0.0.1:9/v1","api":"openai-completions","apiKey":"key","models":[
    {"id":"thinker","name":"Thinker","reasoning":true},{"id":"plain","name":"Plain"}]}}}"#;

fn read_json(path: std::path::PathBuf) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

/// The host default changes only through this command; managed projects see it without a server restart.
#[tokio::test]
async fn the_default_model_of_new_sessions_is_read_and_set() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true,"federation":{"allow":[]}}));
    std::fs::write(fixture.path("agent/models.json"), MODELS).unwrap();
    let (mut server, mut client) = fixture.start().await;

    let set =
        json!({"id":"set","type":"set_default_model","provider":"local","modelId":"thinker","thinkingLevel":"low"});
    let data = daemon_data(daemon_request(&mut client, set).await);
    assert_eq!(
        (&data["provider"], &data["modelId"], &data["thinkingLevel"]),
        (&json!("local"), &json!("thinker"), &json!("low"))
    );
    let local: Vec<_> = data["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|model| model["provider"] == "local")
        .collect();
    assert_eq!(local.len(), 2);
    assert_eq!(
        local[1],
        &json!({"provider":"local","id":"plain","name":"Plain","thinkingLevels":["off"]})
    );

    for (request, code) in [
        (json!({"provider":"local","modelId":"missing"}), "unknown_model"),
        (json!({"provider":"local"}), "invalid_request"),
        (
            json!({"provider":"local","modelId":"plain","thinkingLevel":"huge"}),
            "invalid_request",
        ),
        (json!({}), "invalid_request"),
    ] {
        let mut frame = json!({"id":"refused","type":"set_default_model"});
        frame
            .as_object_mut()
            .unwrap()
            .extend(request.as_object().unwrap().clone());
        let response = daemon_request(&mut client, frame).await;
        assert_eq!(response["error"]["code"], code, "{response}");
    }

    let effort = json!({"id":"effort","type":"set_default_model","thinkingLevel":"high"});
    daemon_data(daemon_request(&mut client, effort).await);
    let read = daemon_data(daemon_request(&mut client, json!({"id":"get","type":"get_default_model"})).await);
    assert_eq!(
        (&read["modelId"], &read["thinkingLevel"]),
        (&json!("thinker"), &json!("high"))
    );
    for path in ["agent/settings.json", "runtime/pi/project-models/preferences.json"] {
        let saved = read_json(fixture.path(path));
        assert_eq!(saved["defaultProvider"], "local", "{path}");
        assert_eq!(saved["defaultModel"], "thinker", "{path}");
        assert_eq!(saved["defaultThinkingLevel"], "high", "{path}");
    }
    fixture.stop(&mut server).await;
}
