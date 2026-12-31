use super::*;
use pi_coding_agent::core::extensions::types::{BoxFuture, WorkerTransport};
use tokio::sync::mpsc::{self, UnboundedReceiver};

struct Directory(mpsc::UnboundedSender<JsValue>);

impl WorkerTransport for Directory {
    fn request<'a>(&'a self, method: &'a str, payload: JsValue) -> BoxFuture<'a, Result<JsValue, JsString>> {
        Box::pin(async move {
            match method {
                "mailbox_list" => Ok(json!([{"sessionId":"sibling","sessionPath":"/project/sibling.jsonl",
                    "pid":4321,"status":"running","startedAt":"now","checkStatus":"ok",
                    "agentGeneration":0,"eligibleToReceive":true}])),
                "mailbox_target" => Ok(json!(payload["sessionId"] == json!("sibling"))),
                "mailbox_send" => {
                    self.0.send(payload).unwrap();
                    Ok(JsValue::Null)
                }
                _ => panic!("unexpected method {method}"),
            }
        })
    }

    fn subscribe(&self, _: JsString) -> UnboundedReceiver<JsValue> {
        panic!("unexpected subscription")
    }

    fn unregister(&self, _: &JsString) {
        panic!("unexpected subscription")
    }
}

fn seed_stopped_sessions(dir: &TempDir, db: &JsString) {
    for id in ["sibling", "stopped"] {
        drop(persist_mailbox_session(dir, db, id));
        let mut health = empty_session_health(id, "2026-01-01T00:00:00.000Z");
        health.check_status = SessionCheckStatus::Dead;
        health.checked_generation = Some(health.agent_generation);
        write_session_health(db, &health).unwrap();
    }
}

#[tokio::test]
async fn live_sibling_overrides_private_dead_row_for_list_and_send() {
    let dir = TempDir::new().unwrap();
    let db = get_control_db_path(dir.path().to_str().unwrap());
    let sender = persist_mailbox_session(&dir, &db, "sender");
    seed_stopped_sessions(&dir, &db);
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store.set_persistence_session_manager(Some(&*sender.lock().unwrap()));
    let (mut runner, ctx) = tool_context::TestContextBuilder::new(dir.path().to_str().unwrap(), sender)
        .control_db_path(db.clone())
        .build()
        .await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    runner.set_worker_rpc(Some(Arc::new(Directory(tx))));
    assert_directory(ctx.clone()).await;
    let params = SendAgentMessageParams {
        message: "hello\nthere".into(),
        to_agent_id: "main".into(),
        to_session_id: Some("sibling".into()),
        ..Default::default()
    };
    let result = send_agent_message(&store, &params, Some(&ctx), None).await.unwrap();
    assert_eq!(result.is_error, None);
    assert_eq!(
        rx.try_recv().unwrap(),
        json!({"recipientSessionId":"sibling","body":"hello\nthere"})
    );
    let remote = SendAgentMessageParams {
        to_host: Some("remote.test".into()),
        ..params
    };
    let result = send_agent_message(&store, &remote, Some(&ctx), None).await.unwrap();
    assert_eq!(result.is_error, None);
    assert_eq!(
        rx.try_recv().unwrap(),
        json!({"recipientSessionId":"sibling","body":"hello\nthere","toHost":"remote.test"})
    );
    assert!(list_runtime_mailbox_messages(&db).unwrap().is_empty());
}

/// Live 2026-12-31: agents under a foreman of MangaHelpers got "Recipient main is not running" for
/// the main of their own project, because their parent session is the foreman's.
#[tokio::test]
async fn agent_below_a_foreman_reaches_its_own_project_main_in_the_private_store() {
    let dir = TempDir::new().unwrap();
    let db = get_control_db_path(dir.path().to_str().unwrap());
    let sender = persist_mailbox_session(&dir, &db, "nested");
    drop(persist_mailbox_session(&dir, &db, "own-main"));
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    store.set_persistence_session_manager(Some(&*sender.lock().unwrap()));
    let (mut runner, ctx) = tool_context::TestContextBuilder::new(dir.path().to_str().unwrap(), sender)
        .control_db_path(db.clone())
        .agent_id("agent_9")
        .build()
        .await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    runner.set_worker_rpc(Some(Arc::new(Directory(tx))));
    let params = SendAgentMessageParams {
        message: "audit done".into(),
        to_agent_id: "main".into(),
        to_session_id: Some("own-main".into()),
        ..Default::default()
    };
    let result = send_agent_message(&store, &params, Some(&ctx), None).await.unwrap();
    assert_eq!(result.is_error, None);
    assert!(rx.try_recv().is_err(), "the daemon must not get this mail");
    let rows = list_runtime_mailbox_messages(&db).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].recipient.session_id, "own-main");
    assert_eq!(rows[0].sender.agent_id, Some("agent_9".into()));
}

async fn assert_directory(ctx: ExtensionContext) {
    let result = execute(&ListSessionsTool::new(), json!({}), ctx).await.unwrap();
    let details = result.details.unwrap();
    let rows = details["sessions"].as_array().unwrap();
    let mut sibling = rows.iter().filter(|row| row["sessionId"] == json!("sibling"));
    let row = sibling.next().unwrap();
    assert_eq!(row["status"], json!("running"));
    assert_eq!(row["pid"], json!(4321));
    assert!(sibling.next().is_none());
    assert!(
        rows.iter()
            .any(|row| row["sessionId"] == json!("stopped") && row["status"] == json!("ended"))
    );
}
