use crate::shared_oracle as oracle;

use pi_coding_agent::core::session_transcript::create_session_transcript_read_stream;
use serde_json::{Value, json};
use std::io::Read;

fn source_stream() -> (tempfile::TempDir, String, Value) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("truncated.jsonl.zst").display().to_string();
    let mut ts = oracle::TsOracle::spawn(
        "approved-transcript-oracle.mjs",
        "packages/coding-agent/src/core/session-transcript.ts",
    );
    let response = ts.request(&json!({"path":path}));
    (temp, path, response)
}

fn assert_native_stream_error(path: &str) {
    let mut stream = create_session_transcript_read_stream(path).unwrap();
    let mut decoded = Vec::new();
    let result = stream.read_to_end(&mut decoded);
    assert!(result.is_err(), "truncated public stream must return Err, not success");
    assert!(
        decoded.len() > 1_000_000,
        "exercise late failure after a large decoded payload"
    );
}

#[test]
fn large_truncated_public_stream_error_is_catchable_like_frozen() {
    let (_temp, path, response) = source_stream();
    assert_eq!(response["status"], 0, "{response}");
    assert_eq!(response["signal"], Value::Null);
    assert_eq!(response["stderr"], "");
    let caught: Value = serde_json::from_str(response["stdout"].as_str().unwrap()).unwrap();
    assert_eq!(caught, json!({"error":"Z_BUF_ERROR"}));
    assert_native_stream_error(&path);
}
