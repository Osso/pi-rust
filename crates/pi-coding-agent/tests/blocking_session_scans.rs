//! A regular transcript file stays blocked until another task on the same runtime releases it.

use std::future::Future;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use pi_coding_agent::bundled_extensions::agents_core::runtime::create_multi_agent_runtime_handles;
use pi_coding_agent::bundled_extensions::agents_core::spawn_attach_runtime::{
    AttachSessionAgentParams, AttachSessionAgentRuntimeInput, attach_session_agent,
};
use pi_coding_agent::core::desktop_notification::SystemDesktopNotifier;
use pi_coding_agent::core::multi_agent_store::MultiAgentStore;
use pi_coding_agent::core::session_control_db::get_control_db_path;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::tools::search_current_session_history::create_search_current_session_history_tool_definition;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::decode_node_path;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

use crate::shared_tool_context::TestContextBuilder;

// A Linux lease blocks File::open on a real transcript, including scans that skip non-regular files.
// The subprocess watchdog releases the lease even if the runtime is stuck in that open.
const HOLD_TRANSCRIPT: &str = r#"
import fcntl, select, signal, sys

watchdog = 10
signals = {signal.SIGIO}
signal.pthread_sigmask(signal.SIG_BLOCK, signals)
with open(sys.argv[1], 'r+b') as transcript:
    fcntl.fcntl(transcript, fcntl.F_SETLEASE, fcntl.F_WRLCK)
    print('leased', flush=True)
    if signal.sigtimedwait(signals, watchdog) is None:
        sys.exit('no reader opened the leased transcript')
    print('reader blocked', flush=True)
    if not select.select([sys.stdin], [], [], watchdog)[0]:
        sys.exit('runtime did not release the blocked transcript reader')
    sys.stdin.read(1)
"#;

async fn run_with_blocked_transcript<T>(path: &JsString, tool: impl Future<Output = T>) -> T {
    let mut lease = Command::new("/usr/bin/python3")
        .args(["-c", HOLD_TRANSCRIPT])
        .arg(encode_node_utf8(path))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("start transcript lease fixture");
    let mut events = BufReader::new(lease.stdout.take().expect("fixture stdout")).lines();
    assert_eq!(
        events.next_line().await.expect("lease event").as_deref(),
        Some("leased")
    );

    let progress = tokio::spawn(async move { events.next_line().await.expect("reader event") });
    tokio::pin!(tool);
    tokio::select! {
        biased;
        _ = &mut tool => panic!("the tool finished before the runtime could advance during the blocked read"),
        event = progress => assert_eq!(event.expect("concurrent reader event task").as_deref(), Some("reader blocked")),
    }
    drop(lease.stdin.take().expect("fixture stdin"));
    assert!(lease.wait().await.expect("transcript lease fixture exit").success());
    tool.await
}

#[tokio::test(flavor = "current_thread")]
async fn history_scan_allows_runtime_progress() {
    let temp = tempfile::tempdir().expect("temp dir");
    let dir = decode_node_path(temp.path().as_os_str());
    let mut session = SessionManager::create(&dir, Some(&dir), None).expect("create transcript");
    let older_message = json::from_value(&json!({"role":"user","content":"deployment cobalt","timestamp":1}))
        .expect("older message fixture");
    let older = session.append_message(older_message).expect("append older message");
    let kept_message =
        json::from_value(&json!({"role":"user","content":"follow up","timestamp":2})).expect("kept message fixture");
    let kept = session.append_message(kept_message).expect("append kept message");
    session
        .append_compaction(
            &"previous messages summarized".into(),
            &kept,
            1000.0,
            Default::default(),
        )
        .expect("compact transcript");
    session.persist_for_recovery().expect("persist compacted transcript");
    let path = session.get_session_file().expect("transcript path");
    let reopened = SessionManager::open(path, None, None).expect("reopen compacted transcript");
    let (_runner, context) = TestContextBuilder::new(dir, Arc::new(Mutex::new(reopened)))
        .build()
        .await;
    let tool = create_search_current_session_history_tool_definition();
    let search = (tool.execute)("history".into(), json!({"query":"cobalt"}), None, None, Some(context));

    let result = run_with_blocked_transcript(path, search).await.expect("search history");
    let details = result.details.expect("history search details");
    assert_eq!(details["totalMatches"], json!(1));
    assert_eq!(details["entries"][0]["id"], json!(older));
    assert_eq!(details["entries"][0]["compacted"], json!(true));
}

