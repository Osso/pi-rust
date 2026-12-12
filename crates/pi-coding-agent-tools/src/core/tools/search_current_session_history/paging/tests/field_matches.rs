use super::*;

#[test]
fn parent_matches_independent_fields_and_preserves_neighbor_content() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let history = r#"{"type":"message","id":"args","parentId":null,"message":{"role":"assistant","content":[{"type":"toolCall","name":"inspect","arguments":{"region":"west"}}]}}
{"type":"message","id":"other","parentId":"args","message":{"role":"user","content":{"weird":"hidden"}}}
{"type":"message","id":"shell","parentId":"other","message":{"role":"bashExecution","command":"echo hello","output":"world"}}
{"type":"message","id":"explicit","parentId":"shell","message":{"role":"bashExecution","command":"pwd","content":null}}
{"type":"custom_message","id":"note","parentId":"explicit","content":"remember this"}
{"type":"message","id":"inline","parentId":"note","message":{"role":"compactionSummary","summary":"inline summary"}}
{"type":"branch_summary","id":"branch","parentId":"inline","summary":"branch explanation"}"#;
    std::fs::write(file.path(), history).unwrap();
    let source = parent_source(&file);
    let search = |query: &str| {
        let params = serde_json::from_value(json!({"query":query,"context_entries":1})).unwrap();
        execute_search(&source, &params).unwrap().details.unwrap()
    };
    for query in ["region west", "regionwest", "hello world", "hidden"] {
        assert_eq!(search(query)["totalMatches"], Value::Number(0.0), "{query}");
    }
    for query in ["REGION", "west"] {
        let details = search(query);
        let entries = &details["entries"];
        assert_eq!(entries[0]["id"].as_string().unwrap(), "args");
        assert_eq!(entries[1]["matched"], Value::Bool(false));
        assert_eq!(entries[1]["content"]["weird"].as_string().unwrap(), "hidden");
    }
    for query in ["hello", "world"] {
        let details = search(query);
        let entries = &details["entries"];
        assert_eq!(entries[1]["matched"], Value::Bool(true));
        assert_eq!(entries[1]["content"]["command"].as_string().unwrap(), "echo hello");
        assert_eq!(entries[2].get("content"), Some(&Value::Null));
    }
    let details = search("inline");
    let entries = &details["entries"];
    assert_eq!(entries[0]["role"].as_string().unwrap(), "custom");
    assert_eq!(entries[1]["content"]["summary"].as_string().unwrap(), "inline summary");
    assert_eq!(entries[2]["role"].as_string().unwrap(), "branchSummary");
    assert_eq!(entries[2]["content"].as_string().unwrap(), "branch explanation");
    for query in ["remember", "explanation", "pwd"] {
        assert_eq!(search(query)["totalMatches"], Value::Number(1.0), "{query}");
    }
}

#[test]
fn parent_unicode_lowercase_matches_only_searched_text() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let history = r#"{"type":"message","id":"unicode","parentId":null,"message":{"role":"assistant","content":[{"type":"text","text":"212\u212a \u0130 OKA\u03a3"}]}}
{"type":"message","id":"alt","parentId":"unicode","message":{"role":"user","content":{"weird":"212k i\u0307 oka\u03c2"}}}"#;
    std::fs::write(file.path(), history).unwrap();
    let source = parent_source(&file);
    for query in ["212k", "i\u{307}", "oka\u{3c2}"] {
        let params = serde_json::from_value(json!({"query":query,"context_entries":0})).unwrap();
        let details = execute_search(&source, &params).unwrap().details.unwrap();
        assert_eq!(details["totalMatches"], Value::Number(1.0), "{query:?}");
        assert_eq!(details["entries"][0]["id"].as_string().unwrap(), "unicode", "{query:?}");
    }
}
