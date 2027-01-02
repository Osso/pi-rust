use super::*;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

const FIRST: &str = r#"{"type":"message","id":"first","parentId":null,"timestamp":"2026-01-02T00:00:00Z","message":{"role":"user","content":"needle first \u0041lpha a\/b ÉTÉ"}}"#;
const TAIL: &str = r#"{"type":"message","id":"tail","parentId":"last","timestamp":"2026-01-03T00:00:00Z","message":{"role":"user","content":"needle appended"}}"#;
const OTHER_ENTRIES: &[&str] = &[
    r#"{"type":"message","id":"abandoned","parentId":"first","timestamp":"2026-01-03T00:00:00Z","message":{"role":"user","content":"needle abandoned"}}"#,
    r#"{"type":"message","id":"neighbor","parentId":"first","timestamp":"2026-01-03T00:00:00Z","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hidden thought"},{"type":"toolCall","name":"fixture","arguments":{"fraction":1e-6,"huge":1e400}},{"type":"image","data":"hidden pixels"},{"type":"text","text":"neighbor text","textSignature":"hidden signature"}]}}"#,
    r#"{"type":"message","id":"hosted","parentId":"neighbor","timestamp":"2026-01-01T00:00:00Z","message":{"role":"assistant","content":[{"type":"anthropicHostedTool","raw":{"type":"web_search_tool_result","content":[{"title":"hosted title","url":"https://example.test/"}]}}]}}"#,
    r#"{"type":"compaction","id":"summary","parentId":"hosted","timestamp":"2026-01-03T00:00:00Z","summary":"needle summary","firstKeptEntryId":"hosted","tokensBefore":2}"#,
    r#"{"type":"message","id":"last","parentId":"summary","timestamp":"2026-01-04T00:00:00Z","message":{"role":"toolResult","toolName":"fixture","content":[{"type":"text","text":"needle last"}],"details":{"hidden":"hidden detail"}}}"#,
];

fn search_fixture(large: bool) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::with_suffix(".jsonl").unwrap();
    let mut output = BufWriter::new(file.as_file_mut());
    writeln!(output, "{FIRST}").unwrap();
    if large {
        write_padding(&mut output);
    }
    for line in OTHER_ENTRIES {
        writeln!(output, "{line}").unwrap();
    }
    output.flush().unwrap();
    drop(output);
    file
}

