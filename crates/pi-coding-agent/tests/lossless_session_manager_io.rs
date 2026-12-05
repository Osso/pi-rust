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
