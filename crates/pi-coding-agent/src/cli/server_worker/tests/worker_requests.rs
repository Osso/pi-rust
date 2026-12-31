//! Real daemon pipe readers, private worker databases and an attached client.
use super::*;
use crate::cli::server_command::ServerState;
use crate::cli::server_daemon::{project_mailbox, test_mailbox_state};
use crate::core::session_control_db::{get_control_db_path, list_runtime_mailbox_messages};
use pi_js_compat::{js_json, js_json::parse_lossless};
use std::path::Path;

const CHILD: &str = "PI_TEST_MAILBOX_WORKER";

#[test]
fn project_pipe_fixture() {
    let Ok(id) = std::env::var(CHILD) else { return };
    let mut lines = std::io::stdin().lock().lines();
    while let Some(line) = lines.next() {
        let command = parse_lossless(line.unwrap()).unwrap();
        let data = match command["type"].as_string().unwrap().to_utf8_lossy().as_str() {
            "receive_project_mail" => {
                let delivered = if take_delivery_failure() {
                    Err(std::io::Error::other("temporary failure"))
                } else {
                    project_mailbox::receive(&id.as_str().into(), &command["mail"], &*accepted_messages(&id))
                };
                match delivered {
                    Ok(refused) => js_json!({"refused": refused}),
                    Err(error) => {
                        let response =
                            js_json!({"type":"response","id":command["id"],"success":false,"error":error.to_string()});
                        writeln!(std::io::stdout(), "\n{}", stringify_lossless(&response)).unwrap();
                        std::io::stdout().flush().unwrap();
                        continue;
                    }
                }
            }
            "probe" => {
                writeln!(std::io::stdout(), "\n{}", stringify_lossless(&command["request"])).unwrap();
                std::io::stdout().flush().unwrap();
                parse_lossless(lines.next().unwrap().unwrap()).unwrap()
            }
            _ => panic!("Unexpected command"),
        };
        let response = js_json!({"type":"response","id":command["id"],"success":true,"data":data});
        writeln!(std::io::stdout(), "\n{}", stringify_lossless(&response)).unwrap();
        std::io::stdout().flush().unwrap();
    }
}

/// A file with this name in the worker's state directory makes its next delivery fail.
const DELIVERY_FAILURE: &str = "fail-next-delivery";

fn take_delivery_failure() -> bool {
    let state_dir = std::env::var(crate::config::env_state_dir()).unwrap();
    std::fs::remove_file(Path::new(&state_dir).join(DELIVERY_FAILURE)).is_ok()
}

fn transcript_path(state_dir: &Path, id: &str) -> std::path::PathBuf {
    state_dir.join(format!("{id}.jsonl"))
}

/// The receipts in the worker's transcript, when the test gave it one.
fn accepted_messages(id: &str) -> std::sync::Arc<crate::core::session_control_db::RuntimeMailboxAcceptanceCheck> {
    use crate::core::session_manager::SessionManager;
    let state_dir = std::env::var(crate::config::env_state_dir()).unwrap();
    let path = transcript_path(Path::new(&state_dir), id);
    let session = if path.exists() {
        SessionManager::open(&path.to_str().unwrap().into(), None, None).unwrap()
    } else {
        SessionManager::in_memory(None, None).unwrap()
    };
    crate::core::runtime_mailbox_transcript::snapshot_mailbox_acceptance(&session)
}

fn launch(state: &ServerState, root: &Path, project: &str, id: &str) -> SharedWorker {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "cli::server_worker::tests::worker_requests::project_pipe_fixture",
            "--nocapture",
        ])
        .env(CHILD, id)
        .env(crate::config::env_state_dir(), root.join(project));
    let cwd = format!("/home/osso/{project}");
    let worker = spawn_worker_command(&mut command, cwd.clone().into(), None, Some(state)).unwrap();
    {
        let mut row = worker.lock().unwrap();
        row.session_id = id.into();
        row.session_path = Some(format!("{cwd}/{id}.jsonl").into());
        // Deliberately not a PID that the sender can probe.
        row.pid = Some(4_000_000_000);
    }
    state.workers.lock().unwrap().insert(id.into(), worker.clone());
    worker
}

