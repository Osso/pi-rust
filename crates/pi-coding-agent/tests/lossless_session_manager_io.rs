use pi_coding_agent::core::session_manager::{SessionManager, load_entries_from_file};
use pi_js_compat::js_json::{JsString, encode_node_utf8};

fn fixture() -> String {
    [
        r#"{"\ud800":{"extra":null},"type":"session","version":3,"id":"session\ud800","timestamp":"2026-10-21T00:00:00.000Z","cwd":"/tmp/project\udfff","parentSession":null}"#,
        r#"{"extra":null,"type":"message","id":"root\ud800","parentId":null,"timestamp":"2026-10-21T00:00:00.000Z","message":{"role":"user","content":"body\udfff","timestamp":0,"\ud800":null}}"#,
        r#"{"type":"custom_message","id":"custom\udfff","parentId":"root\ud800","timestamp":"2026-10-21T00:00:01.000Z","customType":"kind\ud800","content":"text\udfff","display":true,"details":{"\ud800":[null,"\udfff"]},"extra":false}"#,
        r#"{"type":"label","id":"label\ud800","parentId":"custom\udfff","timestamp":"2026-10-21T00:00:02.000Z","targetId":"root\ud800","label":"bookmark\udfff","extra":null}"#,
        r#"{"type":"session_info","id":"name\udfff","parentId":"label\ud800","timestamp":"2026-10-21T00:00:03.000Z","name":"name\ud800"}"#,
        r#"{"type":"extension\ud800","id":"unknown\udfff","parentId":"name\udfff","timestamp":"2026-10-21T00:00:04.000Z","body":{"\udfff":"\ud800"},"details":null}"#,
        r#"{"type":"message","id":"result\ud800","parentId":"root\ud800","timestamp":"2026-10-21T00:00:05.000Z","message":{"role":"toolResult","toolCallId":"call","toolName":"probe","content":[{"type":"text","text":"out\ud800"}],"details":{"\udfff":["\ud800",null]},"isError":false,"timestamp":5}}"#,
        r#"{"type":"message","id":"failed\udfff","parentId":"result\ud800","timestamp":"2026-10-21T00:00:06.000Z","message":{"role":"assistant","content":[],"api":"openai-responses","provider":"openai","model":"m","usage":{"input":1,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":1,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"error","timestamp":6,"errorMessage":"provider failed\ud800"}}"#,
    ].join("\n") + "\n"
}

#[test]
fn compressed_transcript_load_preserves_raw_records() {
    let sandbox = tempfile::tempdir().unwrap();
    let path: JsString = sandbox.path().join("source.jsonl.zst").display().to_string().into();
    let content = fixture();
    let compressed = zstd::stream::encode_all(content.as_bytes(), 0).unwrap();
    std::fs::write(encode_node_utf8(&path), compressed).unwrap();
    let entries = load_entries_from_file(&path).unwrap();
    let lines: Vec<_> = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).unwrap())
        .collect();
    assert_eq!(lines.join("\n") + "\n", content);
}

#[test]
fn mutation_rejects_noncompaction_before_testing_empty_summary() {
    let sandbox = tempfile::tempdir().unwrap();
    let dir: JsString = sandbox.path().display().to_string().into();
    let path = dir.clone() + "/source.jsonl";
    std::fs::write(encode_node_utf8(&path), fixture()).unwrap();
    let mut manager = SessionManager::open(&path, Some(&dir), None).unwrap();
    let id = JsString::from("root") + JsString::from_utf16(vec![0xd800]);
    let error = manager
        .update_compaction_summary(&id, &JsString::default())
        .unwrap_err();
    assert_eq!(
        error.message(),
        &(JsString::from("Entry ") + &id + " is not a compaction")
    );
}

#[test]
fn legacy_aborted_assistant_record_round_trips_raw_wire_bytes() {
    let sandbox = tempfile::tempdir().unwrap();
    let path = sandbox.path().join("session.jsonl");
    let wire = concat!(
        r#"{"type":"session","version":3,"id":"s","timestamp":"2026-10-21T00:00:00.000Z","cwd":"/tmp/project"}"#,
        "\n",
        r#"{"type":"message","id":"root","parentId":null,"timestamp":"2026-10-21T00:00:00.001Z","message":{"role":"user","content":"think","timestamp":1}}"#,
        "\n",
        r#"{"type":"message","id":"abort","parentId":"root","timestamp":"2026-10-21T00:00:00.002Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"partial\ud800"}],"api":"openai-codex-responses","provider":"openai-codex","model":"gpt","usage":{"input":233,"output":17,"cacheRead":123,"cacheWrite":0,"totalTokens":373,"cost":{"input":0.00001,"output":0.00002,"cacheRead":0.000003,"cacheWrite":0,"total":0.000033}},"stopReason":"aborted","timestamp":2,"errorMessage":"Request aborted"}}"#,
        "\n",
    );
    std::fs::write(&path, wire).unwrap();
    let entries = load_entries_from_file(&JsString::from(path.to_str().unwrap())).unwrap();
    assert_eq!(entries.len(), 3);
    let output_file = sandbox.path().join("roundtrip.jsonl");
    let records = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&output_file, records).unwrap();
    assert_eq!(std::fs::read(&output_file).unwrap(), wire.as_bytes());
}