#[tokio::test(flavor = "current_thread")]
async fn attach_by_id_scan_allows_runtime_progress() {
    let temp = tempfile::tempdir().expect("temp dir");
    let dir = decode_node_path(temp.path().as_os_str());
    let db = get_control_db_path(dir.clone());
    let mut parent = SessionManager::create(&dir, Some(&dir), None).expect("create parent session");
    parent.persist_for_recovery().expect("persist parent session");
    parent
        .set_metadata_control_db_path(Some(&db), Default::default())
        .expect("index parent session");
    let store = Arc::new(MultiAgentStore::new(Default::default()));
    store.set_persistence_session_manager(Some(&parent));
    let (_runner, ctx) = TestContextBuilder::new(&dir, Arc::new(Mutex::new(parent)))
        .control_db_path(db)
        .build()
        .await;
    let mut saved = SessionManager::create(&dir, Some(&dir), None).expect("create unindexed target session");
    saved.persist_for_recovery().expect("persist target session");
    let id = saved.get_session_id();
    let path = saved.get_session_file().expect("target session path");
    let handles = create_multi_agent_runtime_handles();
    let input = AttachSessionAgentRuntimeInput {
        create_attached_session: None,
        ctx,
        desktop_notifier: Arc::new(SystemDesktopNotifier),
        dispatches: handles.dispatches,
        handles: Some(handles.sessions),
        ownerships: handles.ownerships,
        params: AttachSessionAgentParams {
            session_id: Some(id.clone()),
            ..Default::default()
        },
        store,
        waiting_desktop_notifications: Arc::default(),
    };

    let result = run_with_blocked_transcript(path, attach_session_agent(&input))
        .await
        .expect("attach by ID");
    let details = result.details.expect("attachment details");
    assert_eq!(details["agent"]["transcript"]["sessionId"], json!(id));
    assert_eq!(details["agent"]["transcript"]["path"], json!(path));
}

#[tokio::test(flavor = "current_thread")]
async fn attach_by_name_scan_allows_runtime_progress() {
    let temp = tempfile::tempdir().expect("temp dir");
    let dir = decode_node_path(temp.path().as_os_str());
    let db = get_control_db_path(dir.clone());
    let mut parent = SessionManager::create(&dir, Some(&dir), None).expect("create parent session");
    parent.persist_for_recovery().expect("persist parent session");
    parent
        .set_metadata_control_db_path(Some(&db), Default::default())
        .expect("index parent session");
    let store = Arc::new(MultiAgentStore::new(Default::default()));
    store.set_persistence_session_manager(Some(&parent));
    let mut saved = SessionManager::create(&dir, Some(&dir), None).expect("create named target session");
    saved.persist_for_recovery().expect("persist target session");
    saved
        .set_metadata_control_db_path(Some(&db), Default::default())
        .expect("index target metadata without marking the directory indexed");
    let name = JsString::from("Saved lookup target");
    saved.set_session_name(Some(&name), None).expect("name target session");
    let id = saved.get_session_id();
    let path = saved.get_session_file().expect("target session path");
    // A cold directory lookup must backfill this unrelated unindexed transcript.
    let mut unindexed = SessionManager::create(&dir, Some(&dir), None).expect("create unindexed session");
    unindexed.persist_for_recovery().expect("persist unindexed session");
    let blocked_path = unindexed.get_session_file().expect("unindexed session path");
    let (_runner, ctx) = TestContextBuilder::new(&dir, Arc::new(Mutex::new(parent)))
        .control_db_path(db)
        .build()
        .await;
    let handles = create_multi_agent_runtime_handles();
    let input = AttachSessionAgentRuntimeInput {
        create_attached_session: None,
        ctx,
        desktop_notifier: Arc::new(SystemDesktopNotifier),
        dispatches: handles.dispatches,
        handles: Some(handles.sessions),
        ownerships: handles.ownerships,
        params: AttachSessionAgentParams {
            name: Some(name.clone()),
            ..Default::default()
        },
        store,
        waiting_desktop_notifications: Arc::default(),
    };

    let result = run_with_blocked_transcript(blocked_path, attach_session_agent(&input))
        .await
        .expect("attach by name");
    let details = result.details.expect("attachment details");
    assert_eq!(details["agent"]["displayName"], json!(name));
    assert_eq!(details["agent"]["transcript"]["sessionId"], json!(id));
    assert_eq!(details["agent"]["transcript"]["path"], json!(path));
}
