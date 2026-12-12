use super::restore::visit_complete_artifact_records;

#[test]
fn replay_reads_a_terminal_appended_while_processing_progress() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("output.log");
    std::fs::write(&path, b"{\"kind\":\"progress\"}\n").unwrap();
    let mut runner = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    let mut records = Vec::new();
    visit_complete_artifact_records(&path.to_str().unwrap().into(), |record| {
        if records.is_empty() {
            runner
                .write_all(b"{\"kind\":\"result\",\"result\":{\"type\":\"completed\",\"value\":91}}\n")
                .unwrap();
        }
        records.push(record);
        Ok(())
    })
    .unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1]["result"]["value"], pi_js_compat::js_json!(91));
}

#[test]
fn complete_artifact_records_replace_invalid_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("artifact.jsonl");
    std::fs::write(&path, b"{\"kind\":\"progress\",\"update\":{\"type\":\"console\",\"text\":\"before\xe2\x82after\xff\"}}\n{\"kind\":\"kept\"}\n{\"partial\":\"").unwrap();
    let mut records = Vec::new();
    visit_complete_artifact_records(&path.to_str().unwrap().into(), |record| {
        records.push(record);
        Ok(())
    })
    .unwrap();
    assert_eq!(
        records,
        vec![
            pi_js_compat::js_json!({"kind":"progress","update":{"type":"console","text":"before\u{fffd}after\u{fffd}"}}),
            pi_js_compat::js_json!({"kind":"kept"})
        ]
    );
}