async fn request(source: &SharedWorker, method: &str, payload: JsValue) -> JsValue {
    let mut command = rpc_frame("probe");
    let frame = js_json!({"type":"worker_request","id":"probe-id","method":method,"payload":payload});
    command.insert("request".into(), frame);
    let reply = rpc_command(source, command).await.unwrap();
    let response = &reply["data"];
    assert_eq!(
        response["type"],
        js_json!("worker_response"),
        "{}",
        stringify_lossless(&reply)
    );
    assert_eq!(response["id"], js_json!("probe-id"));
    response.clone()
}

async fn assert_delivery(source: &SharedWorker, root: &Path, project: &str, id: &str) {
    let payload = js_json!({"senderSessionId":"forged","recipientSessionId":id,"body":"a\nb","threadId":"thread"});
    let reply = request(source, "mailbox_send", payload).await;
    assert_eq!(reply["success"], js_json!(true), "{}", stringify_lossless(&reply));
    let db = get_control_db_path(root.join(project).to_str().unwrap());
    let rows = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sender.session_id, "fixture-session");
    assert_eq!(rows[0].recipient.session_id, id);
    assert_eq!(rows[0].body, "a\nb");
    assert_eq!(rows[0].thread_id, Some("thread".into()));
}

async fn assert_refusals(source: &SharedWorker) {
    let missing = js_json!({"recipientSessionId":"missing","body":"text"});
    let reply = request(source, "mailbox_send", missing).await;
    assert_eq!(reply["error"], js_json!("Recipient main is not running"));
    let oversized = js_json!({"recipientSessionId":"sibling","body":"x".repeat(1024 * 1024)});
    let reply = request(source, "mailbox_send", oversized).await;
    assert_eq!(reply["error"], js_json!("Worker request exceeds 1 MiB"));
}

#[tokio::test]
async fn worker_requests_refuse_a_replaced_pipe_and_exclude_tool_workers() {
    let root = tempfile::tempdir().unwrap();
    let state = test_mailbox_state();
    let original = launch(&state, root.path(), "one", "sender");
    let replacement = launch(&state, root.path(), "one", "sender");
    let tool = launch(&state, root.path(), "one", "tool");
    tool.lock().unwrap().tool_session = true;
    let refused = request(&original, "mailbox_list", js_json!({})).await;
    assert_eq!(refused["error"], js_json!("Unregistered project sender"));
    let listed = request(&replacement, "mailbox_list", js_json!({})).await;
    assert_eq!(listed["data"].as_array().unwrap().len(), 1);
    let payload = js_json!({"recipientSessionId":"tool","body":"text"});
    let reply = request(&replacement, "mailbox_send", payload).await;
    assert_eq!(reply["error"], js_json!("Recipient main is not running"));
    stop_workers([original, replacement, tool]).await;
}

