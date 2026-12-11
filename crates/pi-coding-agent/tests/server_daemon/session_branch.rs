//! `fork_session`, `clone_session`, and `import_session` on a real daemon.

use super::*;

#[tokio::test]
async fn server_fork_and_clone_preserve_running_source() {
    use pi_coding_agent::core::permissions::presets::SandboxProfileName;
    use pi_coding_agent::core::session_control_db::{read_session_sandbox_profile, write_session_sandbox_profile};
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("branch-source");
    write_session_sandbox_profile(
        fixture.db(),
        path.to_str().unwrap(),
        "branch-source",
        SandboxProfileName::ReadOnly,
    )
    .unwrap();
    let mut records = std::fs::read_to_string(&path).unwrap();
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let millis = pi_js_compat::date::date_parse_millis(&now).unwrap();
    let mut answer: serde_json::Value = serde_json::from_str(records.lines().last().unwrap()).unwrap();
    answer["id"] = json!("fourth");
    answer["parentId"] = json!("third");
    answer["message"]["content"][0]["text"] = json!("Second answer.");
    records.push_str(&format!("{}\n", json!({"type":"message","id":"third","parentId":"second","timestamp":now,"message":{"role":"user","content":"Edit this prompt","timestamp":millis}})));
    records.push_str(&format!("{answer}\n"));
    std::fs::write(&path, records).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let source = daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"resume","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":"branch-source"}),
        )
        .await,
    )["session"]
        .clone();
    let original = std::fs::read(&path).unwrap();
    for (command, entry, text, count) in [
        ("fork_session", Some("third"), Some("Edit this prompt"), 2),
        ("clone_session", None, None, 4),
        ("fork_session", Some("first"), Some("Fixture prompt"), 0),
    ] {
        let mut request = json!({"id":command,"type":command,"sessionId":"branch-source"});
        if let Some(entry) = entry {
            request["entryId"] = json!(entry);
        }
        let data = daemon_data(daemon_request(&mut client, request).await);
        assert_eq!(data["text"].as_str(), text);
        let session = &data["session"];
        assert_ne!(session["sessionId"], source["sessionId"]);
        assert_eq!(session["cwd"], source["cwd"]);
        assert_eq!(session["owner"], "server");
        assert_eq!(session["attachment"], "rpc");
        assert_eq!(
            read_session_sandbox_profile(
                fixture.db(),
                session["sessionPath"].as_str().unwrap(),
                session["sessionId"].as_str().unwrap(),
            )
            .unwrap(),
            Some(SandboxProfileName::ReadOnly)
        );
        let transcript = std::fs::read_to_string(session["sessionPath"].as_str().unwrap()).unwrap();
        let messages: Vec<_> = transcript
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|entry| entry["type"] == "message")
            .collect();
        assert_eq!(messages.len(), count);
        if count > 0 {
            assert_eq!(messages[0]["message"]["content"], "Fixture prompt");
            assert_eq!(messages[1]["message"]["content"][0]["text"], "Done.");
        }
        if count == 4 {
            assert_eq!(messages[2]["message"]["content"], "Edit this prompt");
            assert_eq!(messages[3]["message"]["content"][0]["text"], "Second answer.");
        }
        assert!(
            std::fs::read(&path).unwrap() == original,
            "{command} changed source bytes"
        );
    }
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn server_fork_and_clone_validate_requests() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("branch-source");
    let (mut server, mut client) = fixture.start().await;
    for (mut request, code) in [
        (
            json!({"type":"fork_session","sessionId":"branch-source","entryId":"missing"}),
            "not_found",
        ),
        (json!({"type":"clone_session","sessionId":"unknown"}), "not_found"),
        (
            json!({"type":"fork_session","sessionId":"branch-source"}),
            "invalid_request",
        ),
        (json!({"type":"clone_session"}), "invalid_request"),
    ] {
        request["id"] = json!("invalid");
        let reply = daemon_request(&mut client, request).await;
        assert_eq!(reply["success"], false, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn server_import_resumes_external_session() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let override_cwd = fixture.path("home");
    let session_dir = pi_coding_agent::core::session_manager::get_default_session_dir(
        &fixture.path("work").to_str().unwrap().into(),
        Some(&fixture.path("agent").to_str().unwrap().into()),
    )
    .unwrap();
    let (mut server, mut client) = fixture.start().await;
    for (id, cwd, source) in [
        ("header-cwd", None, fixture.path("header-cwd.jsonl")),
        ("override-cwd", Some(&override_cwd), fixture.path("override-cwd.jsonl")),
        (
            "already-in-directory",
            None,
            std::path::PathBuf::from(session_dir.to_utf8_lossy()).join("already-in-directory.jsonl"),
        ),
    ] {
        let seeded = fixture.seed_ended_session(id);
        std::fs::rename(&seeded, &source).unwrap();
        pi_coding_agent::core::session_control_db::remove_session_metadata(fixture.db(), seeded.to_str().unwrap())
            .unwrap();
        let original = std::fs::read(&source).unwrap();
        let mut request = json!({"id":"import","type":"import_session","path":source});
        if let Some(cwd) = cwd {
            request["cwd"] = json!(cwd);
        }
        let session = daemon_data(daemon_request(&mut client, request).await)["session"].clone();
        assert_eq!(session["sessionId"], id);
        assert_eq!(
            session["cwd"],
            json!(cwd.cloned().unwrap_or_else(|| fixture.path("work")))
        );
        assert_eq!(session["owner"], "server");
        assert_eq!(session["attachment"], "rpc");
        assert_eq!(session["status"], "running");
        assert_ne!(session["sessionPath"], json!(source));
        assert_eq!(
            std::fs::read(session["sessionPath"].as_str().unwrap()).unwrap(),
            original
        );
        let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_sessions"})).await);
        assert!(
            list["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["sessionId"] == id && s["runtimeInstanceId"] == session["runtimeInstanceId"])
        );
        daemon_data(
            daemon_request(
                &mut client,
                json!({"id":"attach","type":"attach_session","sessionId":id,"mode":"control"}),
            )
            .await,
        );
        let rpc = daemon_rpc(&mut client, &session, json!({"type":"get_messages"})).await;
        let messages = rpc["response"]["data"]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["content"], "Fixture prompt");
        assert_eq!(messages[1]["content"][0]["text"], "Done.");
        let duplicate = daemon_request(
            &mut client,
            json!({"id":"duplicate","type":"import_session","path":source}),
        )
        .await;
        assert_eq!(duplicate["error"]["code"], "invalid_request", "{duplicate}");
        assert_eq!(std::fs::read(&source).unwrap(), original);
    }
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn server_import_validates_requests_and_rejects_inner_rpc() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let invalid = fixture.path("invalid.jsonl");
    std::fs::write(&invalid, "not a session\n").unwrap();
    let (mut server, mut client) = fixture.start().await;
    for (mut request, code) in [
        (json!({"type":"import_session"}), "invalid_request"),
        (
            json!({"type":"import_session","path":"relative.jsonl"}),
            "invalid_request",
        ),
        (
            json!({"type":"import_session","path":fixture.path("missing.jsonl")}),
            "not_found",
        ),
        (json!({"type":"import_session","path":invalid}), "invalid_request"),
    ] {
        request["id"] = json!("invalid");
        let reply = daemon_request(&mut client, request).await;
        assert_eq!(reply["success"], false, "{reply}");
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
    let session = start_controlled_session(&fixture, &mut client).await;
    let response = daemon_request(&mut client, json!({"id":"rpc","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":"import_session","path":invalid}})).await;
    assert_eq!(response["error"]["code"], "identity_change_rejected", "{response}");
    assert_eq!(std::fs::read_to_string(invalid).unwrap(), "not a session\n");
    fixture.stop(&mut server).await;
}
