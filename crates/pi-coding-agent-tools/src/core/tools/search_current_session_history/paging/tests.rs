use super::*;
use serde_json::json;

mod field_matches;
#[cfg(unix)]
mod search_copy;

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
fn parent_search_counts_deep_tool_arguments_outside_the_requested_page() {
    const CHILD: &str = "PI_HISTORY_DEEP_ARGUMENTS";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.contains("two matching records"),
            "{stderr}"
        );
        return;
    }

    let file = tempfile::NamedTempFile::new().unwrap();
    let first = r#"{"type":"message","id":"first","parentId":null,"message":{"role":"user","content":"needle first"}}"#;
    let last = r#"{"type":"message","id":"last","parentId":"first","message":{"role":"assistant","content":[{"type":"toolCall","name":"inspect","arguments":NESTED}]}}"#;
    let nested = format!(r#"{}"needle last"{}"#, r#"{"items":["#.repeat(5000), "]}".repeat(5000));
    std::fs::write(file.path(), format!("{first}\n{}\n", last.replace("NESTED", &nested))).unwrap();
    let params = serde_json::from_value(json!({"query":"needle", "limit":1})).unwrap();
    let details = execute_search(&parent_source(&file), &params).unwrap().details.unwrap();
    assert_eq!(details["totalMatches"], Value::Number(2.0));
    assert_eq!(details["entries"].as_array().unwrap().len(), 1);
    assert_eq!(details["entries"][0]["id"].as_string().unwrap(), "first");
    assert_eq!(details["nextCursor"].as_string().unwrap(), "1");
    eprintln!("two matching records");
}

#[cfg(target_os = "linux")]
fn memory_kib(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[cfg(target_os = "linux")]
fn isolated_search_probe() -> bool {
    const CHILD: &str = "PI_HISTORY_SEARCH_PEAK";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success() && stderr.contains("peak +"), "{stderr}");
        eprint!("{stderr}");
        return false;
    }
    true
}

#[cfg(target_os = "linux")]
fn measure_loaded_search(branch: Vec<SessionEntry>, query: &str) -> (Value, u64) {
    let context_ids = branch.iter().filter_map(|entry| entry.id().cloned()).collect();
    let source = HistorySearchSource {
        kind: SearchSourceKind::CurrentSession,
        session: HistorySession::Current {
            branch,
            path: "private.jsonl".into(),
            parent: None,
        },
        context_entry_ids: Some(context_ids),
    };
    let params = serde_json::from_value(json!({"query":query})).unwrap();
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let baseline = memory_kib("VmRSS:");
    let details = execute_search(&source, &params).unwrap().details.unwrap();
    let growth = memory_kib("VmHWM:").saturating_sub(baseline);
    assert_eq!(details["totalMatches"], Value::Number(1.0));
    assert_eq!(details["entries"].as_array().unwrap().len(), 1);
    (details, growth)
}

#[cfg(target_os = "linux")]
#[test]
fn search_bounds_scratch_for_wide_arguments() {
    if !isolated_search_probe() {
        return;
    }
    let hit = r#"{"type":"message","id":"hit","parentId":null,"message":{"role":"user","content":"Needle"}}"#;
    let wide = r#"{"type":"message","id":"wide","parentId":"hit","message":{"role":"assistant","content":[{"type":"toolCall","name":"inspect","arguments":{"items":[VALUES]}}]}}"#;
    let wide = wide.replace("VALUES", &format!("{}8", "7,".repeat(131_071)));
    let branch = vec![serde_json::from_str(hit).unwrap(), serde_json::from_str(&wide).unwrap()];
    let (details, growth) = measure_loaded_search(branch, "needle");
    assert_eq!(details["entries"][0]["content"].as_string().unwrap(), "Needle");
    assert_eq!(details["entries"][0]["compacted"], Value::Bool(false));
    eprintln!("wide argument peak +{growth} KiB");
    assert!(growth < 4096, "indexing the wide call exceeded 4 MiB");
}

#[cfg(target_os = "linux")]
#[test]
fn large_ascii_field_matches_without_a_lowercase_copy() {
    if !isolated_search_probe() {
        return;
    }
    let hit = r#"{"type":"message","id":"hit","parentId":null,"message":{"role":"user","content":"aAaAb"}}"#;
    let miss = r#"{"type":"message","id":"miss","parentId":"hit","message":{"role":"user","content":"BODY"}}"#;
    let miss = miss.replace("BODY", &"Aa".repeat(4 * 1024 * 1024));
    let branch = vec![serde_json::from_str(hit).unwrap(), serde_json::from_str(&miss).unwrap()];
    let (details, growth) = measure_loaded_search(branch, "AaAb");
    assert_eq!(details["entries"][0]["content"].as_string().unwrap(), "aAaAb");
    eprintln!("ASCII field peak +{growth} KiB");
    assert!(growth < 4096, "matching a large ASCII field exceeded 4 MiB");
}

#[cfg(target_os = "linux")]
#[test]
fn selected_hosted_result_does_not_copy_opaque_tokens() {
    if !isolated_search_probe() {
        return;
    }
    let raw = r#"{"type":"message","id":"hosted","parentId":null,"message":{"role":"assistant","content":[{"type":"anthropicHostedTool","raw":{"type":"web_search_tool_result","content":[{"title":"City Garden","url":"https://example.org","encrypted_content":"OPAQUE"}]}}]}}"#;
    let record = raw.replace("OPAQUE", &"opaque!".repeat(1024 * 1024));
    let entry = serde_json::from_str(&record).unwrap();
    let (details, growth) = measure_loaded_search(vec![entry], "garden");
    let content = &details["entries"][0]["content"];
    assert_eq!(
        content,
        &pi_js_compat::js_json!([{"type":"text", "text":"[web_search: 1 result\nCity Garden https://example.org]"}])
    );
    eprintln!("selected hosted peak +{growth} KiB");
    assert!(growth < 4096, "selected hosted result exceeded 4 MiB");
}

