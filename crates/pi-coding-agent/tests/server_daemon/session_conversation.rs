//! `get_session_conversation`: the public, paged transcript of a listed session.

use pi_coding_agent::core::session_control_db::{WritableSessionMetadata, write_session_metadata};
use serde_json::{Value, json};
use tokio::io::BufReader;
use tokio::net::UnixStream;

use super::{RealDaemonFixture, daemon_data, daemon_request};

const NARRATION_SIGNATURE: &str = "Eg0KC0IJbmFycmF0aW9u";

fn entry(id: &str, parent: Option<&str>, kind: &str, fields: Value) -> Value {
    let mut entry = json!({"type":kind,"id":id,"parentId":parent,"timestamp":"2026-12-14T10:00:00.000Z"});
    entry
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    entry
}

fn user(id: &str, parent: Option<&str>, content: Value, source: Option<&str>) -> Value {
    let mut message = json!({"role":"user","content":content,"timestamp":1});
    if let Some(source) = source {
        message["inputSource"] = json!(source);
    }
    entry(id, parent, "message", json!({"message":message}))
}

fn assistant(id: &str, parent: &str, content: Value) -> Value {
    let usage = json!({"input":1,"output":1,"cacheRead":0,"cacheWrite":0,"totalTokens":2,
        "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}});
    let message = json!({"role":"assistant","content":content,"api":"openai-completions","provider":"demo",
        "model":"demo-model","usage":usage,"stopReason":"stop","timestamp":1});
    entry(id, Some(parent), "message", json!({"message":message}))
}

fn text(text: &str) -> Value {
    json!([{"type":"text","text":text}])
}

fn write_transcript(fixture: &RealDaemonFixture, session_id: &str, entries: &[Value], subagent: bool) {
    let path = fixture.path(&format!("state/sessions/{session_id}.jsonl"));
    let cwd = fixture.path("work");
    let header = json!({"type":"session","version":3,"id":session_id,"timestamp":"2026-12-14T10:00:00.000Z","cwd":cwd});
    let lines = std::iter::once(&header)
        .chain(entries)
        .map(|record| format!("{record}\n"))
        .collect::<String>();
    std::fs::write(&path, lines).unwrap();
    let metadata: WritableSessionMetadata = serde_json::from_value(json!({
        "sessionPath":path,"id":session_id,"cwd":cwd,"createdAt":"2026-12-14T10:00:00.000Z",
        "modifiedAt":"2026-12-14T10:00:00.000Z","messageCount":entries.len(),"firstMessage":"Fixture",
        "isSubagent":subagent,
    }))
    .unwrap();
    write_session_metadata(fixture.db(), &metadata).unwrap();
}

async fn conversation(client: &mut BufReader<UnixStream>, session_id: &str, before: Option<&Value>) -> Value {
    let mut request = json!({"id":"conversation","type":"get_session_conversation","sessionId":session_id});
    if let Some(before) = before {
        request["before"] = before.clone();
    }
    daemon_request(client, request).await
}

fn assert_error(response: &Value, code: &str) {
    assert_eq!(response["success"], false, "{response}");
    assert_eq!(response["command"], "get_session_conversation");
    assert_eq!(response["error"]["code"], code, "{response}");
}

/// 60 prompt/answer pairs on the current branch plus one abandoned branch entry.
fn long_transcript() -> (Vec<Value>, Vec<Value>) {
    let mut entries = Vec::new();
    let mut expected = Vec::new();
    let mut parent: Option<String> = None;
    for turn in 0..60 {
        let (prompt_id, answer_id) = (format!("u{turn}"), format!("a{turn}"));
        let (prompt, answer) = (format!("Prompt {turn}"), format!("Answer {turn}"));
        entries.push(user(&prompt_id, parent.as_deref(), json!(prompt), Some("interactive")));
        entries.push(assistant(&answer_id, &prompt_id, text(&answer)));
        if turn == 0 {
            entries.push(user("abandoned", Some("u0"), json!("Abandoned branch"), None));
        }
        expected.push(json!({"role":"user","text":prompt}));
        expected.push(json!({"role":"assistant","text":answer}));
        parent = Some(answer_id);
    }
    (entries, expected)
}

#[tokio::test]
async fn session_conversation_pages_the_current_branch_from_newest_to_oldest() {
    let fixture = RealDaemonFixture::new();
    let (entries, expected) = long_transcript();
    write_transcript(&fixture, "long-session", &entries, false);
    let (mut server, mut client) = fixture.start().await;

    let mut pages = Vec::new();
    let mut before = None;
    loop {
        let page = daemon_data(conversation(&mut client, "long-session", before.as_ref()).await);
        pages.push(page["messages"].as_array().unwrap().clone());
        if page["nextBefore"].is_null() {
            break;
        }
        assert!(page["nextBefore"].is_string(), "{page}");
        before = Some(page["nextBefore"].clone());
    }
    assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [50, 50, 20]);
    assert_eq!(pages[0][0], json!({"role":"user","text":"Prompt 35"}));
    assert_eq!(pages[0][49], json!({"role":"assistant","text":"Answer 59"}));
    assert_eq!(pages[2][0], json!({"role":"user","text":"Prompt 0"}));
    let walked = pages.into_iter().rev().flatten().collect::<Vec<_>>();
    assert_eq!(walked, expected);
    fixture.stop(&mut server).await;
}

fn filtered_transcript() -> Vec<Value> {
    let skill = "<skill name=\"deploy\" location=\"/skills/deploy/SKILL.md\">\nSkill body\n</skill>\n\nShip it";
    let envelope = "From:\n- session: other\n- agent: main\n\nMessage:\nMailbox body";
    vec![
        user("typed", None, json!("Typed prompt"), None),
        assistant(
            "mixed",
            "typed",
            json!([
                {"type":"thinking","thinking":"Private reasoning","thinkingSignature":"Eg0KC0IJcHJpdmF0ZSEh"},
                {"type":"text","text":"First part"},
                {"type":"thinking","thinking":"Narrated aside","thinkingSignature":NARRATION_SIGNATURE},
                {"type":"toolCall","id":"call-1","name":"read","arguments":{"path":"a"}},
                {"type":"text","text":"Second part"},
            ]),
        ),
        entry(
            "result",
            Some("mixed"),
            "message",
            json!({"message":{"role":"toolResult","toolCallId":"call-1",
            "toolName":"read","content":[{"type":"text","text":"file body"}],"isError":false,"timestamp":1}}),
        ),
        assistant(
            "tools-only",
            "result",
            json!([
                {"type":"thinking","thinking":"Only thinking"},
                {"type":"toolCall","id":"call-2","name":"ls","arguments":{}},
            ]),
        ),
        user(
            "extension",
            Some("tools-only"),
            json!("Extension injected"),
            Some("extension"),
        ),
        entry(
            "mailbox",
            Some("extension"),
            "message",
            json!({"mailboxStoreRefs":[{"store":"control"}],
            "message":{"role":"user","content":envelope,"inputSource":"extension","timestamp":1}}),
        ),
        entry(
            "channel",
            Some("mailbox"),
            "custom_message",
            json!({"customType":"shared_channel",
            "content":"Channel post","display":true}),
        ),
        entry(
            "state",
            Some("channel"),
            "custom",
            json!({"customType":"goal","data":{"goal":"x"}}),
        ),
        entry(
            "bash",
            Some("state"),
            "message",
            json!({"message":{"role":"bashExecution","command":"ls",
            "output":"out","exitCode":0,"cancelled":false,"truncated":false,"timestamp":1}}),
        ),
        entry(
            "compacted",
            Some("bash"),
            "compaction",
            json!({"summary":"Compaction summary",
            "firstKeptEntryId":"typed","tokensBefore":10}),
        ),
        entry(
            "summary",
            Some("compacted"),
            "branch_summary",
            json!({"summary":"Branch summary","fromId":"typed"}),
        ),
        user(
            "phone",
            Some("summary"),
            json!([{"type":"text","text":"From phone"},
            {"type":"image","data":"aGk=","mimeType":"image/png"}]),
            Some("rpc"),
        ),
        user("skill", Some("phone"), json!(skill), Some("interactive")),
        assistant("final", "skill", text("Final answer")),
    ]
}

#[tokio::test]
async fn session_conversation_returns_only_user_prompts_and_public_assistant_text() {
    let fixture = RealDaemonFixture::new();
    write_transcript(&fixture, "filtered", &filtered_transcript(), false);
    let (mut server, mut client) = fixture.start().await;

    let page = daemon_data(conversation(&mut client, "filtered", None).await);
    assert_eq!(
        page,
        json!({"messages":[
            {"role":"user","text":"Typed prompt"},
            {"role":"assistant","text":"First part\n\nSecond part"},
            {"role":"user","text":"From phone"},
            {"role":"user","text":"Ship it"},
            {"role":"assistant","text":"Final answer"},
        ],"nextBefore":null})
    );
    for cursor in [json!("result"), json!("no-such-entry"), json!(""), json!(7)] {
        assert_error(
            &conversation(&mut client, "filtered", Some(&cursor)).await,
            "invalid_request",
        );
    }
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn session_conversation_refuses_sessions_that_list_sessions_does_not_show() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("archived");
    let child = [user("c1", None, json!("Child prompt"), None)];
    write_transcript(&fixture, "child-agent", &child, true);
    let (mut server, mut client) = fixture.start().await;
    daemon_data(
        daemon_request(
            &mut client,
            json!({"id":"archive","type":"archive_session","sessionId":"archived"}),
        )
        .await,
    );

    for session in ["archived", "child-agent", "missing"] {
        assert_error(&conversation(&mut client, session, None).await, "not_found");
    }
    let missing_id = daemon_request(
        &mut client,
        json!({"id":"conversation","type":"get_session_conversation"}),
    )
    .await;
    assert_error(&missing_id, "invalid_request");
    fixture.stop(&mut server).await;
}

/// A managed project records its transcript at the in-sandbox `/home/osso/<project>` path;
/// the daemon reads it under the project root from the project mapping, running or stopped.
#[tokio::test]
async fn session_conversation_reads_a_managed_project_session_under_its_mapped_root() {
    let fixture = RealDaemonFixture::new();
    fixture.set_server_settings(json!({"fileManagerPilot":true}));
    let root = fixture.path("srv/file-manager");
    let mapping = fixture.path("projects");
    std::fs::write(&mapping, format!("file-manager 42001 {}\n", root.display())).unwrap();
    let file = root.join(".pi/pilot.jsonl");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let header = json!({"type":"session","version":3,"id":"pilot","timestamp":"2026-12-14T10:00:00.000Z","cwd":"/home/osso/file-manager"});
    let entries = [
        header,
        user("u1", None, json!("Project prompt"), None),
        assistant("a1", "u1", text("Project answer")),
    ];
    std::fs::write(&file, entries.iter().map(|e| format!("{e}\n")).collect::<String>()).unwrap();
    let mut command = fixture.server_command();
    command.env("PI_PROJECTS_MAPPING", &mapping);
    let (mut server, mut client) = super::file_manager_pilot::launch(&fixture, &mut command).await;
    let start = json!({"id":"managed","type":"start_session","cwd":"/home/osso/file-manager"});
    let session = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
    assert_eq!(session["sessionPath"], "/home/osso/file-manager/.pi/pilot.jsonl");
    let expected = json!({"messages":[
        {"role":"user","text":"Project prompt"},
        {"role":"assistant","text":"Project answer"},
    ],"nextBefore":null});
    assert_eq!(daemon_data(conversation(&mut client, "pilot", None).await), expected);

    let stop =
        json!({"id":"stop","type":"stop_session","sessionId":"pilot","runtimeInstanceId":session["runtimeInstanceId"]});
    daemon_data(daemon_request(&mut client, stop).await);
    assert_eq!(daemon_data(conversation(&mut client, "pilot", None).await), expected);

    // A project-controlled symlink must not expose a file outside the project root.
    let outside = fixture.path("outside.jsonl");
    std::fs::rename(&file, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &file).unwrap();
    let escaped = conversation(&mut client, "pilot", None).await;
    assert_error(&escaped, "server_error");
    assert!(!escaped.to_string().contains("Project prompt"), "{escaped}");
    fixture.stop(&mut server).await;
}
