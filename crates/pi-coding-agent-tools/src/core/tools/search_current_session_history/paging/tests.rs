use super::*;
use serde_json::json;

fn parent_source(file: &tempfile::NamedTempFile) -> HistorySearchSource {
    HistorySearchSource {
        kind: SearchSourceKind::ParentSession,
        session: HistorySession::Parent {
            path: file.path().to_str().unwrap().into(),
        },
        context_entry_ids: None,
    }
}

#[test]
fn page_rejects_a_truncated_or_replaced_neighbor() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let source = parent_source(&file);
    let params = serde_json::from_value(json!({"query":"needle", "context_entries":1})).unwrap();
    let options = parse_search_options(PARENT_NAME, &params).unwrap();
    let hit = r#"{"type":"message","id":"m1","parentId":null,"message":{"role":"user","content":"needle"}}"#;
    let neighbor = r#"{"type":"message","id":"m2","parentId":"m1","message":{"role":"user","content":"context"}}"#;
    for replacement in [String::new(), neighbor.replace("m2", "m9")] {
        std::fs::write(file.path(), format!("{hit}\n{neighbor}\n")).unwrap();
        let indexed = index_searchable_entries(&source, &options).unwrap();
        let page = select_page(&find_match_indexes(&indexed.entries), &options, false);
        std::fs::write(file.path(), format!("{hit}\n{replacement}\n")).unwrap();
        let error = read_page_entries(&source, indexed, &options, &page).unwrap_err();
        assert_eq!(
            error.message,
            "search_parent_session_history entries disappeared from history during the search"
        );
    }
}

#[cfg(target_os = "linux")]
fn logical_reads() -> u64 {
    std::fs::read_to_string("/proc/thread-self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .unwrap()
        .parse()
        .unwrap()
}

#[cfg(target_os = "linux")]
fn seed_history(file: &mut std::fs::File) {
    use std::io::Write;
    let mut parent: Option<String> = None;
    let padding = "x".repeat(64 * 1024);
    for n in 0..130 {
        let id = format!("m{n}");
        let content = match n {
            0 => "needle oldest",
            1 => "neighbor",
            2 => "needle next",
            _ => &padding,
        };
        let entry = json!({"type":"message","timestamp":"2026-01-01T00:00:00Z","id":id,"parentId":parent,
            "message":{"role":"user","content":content,"timestamp":n}});
        writeln!(file, "{entry}").unwrap();
        parent = Some(id);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn oldest_page_and_neighbors_do_not_rescan_parent_history() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    seed_history(file.as_file_mut());
    let size = file.as_file().metadata().unwrap().len();
    let source = parent_source(&file);
    let mut params: SearchCurrentSessionHistoryParams = serde_json::from_value(json!({
        "query":"needle", "limit":1, "context_entries":1
    }))
    .unwrap();
    let before = logical_reads();
    let first = execute_search(&source, &params).unwrap().details.unwrap();
    let reads = logical_reads() - before;
    assert_eq!(first["totalMatches"], Value::Number(2.0));
    assert_eq!(first["entries"].as_array().unwrap().len(), 2);
    assert_eq!(first["entries"][0]["content"].as_string().unwrap(), "needle oldest");
    assert_eq!(first["entries"][1]["content"].as_string().unwrap(), "neighbor");
    params.cursor = Some(first["nextCursor"].as_string().unwrap().clone());
    let second = execute_search(&source, &params).unwrap().details.unwrap();
    assert_eq!(second["entries"][1]["content"].as_string().unwrap(), "needle next");
    assert!(second.get("nextCursor").is_none());
    eprintln!("parent page: {reads} logical bytes for {size} bytes");
    assert!(reads < size + 1024 * 1024, "oldest page reread the transcript");
}
