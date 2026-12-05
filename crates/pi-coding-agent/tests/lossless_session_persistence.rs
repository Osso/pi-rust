use pi_coding_agent::core::session_manager::parse_session_entries;

#[test]
fn persistence_serializer_keeps_raw_header() {
    use pi_coding_agent::core::session_tool_output::serialize_session_entry_for_persistence;
    let line = r#"{"type":"session","id":"\ud800","timestamp":"\udfff","cwd":null,"\ud800":{"extra":"\udfff"}}"#;
    let entry = parse_session_entries(line).remove(0);
    assert_eq!(serialize_session_entry_for_persistence(&entry).unwrap(), line);
}