#[test]
fn only_non_history_tools_match_nested_arguments_and_results() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut lines = Vec::new();
    let mut parent = None;
    for tool in [NAME, PARENT_NAME, "inspect"] {
        let call = json!({"type":"toolCall", "name":tool, "arguments":{"items":[{"value":"needle"}]}});
        let messages = [
            json!({"role":"assistant", "content":[call]}),
            json!({"role":"toolResult", "toolName":tool, "content":[{"type":"text", "text":"needle"}]}),
        ];
        for message in messages {
            let id = format!("{tool}-{}", lines.len());
            lines.push(json!({"type":"message", "id":id, "parentId":parent, "message":message}).to_string());
            parent = Some(id);
        }
    }
    std::fs::write(file.path(), lines.join("\n")).unwrap();
    let source = parent_source(&file);
    let search = |query: &str| {
        let params = serde_json::from_value(json!({"query":query})).unwrap();
        execute_search(&source, &params).unwrap().details.unwrap()
    };
    let hits = search("needle");
    assert_eq!(hits["totalMatches"], Value::Number(2.0));
    assert_eq!(hits["entries"][0]["id"].as_string().unwrap(), "inspect-4");
    assert_eq!(hits["entries"][1]["id"].as_string().unwrap(), "inspect-5");
    assert_eq!(search("inspect")["totalMatches"], Value::Number(1.0));
    assert_eq!(search("session_history")["totalMatches"], Value::Number(0.0));
}

#[test]
fn parent_matches_json_numbers_and_lone_surrogates_without_joining_fields() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let entry = r#"{"type":"message","id":"a","parentId":null,"message":{"role":"assistant","content":[{"type":"toolCall","name":"inspect","arguments":{"items":[1e400,1e-6,"A\ud800B"]}}]}}"#;
    std::fs::write(file.path(), entry).unwrap();
    let source = parent_source(&file);
    let mut params: SearchCurrentSessionHistoryParams = serde_json::from_value(json!({"query":"null"})).unwrap();
    let details = execute_search(&source, &params).unwrap().details.unwrap();
    assert_eq!(details["totalMatches"], Value::Number(1.0));
    let items = &details["entries"][0]["content"][0]["arguments"]["items"];
    assert!(items[0].is_null());
    let text = items[2].as_string().unwrap();
    const HIGH_SURROGATE: u16 = 0xd800;
    assert_eq!(text.units(), &[u16::from(b'A'), HIGH_SURROGATE, u16::from(b'B')]);
    params.query = text.to_lowercase();
    assert_eq!(
        execute_search(&source, &params).unwrap().details.unwrap()["totalMatches"],
        Value::Number(1.0)
    );
    for (query, count) in [("0.000001", 1.0), ("1e-6", 0.0), ("Infinity", 0.0), ("null0", 0.0)] {
        params.query = query.into();
        let details = execute_search(&source, &params).unwrap().details.unwrap();
        assert_eq!(details["totalMatches"], Value::Number(count), "{query}");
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

/// A linked transcript of `count` user messages `e0`, `e1`, ...; the entries in `hits` contain "needle".
fn linked_transcript(count: usize, hits: &[usize]) -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mut parent = "null".to_owned();
    let mut lines = String::new();
    for index in 0..count {
        let text = if hits.contains(&index) { "needle" } else { "hay" };
        lines.push_str(&format!(
            r#"{{"type":"message","id":"e{index}","parentId":{parent},"timestamp":"2027-01-01T00:00:00.000Z","message":{{"role":"user","content":"{text}"}}}}"#
        ));
        lines.push('\n');
        parent = format!("\"e{index}\"");
    }
    std::fs::write(file.path(), lines).unwrap();
    file
}

#[test]
fn context_entries_are_the_direct_neighbors_of_distant_matches() {
    let file = linked_transcript(30, &[0, 8, 11, 20, 29]);
    let expected = [0, 1, 2, 6, 7, 8, 9, 10, 11, 12, 13, 18, 19, 20, 21, 22, 27, 28, 29]
        .map(|index| JsString::from(format!("e{index}")));
    let search = |params| {
        let params = serde_json::from_value(params).unwrap();
        let details = execute_search(&parent_source(&file), &params).unwrap().details.unwrap();
        assert_eq!(details["totalMatches"], Value::Number(5.0));
        let entries = details["entries"].as_array().unwrap().iter();
        entries
            .map(|entry| entry["id"].as_string().unwrap().clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(search(json!({"query":"needle", "context_entries":2})), expected);
    let mut newest_first = search(json!({"query":"needle", "context_entries":2, "since":"2026-12-31T00:00:00Z"}));
    newest_first.reverse();
    assert_eq!(newest_first, expected);
}

#[cfg(target_os = "linux")]
#[test]
fn search_memory_does_not_grow_with_the_number_of_entries() {
    if !isolated_search_probe() {
        return;
    }
    let file = linked_transcript(100_000, &[5]);
    let params = serde_json::from_value(json!({"query":"needle"})).unwrap();
    // The first search loads code and builds the matcher; only the growth after it counts.
    execute_search(&parent_source(&linked_transcript(10, &[5])), &params).unwrap();
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let baseline = memory_kib("VmRSS:");
    let details = execute_search(&parent_source(&file), &params).unwrap().details.unwrap();
    let growth = memory_kib("VmHWM:").saturating_sub(baseline);
    assert_eq!(details["totalMatches"], Value::Number(1.0));
    eprintln!("100,000 entries peak +{growth} KiB");
    assert!(growth < 2048, "the search kept a record for each entry");
}
