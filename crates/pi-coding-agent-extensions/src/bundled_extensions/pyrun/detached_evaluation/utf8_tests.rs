use super::restore::read_complete_artifact_records;
#[test]
fn complete_artifact_records_replace_invalid_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("artifact.jsonl");
    std::fs::write(&path, b"{\"kind\":\"progress\",\"update\":{\"type\":\"console\",\"text\":\"before\xe2\x82after\xff\"}}\n{\"kind\":\"kept\"}\n{\"partial\":\"").unwrap();
    assert_eq!(
        read_complete_artifact_records(&path.to_str().unwrap().into()).unwrap(),
        vec![
            pi_js_compat::js_json!({"kind":"progress","update":{"type":"console","text":"before\u{fffd}after\u{fffd}"}}),
            pi_js_compat::js_json!({"kind":"kept"})
        ]
    );
}