#[tokio::test]
async fn worker_requests_list_and_deliver_to_sibling_and_other_project_without_client_events() {
    let root = tempfile::tempdir().unwrap();
    let state = test_mailbox_state();
    let source = launch(&state, root.path(), "one", "fixture-session");
    let sibling = launch(&state, root.path(), "one", "sibling");
    let other = launch(&state, root.path(), "two", "other");
    let mut client = attach_event_client(&source).await;
    let reply = request(&source, "mailbox_list", js_json!({})).await;
    let rows = reply["data"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for (row, id) in rows.iter().zip(["fixture-session", "sibling", "other"]) {
        assert_eq!(row["sessionId"], js_json!(id));
        assert_eq!(row["status"], js_json!("running"));
        assert_eq!(row["checkStatus"], js_json!("ok"));
        assert_eq!(row["eligibleToReceive"], js_json!(true));
        assert_eq!(row["pid"], js_json!(4_000_000_000_u32));
    }
    assert_delivery(&source, root.path(), "one", "sibling").await;
    assert_delivery(&source, root.path(), "two", "other").await;
    assert_refusals(&source).await;
    assert!(matches!(client.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    stop_workers([source, sibling, other]).await;
}

/// Queues "hello\nthere" for the main `pilot` in the host inbox.
fn import_relay_text(host: &JsString) {
    use crate::core::host_relay_store::{RelayMailbox, import_relay_mailbox};
    let message = RelayMailbox {
        seq: 1,
        session_path: "remote.jsonl".into(),
        message_id: "message_1".into(),
        data: js_json!({"id":"message_1","kind":"message","status":"pending","recipientHost":"hub","createdAt":super::super::now_iso(),
            "recipientSessionId":"pilot","recipientAgentId":null,"senderSessionId":"browser-cli","senderAgentId":null,
            "fromAgentId":"main","toAgentId":"main","body":"hello\nthere","threadId":"demo"}),
    };
    import_relay_mailbox(host, &"aso".into(), &message, &"hub".into()).unwrap();
    assert!(has_relay_text(host));
}

fn has_relay_text(host: &JsString) -> bool {
    let rows = list_runtime_mailbox_messages(host).unwrap();
    rows.iter().any(|row| row.body == "hello\nthere")
}

async fn wait_for_transfer(host: &JsString) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while has_relay_text(host) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_repeated_transfer_of_an_accepted_message_is_not_delivered_again() {
    use crate::core::runtime_mailbox_transcript::RUNTIME_MAILBOX_ACCEPTANCE_CUSTOM_TYPE;
    let root = tempfile::tempdir().unwrap();
    let state = test_mailbox_state();
    let host = get_control_db_path(root.path().to_str().unwrap());
    let private = get_control_db_path(root.path().join("one").to_str().unwrap());
    import_relay_text(&host);
    // The first transfer was accepted, but the host kept its copy.
    let store_ref = list_runtime_mailbox_messages(&host).unwrap()[0].store_ref.clone();
    let entries = [
        js_json!({"type":"session","version":3,"id":"pilot","timestamp":super::super::now_iso(),"cwd":root.path().to_str().unwrap()}),
        js_json!({"type":"custom","id":"a1","parentId":null,"timestamp":super::super::now_iso(),
            "customType":RUNTIME_MAILBOX_ACCEPTANCE_CUSTOM_TYPE,"data":{"mailboxStoreRefs":[store_ref]}}),
    ];
    let transcript: String = entries
        .iter()
        .map(|entry| format!("{}\n", stringify_lossless(entry)))
        .collect();
    std::fs::create_dir_all(root.path().join("one")).unwrap();
    std::fs::write(transcript_path(&root.path().join("one"), "pilot"), transcript).unwrap();

    let worker = launch(&state, root.path(), "one", "pilot");
    project_mailbox::start_inbox_at(&worker, &"pilot".into(), host.clone());
    wait_for_transfer(&host).await;
    assert!(list_runtime_mailbox_messages(private).unwrap().is_empty());
    stop_workers([worker]).await;
}

#[tokio::test]
async fn project_registration_transfers_queued_relay_text_to_private_db() {
    let root = tempfile::tempdir().unwrap();
    let state = test_mailbox_state();
    let host = get_control_db_path(root.path().to_str().unwrap());
    let private = get_control_db_path(root.path().join("one").to_str().unwrap());
    import_relay_text(&host);
    let worker = launch(&state, root.path(), "one", "pilot");
    project_mailbox::start_inbox_at(&worker, &"pilot".into(), host.clone());
    wait_for_transfer(&host).await;
    let rows = list_runtime_mailbox_messages(private).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sender_host, Some("aso".into()));
    assert_eq!(rows[0].sender.session_id, "browser-cli");
    assert_eq!(rows[0].thread_id, Some("demo".into()));
    assert_eq!(rows[0].store_ref.message_id, "message_1");
    stop_workers([worker]).await;
}

/// The pilot project's main `pilot` runs foreman `agent_277`, whose remote child `agent_351` runs on aso.
fn seed_remote_child_tree(private: &JsString, foreman_lifecycle: &str) {
    use crate::core::session_control_db::{
        WritableSessionMetadata, bootstrap_multi_agent_agent, write_session_metadata,
    };
    let now = super::super::now_iso();
    let metadata: WritableSessionMetadata = js_json::from_value(&js_json!({"sessionPath":"/home/osso/one/pilot.jsonl",
        "id":"pilot","cwd":"/home/osso/one","createdAt":now,"modifiedAt":now,"messageCount":0,"firstMessage":""}))
    .unwrap();
    write_session_metadata(private, &metadata).unwrap();
    let agent = |id: &str, parent: &str, lifecycle: &str, transcript: JsValue| {
        js_json!({"id":id,"parentId":parent,"displayName":id,"agentType":"foreman","lifecycle":lifecycle,"revision":1,
            "createdAt":now,"updatedAt":now,"cwd":"/home/osso/one","transcript":transcript,
            "permission":{"policy":"on-request","narrowed":true}})
    };
    let foreman = agent(
        "agent_277",
        "main",
        foreman_lifecycle,
        js_json!({"sessionId":"foreman-session"}),
    );
    let remote = agent(
        "agent_351",
        "agent_277",
        "running",
        js_json!({"sessionId":"remote-session","host":"aso"}),
    );
    for (id, data) in [("agent_277", foreman), ("agent_351", remote)] {
        bootstrap_multi_agent_agent(private, "/home/osso/one/pilot.jsonl", &id.into(), &data).unwrap();
    }
}

/// A parent request from aso as the hub relay imports it for the project main `pilot`.
fn queue_imported_parent_request(host: &JsString, question: bool) {
    use crate::core::session_control_db::{
        EnqueueStoredRuntimeMailboxMessageInput, RuntimeMailboxAddress, RuntimeMailboxMessageKind,
        RuntimeMailboxStoreRef, enqueue_stored_runtime_mailbox_message,
    };
    let mut input = EnqueueStoredRuntimeMailboxMessageInput {
        recipient_host: None,
        recipient: RuntimeMailboxAddress {
            session_id: "pilot".into(),
            agent_id: None,
        },
        sender: RuntimeMailboxAddress {
            session_id: "remote-session".into(),
            agent_id: Some("agent_351".into()),
        },
        kind: RuntimeMailboxMessageKind::ParentRequest,
        store_ref: RuntimeMailboxStoreRef {
            session_path: "remote-parent:remote-session".into(),
            message_id: "request_1".into(),
        },
        message: js_json!({"id":"request_1","kind":"parent_request","status":"pending","senderHost":"aso",
            "fromAgentId":"agent_351","toAgentId":"main","body":"report\nready"}),
        updated_at: None,
    };
    if question {
        input.message["remoteQuestion"] = js_json!({"requestId":"q1","blocking":true});
    }
    enqueue_stored_runtime_mailbox_message(host, &input).unwrap();
}

fn has_parent_request(host: &JsString) -> bool {
    let rows = list_runtime_mailbox_messages(host).unwrap();
    rows.iter().any(|row| row.body == "report\nready")
}

#[tokio::test]
async fn project_inbox_keeps_a_parent_request_after_a_temporary_delivery_failure() {
    let root = tempfile::tempdir().unwrap();
    let state = test_mailbox_state();
    let host = get_control_db_path(root.path().to_str().unwrap());
    let private = get_control_db_path(root.path().join("one").to_str().unwrap());
    seed_remote_child_tree(&private, "running");
    queue_imported_parent_request(&host, false);
    let failure = root.path().join("one").join(DELIVERY_FAILURE);
    std::fs::write(&failure, "").unwrap();

    let worker = launch(&state, root.path(), "one", "pilot");
    project_mailbox::start_inbox_at(&worker, &"pilot".into(), host.clone());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while failure.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // The next periodic wake delivers it.
        while has_parent_request(&host) {
            project_mailbox::wake_inbox(&state, &"pilot".into());
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the request is delivered on a later drain");
    let rows = list_runtime_mailbox_messages(private).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipient.agent_id, Some("agent_277".into()));
    assert!(
        list_runtime_mailbox_messages(&host).unwrap().is_empty(),
        "no refusal goes to the child"
    );
    stop_workers([worker]).await;
}

async fn drain_parent_request(root: &Path, state: &ServerState, host: &JsString) -> SharedWorker {
    let worker = launch(state, root, "one", "pilot");
    project_mailbox::start_inbox_at(&worker, &"pilot".into(), host.clone());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while has_parent_request(host) {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the project inbox takes the parent request");
    worker
}

/// Live 2026-12-15: aso agent_351's report to its foreman agent_277 inside the pi-rust project
/// worker stayed queued as "not running".
#[tokio::test]
async fn project_mailbox_routes_a_remote_childs_question_to_its_direct_parent_agent() {
    use crate::core::session_control_db::{
        RuntimeMailboxAddress, RuntimeMailboxMessageKind, RuntimeMailboxRegistrationOptions, list_open_questions,
        register_runtime_mailbox_listener,
    };
    let root = tempfile::tempdir().unwrap();
    let state = test_mailbox_state();
    let host = get_control_db_path(root.path().to_str().unwrap());
    let private = get_control_db_path(root.path().join("one").to_str().unwrap());
    seed_remote_child_tree(&private, "running");
    let main = RuntimeMailboxAddress {
        session_id: "pilot".into(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &private,
        &main,
        std::process::id(),
        None,
        RuntimeMailboxRegistrationOptions {
            remote_child_questions: true,
            ..Default::default()
        },
    )
    .unwrap();
    queue_imported_parent_request(&host, true);
    let worker = drain_parent_request(root.path(), &state, &host).await;
    let rows = list_runtime_mailbox_messages(&private).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipient.session_id, "foreman-session");
    assert_eq!(rows[0].recipient.agent_id, Some("agent_277".into()));
    assert_eq!(rows[0].sender.session_id, "remote-session");
    assert_eq!(rows[0].sender.agent_id, Some("agent_351".into()));
    assert_eq!(rows[0].sender_host, Some("aso".into()));
    assert_eq!(rows[0].kind, RuntimeMailboxMessageKind::ParentRequest);
    let questions = list_open_questions(&private, &"/home/osso/one/pilot.jsonl".into(), &"agent_351".into()).unwrap();
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].request_id, "q1");
    assert!(questions[0].blocking);
    assert!(list_runtime_mailbox_messages(&host).unwrap().is_empty());
    stop_workers([worker]).await;
}

#[tokio::test]
async fn project_inbox_refuses_a_parent_request_whose_parent_ended_and_tells_the_sender() {
    let root = tempfile::tempdir().unwrap();
    let state = test_mailbox_state();
    let host = get_control_db_path(root.path().to_str().unwrap());
    let private = get_control_db_path(root.path().join("one").to_str().unwrap());
    seed_remote_child_tree(&private, "completed");
    queue_imported_parent_request(&host, false);
    let worker = drain_parent_request(root.path(), &state, &host).await;
    assert!(list_runtime_mailbox_messages(private).unwrap().is_empty());
    assert_eq!(list_runtime_mailbox_messages(&host).unwrap().len(), 1);
    let notice = crate::core::host_relay_store::next_relay_mailbox(&host, &"aso".into(), None)
        .unwrap()
        .expect("a notice relayed back to aso");
    assert_eq!(notice.data["recipientSessionId"], js_json!("remote-session"));
    assert_eq!(notice.data["recipientAgentId"], js_json!("agent_351"));
    let body = notice.data["body"].as_string().unwrap().to_utf8_lossy();
    assert!(
        body.contains("parent agent agent_277 of agent_351 is not running"),
        "{body}"
    );
    stop_workers([worker]).await;
}

async fn stop_workers<const N: usize>(workers: [SharedWorker; N]) {
    for worker in workers {
        worker.lock().unwrap().stdin.take();
        let child = worker.lock().unwrap().child.clone().unwrap();
        assert!(child.wait_exit().await.unwrap().success());
    }
}