fn write_padding(output: &mut impl Write) {
    let details = "p".repeat(256 * 1024);
    let content = "q".repeat(24 * 1024);
    // Large inactive branches keep the offsets different and the projection spans two frames.
    for index in 0..70 {
        writeln!(output, r#"{{"type":"message","id":"padding{index}","parentId":"first","timestamp":"2026-01-02T00:00:00Z","message":{{"role":"toolResult","toolName":"fixture","content":"{content}","details":"{details}"}}}}"#).unwrap();
    }
}

fn sidecar(path: &Path) -> PathBuf {
    path.with_extension("jsonl.history-search")
}

fn search_with(source: &HistorySearchSource, params: serde_json::Value) -> Value {
    execute_search(source, &serde_json::from_value(params).unwrap())
        .unwrap()
        .details
        .unwrap()
}

fn ids(details: &Value) -> Vec<String> {
    details["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["matched"] == Value::Bool(true))
        .map(|entry| entry["id"].as_string().unwrap().to_utf8_lossy())
        .collect()
}

fn compare_pages(
    cached: &HistorySearchSource,
    original: &HistorySearchSource,
    bounds: serde_json::Value,
) -> Vec<String> {
    let mut params = json!({"query":"needle", "limit":1, "context_entries":1});
    params
        .as_object_mut()
        .unwrap()
        .extend(bounds.as_object().unwrap().clone());
    let mut matched = Vec::new();
    for _ in 0..3 {
        let page = search_with(cached, params.clone());
        assert_eq!(page, search_with(original, params.clone()));
        assert_eq!(page["totalMatches"], Value::Number(3.0));
        matched.extend(ids(&page));
        let Some(cursor) = page.get("nextCursor").and_then(Value::as_string) else {
            return matched;
        };
        params["cursor"] = json!(cursor.to_utf8_lossy());
    }
    panic!("the third page still has a cursor");
}

fn current_source(file: &tempfile::NamedTempFile) -> HistorySearchSource {
    let loaded = serde_json::from_str(r#"{"type":"message","id":"retained","parentId":"last","timestamp":"2026-01-05T00:00:00Z","message":{"role":"user","content":"after compaction"}}"#).unwrap();
    HistorySearchSource {
        kind: SearchSourceKind::CurrentSession,
        session: HistorySession::Current {
            branch: vec![loaded],
            path: file.path().to_str().unwrap().into(),
            parent: Some("last".into()),
        },
        context_entry_ids: Some(
            [JsString::from("retained"), JsString::from("last")]
                .into_iter()
                .collect(),
        ),
    }
}

#[test]
fn search_copy_preserves_branch_pages_compaction_and_stored_spellings() {
    let large = search_fixture(true);
    let small = search_fixture(false);
    let cached = parent_source(&large);
    let original = parent_source(&small);
    let chronological = ["first", "summary", "last"];
    assert_eq!(compare_pages(&cached, &original, json!({})), chronological);
    assert_eq!(
        compare_pages(
            &cached,
            &original,
            json!({"since":"2026-01-02T00:00:00Z", "until":"2026-01-04T00:00:00Z"})
        ),
        ["last", "summary", "first"]
    );
    assert_eq!(
        compare_pages(&current_source(&large), &current_source(&small), json!({})),
        chronological
    );
    for (query, expected) in [
        ("alpha", &["first"][..]),
        ("a/b", &["first"]),
        ("été", &["first"]),
        ("0.000001", &["neighbor"]),
        ("null", &["neighbor"]),
        ("web_search: 1 result", &["hosted"]),
        ("hosted title", &["hosted"]),
        ("hidden thought", &[]),
        ("hidden detail", &[]),
        ("hidden pixels", &[]),
        ("hidden signature", &[]),
    ] {
        let params = json!({"query":query, "context_entries":1});
        let actual = search_with(&cached, params.clone());
        assert_eq!(actual, search_with(&original, params), "{query}");
        assert_eq!(ids(&actual), expected, "{query}");
    }
    assert!(sidecar(large.path()).exists());
    assert!(!sidecar(small.path()).exists());
}

fn matching_ids(path: &Path, query: &str) -> Vec<String> {
    let source = HistorySearchSource {
        kind: SearchSourceKind::ParentSession,
        session: HistorySession::Parent {
            path: path.to_str().unwrap().into(),
        },
        context_entry_ids: None,
    };
    ids(&search_with(&source, json!({"query":query})))
}

#[test]
fn search_copy_finds_complete_and_unterminated_appends() {
    let file = search_fixture(true);
    assert_eq!(matching_ids(file.path(), "needle"), ["first", "summary", "last"]);
    let copy = sidecar(file.path());
    let saved = fs::read(&copy).unwrap();
    let copy_time = fs::metadata(&copy).unwrap().modified().unwrap();
    let mut append = OpenOptions::new().append(true).open(file.path()).unwrap();
    append.write_all(&TAIL.as_bytes()[..TAIL.len() - 1]).unwrap();
    assert!(matching_ids(file.path(), "appended").is_empty());
    append.write_all(b"}").unwrap();
    assert_eq!(matching_ids(file.path(), "appended"), ["tail"]);
    writeln!(append).unwrap();
    assert_eq!(
        matching_ids(file.path(), "needle"),
        ["first", "summary", "last", "tail"]
    );
    let small = search_fixture(false);
    writeln!(OpenOptions::new().append(true).open(small.path()).unwrap(), "{TAIL}").unwrap();
    let params = json!({"query":"needle", "limit":2, "context_entries":1});
    assert_eq!(
        search_with(&parent_source(&file), params.clone()),
        search_with(&parent_source(&small), params)
    );
    assert_eq!(fs::read(&copy).unwrap(), saved);
    assert_eq!(fs::metadata(copy).unwrap().modified().unwrap(), copy_time);
}

#[test]
fn search_copy_recovers_from_rewrites_truncation_replacement_and_damage() {
    let file = search_fixture(true);
    let path = file.path();
    assert_eq!(matching_ids(path, "needle"), ["first", "summary", "last"]);
    let copy = sidecar(path);
    let mut transcript = OpenOptions::new().write(true).open(path).unwrap();
    transcript
        .write_all(FIRST.replace("needle first", "fresh marker").as_bytes())
        .unwrap();
    assert_eq!(matching_ids(path, "fresh marker"), ["first"]);
    assert_eq!(matching_ids(path, "needle"), ["summary", "last"]);
    let truncate_at = transcript.metadata().unwrap().len() - OTHER_ENTRIES.last().unwrap().len() as u64 - 1;
    transcript.set_len(truncate_at).unwrap();
    assert_eq!(matching_ids(path, "needle"), ["summary"]);
    search_fixture(true).persist(path).unwrap();
    assert_eq!(matching_ids(path, "needle"), ["first", "summary", "last"]);

    let mut damaged = OpenOptions::new().write(true).open(&copy).unwrap();
    let initial_len = damaged.metadata().unwrap().len();
    damaged.write_all(b"broken frame").unwrap();
    assert_eq!(matching_ids(path, "needle"), ["first", "summary", "last"]);
    assert_eq!(&fs::read(&copy).unwrap()[..4], &[0x28, 0xb5, 0x2f, 0xfd]);
    File::options()
        .write(true)
        .open(&copy)
        .unwrap()
        .set_len(initial_len / 2)
        .unwrap();
    assert_eq!(matching_ids(path, "needle"), ["first", "summary", "last"]);
    assert_eq!(fs::metadata(copy).unwrap().len(), initial_len);
}

fn append_large_batch(path: &Path, id: &str, text: &str) -> u64 {
    let mut file = BufWriter::new(OpenOptions::new().append(true).open(path).unwrap());
    let start = file.get_ref().metadata().unwrap().len();
    let padding = "x".repeat(5 * 1024 * 1024);
    writeln!(
        file,
        r#"{{"type":"custom","id":"padding","parentId":"last","customType":"fixture","data":"{padding}"}}"#
    )
    .unwrap();
    writeln!(
        file,
        r#"{{"type":"message","id":"{id}","parentId":"padding","message":{{"role":"user","content":"{text}"}}}}"#
    )
    .unwrap();
    file.flush().unwrap();
    file.get_ref().metadata().unwrap().len() - start
}

#[cfg(target_os = "linux")]
#[test]
fn search_copy_appends_large_batches_without_rereading_the_prefix() {
    let file = search_fixture(true);
    let path = file.path();
    assert_eq!(matching_ids(path, "needle"), ["first", "summary", "last"]);
    let saved_size = fs::metadata(sidecar(path)).unwrap().len();
    let added = append_large_batch(path, "new", "recent fixture");
    let before = logical_reads();
    assert_eq!(matching_ids(path, "recent fixture"), ["new"]);
    let reads = logical_reads() - before;
    assert!(
        reads < added + 512 * 1024,
        "update read {reads} bytes for {added} new bytes"
    );
    assert!(fs::metadata(sidecar(path)).unwrap().len() > saved_size);
}

#[test]
fn search_copy_rejects_a_cached_batch_that_was_rolled_back_then_replaced() {
    let file = search_fixture(true);
    let path = file.path();
    let original_end = file.as_file().metadata().unwrap().len();
    let discarded = append_large_batch(path, "batch-a", "discarded text");
    assert_eq!(matching_ids(path, "discarded text"), ["batch-a"]);
    assert!(sidecar(path).exists());
    file.as_file().set_len(original_end).unwrap();
    assert_eq!(append_large_batch(path, "batch-b", "different text"), discarded);
    let extra = TAIL.replace("\"last\"", "\"batch-b\"");
    writeln!(OpenOptions::new().append(true).open(path).unwrap(), "{extra}").unwrap();
    assert_eq!(matching_ids(path, "different text"), ["batch-b"]);
    assert!(matching_ids(path, "discarded text").is_empty());
}

#[test]
fn search_copy_reads_small_appends_without_an_exclusive_lock() {
    let file = search_fixture(true);
    let path = file.path();
    assert_eq!(matching_ids(path, "needle"), ["first", "summary", "last"]);
    file.as_file().lock_shared().unwrap();
    writeln!(OpenOptions::new().append(true).open(path).unwrap(), "{TAIL}").unwrap();
    let (results, received) = std::sync::mpsc::channel();
    let result = std::thread::scope(|scope| {
        scope.spawn(move || results.send(matching_ids(path, "appended")).unwrap());
        let result = received.recv_timeout(std::time::Duration::from_secs(10));
        file.as_file().unlock().unwrap();
        result
    });
    assert_eq!(result.unwrap(), ["tail"]);
}

#[test]
fn search_copy_ignores_damage_before_the_active_root() {
    let file = search_fixture(true);
    let path = file.path();
    let root = TAIL.replace("\"last\"", "null");
    writeln!(OpenOptions::new().append(true).open(path).unwrap(), "{root}").unwrap();
    assert_eq!(matching_ids(path, "needle"), ["tail"]);
    let copy = sidecar(path);
    OpenOptions::new()
        .write(true)
        .open(&copy)
        .unwrap()
        .write_all(b"broken frame")
        .unwrap();
    assert_eq!(matching_ids(path, "needle"), ["tail"]);
    assert!(fs::read(copy).unwrap().starts_with(b"broken frame"));
}

#[test]
fn search_copy_write_failure_does_not_fail_search() {
    let file = search_fixture(true);
    fs::create_dir(sidecar(file.path())).unwrap();
    assert_eq!(matching_ids(file.path(), "needle"), ["first", "summary", "last"]);
}

#[cfg(target_os = "linux")]
#[test]
fn search_copy_warm_search_reads_only_a_small_part_of_the_transcript() {
    use std::os::unix::fs::PermissionsExt;
    let file = search_fixture(true);
    let transcript = file.as_file().metadata().unwrap();
    assert_eq!(matching_ids(file.path(), "needle"), ["first", "summary", "last"]);
    let cached = fs::metadata(sidecar(file.path())).unwrap();
    let before = logical_reads();
    assert_eq!(matching_ids(file.path(), "needle"), ["first", "summary", "last"]);
    let reads = logical_reads() - before;
    assert!(
        reads < transcript.len() / 16,
        "warm search read {reads} of {} bytes",
        transcript.len()
    );
    assert_eq!(cached.permissions().mode(), transcript.permissions().mode());
    assert_eq!(
        fs::metadata(sidecar(file.path())).unwrap().modified().unwrap(),
        cached.modified().unwrap()
    );
}

#[test]
fn search_copy_concurrent_searches_across_threads_and_processes() {
    let file = search_fixture(true);
    search_in_two_processes(file.path());
    assert!(sidecar(file.path()).exists());
    let mut append = OpenOptions::new().append(true).open(file.path()).unwrap();
    writeln!(append, "{TAIL}").unwrap();
    search_in_two_processes(file.path());
    assert_eq!(matching_ids(file.path(), "appended"), ["tail"]);
}

fn search_in_two_processes(path: &Path) {
    let children = [spawn_search_child(path), spawn_search_child(path)];
    for child in children {
        wait_for_search_child(child);
    }
}

fn spawn_search_child(path: &Path) -> std::process::Child {
    let test_name = concat!(module_path!(), "::concurrent_copy_child")
        .split_once("::")
        .unwrap()
        .1;
    // This test is already inside cargo-runner's sandbox; the child inherits it.
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--ignored", test_name])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{}", path.display()).unwrap();
    child
}

fn wait_for_search_child(mut child: std::process::Child) {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("concurrent search child exceeded 60 seconds");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "started by the concurrent search test with a shared transcript on stdin"]
fn concurrent_copy_child() {
    let mut path = String::new();
    std::io::stdin().read_line(&mut path).unwrap();
    assert!(!path.is_empty());
    assert_concurrent_searches(Path::new(path.trim_end()));
}

fn assert_concurrent_searches(path: &Path) {
    const THREADS: usize = 4;
    let start = std::sync::Barrier::new(THREADS);
    std::thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| {
                start.wait();
                assert_eq!(matching_ids(path, "needle summary"), ["summary"]);
            });
        }
    });
}
