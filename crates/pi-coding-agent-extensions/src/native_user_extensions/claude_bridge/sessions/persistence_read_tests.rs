use super::*;
use std::os::unix::fs::PermissionsExt;

fn run_isolated(name: &str, association_write: bool) -> Option<tempfile::TempDir> {
    if std::env::var_os("BRIDGE_IO_TEST_ROOT").is_some() {
        return None;
    }
    let dir = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name.split_once("::").unwrap().1, "--nocapture"])
        .env("BRIDGE_IO_TEST_ROOT", dir.path())
        .env("BRIDGE_IO_TEST_WRITE", if association_write { "1" } else { "0" })
        .env("CLAUDE_BRIDGE_DEBUG", "1")
        .env("CLAUDE_BRIDGE_DEBUG_PATH", dir.path().join("debug.log"))
        .output()
        .unwrap();
    assert!(
        String::from_utf8(output.stdout.clone())
            .unwrap()
            .contains("running 1 test"),
        "{output:?}"
    );
    assert!(output.status.success(), "{output:?}");
    Some(dir)
}

/// Prepares the association/session files for one warning mode and returns the expected
/// warning line ("" when none is expected).
fn seed_warning_fixture(
    store: &mut SessionStore,
    key: &JsString,
    root: &std::path::Path,
    old_id: &str,
    association_write: bool,
    unreadable: bool,
) -> String {
    if association_write {
        let parent = store.association_path(key).unwrap().parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o500)).unwrap();
        return String::new();
    }
    if unreadable {
        store.record(key, old_id.into(), 0, root).unwrap();
        // The in-memory mirror takes precedence; this file must not be read.
        std::fs::write(store.association_path(key).unwrap(), "{").unwrap();
        let path = session_records::session_path(&store.claude_dir, root, old_id).unwrap();
        session_records::write_records(&path, &[]).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o0)).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
        store.mark_rebuild(key, true);
        format!(
            "WARNING: could not read session aaaaaaaa: Error: EACCES: permission denied, open '{}'",
            path.to_str().unwrap()
        )
    } else {
        let path = store.association_path(key).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "{").unwrap();
        // native-prefix.ts:301-306 ignores malformed JSON without a warning.
        String::new()
    }
}

async fn sync_and_check_warning(unreadable: bool) {
    let root = PathBuf::from(std::env::var_os("BRIDGE_IO_TEST_ROOT").unwrap());
    let mut store = SessionStore::at(root.join("cc"), root.join("agent"));
    store.verification_logs = Some(super::super::logging::Logs::new().unwrap());
    let key = JsString::from("pi-😀");
    let association_write = std::env::var("BRIDGE_IO_TEST_WRITE").as_deref() == Ok("1");
    let old_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let expected = seed_warning_fixture(&mut store, &key, &root, old_id, association_write, unreadable);
    let context = prior_turn_context();
    let id = store
        .sync(&key, &context, &root, "m")
        .expect("query preparation must proceed")
        .unwrap();
    assert_ne!(id, old_id);
    let path = session_records::session_path(&store.claude_dir, &root, &id).unwrap();
    assert_eq!(session_records::read_records(&path).unwrap().len(), 2);

    let bridge = stream_next_reply(store, &key, &root, context).await;
    let warnings = logged_warnings(&root);
    if association_write {
        assert_eq!(warnings, expected_association_warnings(&bridge, &key, &id, &root));
        return;
    }
    if expected.is_empty() {
        assert!(warnings.is_empty());
        return;
    }
    assert_eq!(warnings, [expected]);
}

/// A prior user/assistant exchange followed by the user prompt "next".
fn prior_turn_context() -> Context {
    let messages = js_json::parse_lossless(
        r#"[{"role":"user","content":"prior","timestamp":1},{"role":"assistant","api":"anthropic-messages","provider":"anthropic","model":"m","content":[{"type":"text","text":"reply"}],"usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":2},{"role":"user","content":"next","timestamp":3}]"#,
    ).unwrap();
    Context {
        system_prompt: None,
        tools: None,
        messages: js_json::from_value(&messages).unwrap(),
    }
}

/// Streams `context` through a bridge that owns `store` and asserts the peer's reply.
async fn stream_next_reply(
    store: SessionStore,
    key: &JsString,
    root: &std::path::Path,
    context: Context,
) -> super::super::provider::BridgeProvider {
    let (peer, config, _) = super::super::integration_tests::setup().await;
    let bridge = super::super::provider::BridgeProvider::new(JsValue::Null, Ok(peer.path().join("claude")));
    *bridge.sessions.lock().unwrap() = Ok(store);
    let mut options = pi_ai::request::SimpleStreamOptions::default();
    options.stream.cwd = Some(root.to_str().unwrap().into());
    options.stream.session_id = Some(key.clone());
    let output = bridge
        .stream(super::super::integration_tests::model(&config), context, Some(options))
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(
        output.stop_reason,
        pi_ai::types::StopReason::Stop,
        "{:?}",
        output.error_message
    );
    let pi_ai::types::AssistantContent::Text(text) = &output.content[0] else {
        panic!("expected query response");
    };
    assert_eq!(text.text, "Claude: next");
    bridge
}

fn logged_warnings(root: &std::path::Path) -> Vec<String> {
    let log = std::fs::read_to_string(root.join("debug.log")).unwrap();
    log.lines()
        .filter_map(|line| line.find("WARNING:").map(|i| line[i..].to_owned()))
        .collect()
}

/// One failed association write for the synced session and one for the completed query.
fn expected_association_warnings(
    bridge: &super::super::provider::BridgeProvider,
    key: &JsString,
    synced_id: &str,
    root: &std::path::Path,
) -> Vec<String> {
    let temp = root
        .join("agent/claude-bridge-sessions/pi-%F0%9F%98%80.json")
        .with_extension(format!("json.{}.tmp", std::process::id()));
    let sessions = bridge.sessions.lock().unwrap();
    let completed_id = &sessions.as_ref().unwrap().mirrors.get(key).unwrap().id;
    [synced_id, completed_id.as_str()]
        .into_iter()
        .map(|id| {
            format!(
                "WARNING: could not record session {} for pi session pi-😀: Error: EACCES: permission denied, open '{}'",
                &id[..8],
                temp.to_str().unwrap()
            )
        })
        .collect()
}

#[test]
fn prior_session_missing_and_torn_lines_keep_existing_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prior.jsonl");
    assert!(session_records::read_records(&path).unwrap().is_empty());
    std::fs::write(&path, "{\"uuid\":\"kept\"}\n{\"uuid\":").unwrap();
    assert_eq!(
        session_records::read_records(&path).unwrap(),
        vec![JsValue::object([("uuid", JsValue::String("kept".into()))])]
    );
}

#[tokio::test]
async fn unreadable_prior_session_warns_and_query_proceeds() {
    if run_isolated(
        concat!(module_path!(), "::unreadable_prior_session_warns_and_query_proceeds"),
        false,
    )
    .is_some()
    {
        return;
    }
    sync_and_check_warning(true).await;
}

#[tokio::test]
async fn unwritable_association_warns_and_query_proceeds() {
    if run_isolated(
        concat!(module_path!(), "::unwritable_association_warns_and_query_proceeds"),
        true,
    )
    .is_some()
    {
        return;
    }
    sync_and_check_warning(false).await;
}

#[tokio::test]
async fn malformed_association_is_ignored_and_query_proceeds() {
    if run_isolated(
        concat!(module_path!(), "::malformed_association_is_ignored_and_query_proceeds"),
        false,
    )
    .is_some()
    {
        return;
    }
    sync_and_check_warning(false).await;
}
