//! A child of a daemon worker sends main-to-main text through the same daemon route as its main.
use super::*;
use pi_coding_agent::core::extensions::types::{BoxFuture, WorkerTransport};
use pi_js_compat::js_json::JsValue;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

/// The daemon side of the worker pipe: the listed live mains, and `mailbox_send` is recorded.
struct Daemon(UnboundedSender<(String, JsValue)>, Vec<JsString>);

impl WorkerTransport for Daemon {
    fn request<'a>(&'a self, method: &'a str, payload: JsValue) -> BoxFuture<'a, Result<JsValue, JsString>> {
        Box::pin(async move {
            self.0.send((method.to_owned(), payload)).unwrap();
            match method {
                "mailbox_list" => Ok(JsValue::Array(
                    self.1
                        .iter()
                        .map(|id| {
                            json!({"sessionId":id,"sessionPath":"/project/main.jsonl",
                            "pid":4321,"status":"running","startedAt":"now","checkStatus":"ok",
                            "agentGeneration":0,"eligibleToReceive":true})
                        })
                        .collect(),
                )),
                "mailbox_target" => Ok(JsValue::Bool(true)),
                "mailbox_send" => Ok(JsValue::Null),
                _ => Err(JsString::from("unexpected worker request ") + method),
            }
        })
    }

    fn subscribe(&self, _: JsString) -> UnboundedReceiver<JsValue> {
        mpsc::unbounded_channel().1
    }

    fn unregister(&self, _: &JsString) {}
}

fn tool_call_message(name: &str, arguments: JsValue) -> pi_ai::providers::faux::FauxResponseStep {
    faux_assistant_message(
        faux_tool_call(name, arguments.as_object().cloned().expect("object"), None),
        FauxAssistantMessageOptions {
            stop_reason: Some(StopReason::ToolUse),
            ..Default::default()
        },
    )
    .into()
}

/// Live 2026-12-15: a foreman under a project main got "Unknown local session" for Maintenance.
#[tokio::test]
async fn child_of_a_daemon_worker_sends_main_mail_through_the_daemon() {
    let ChildMail { texts, sends, .. } = send_from_child(|_| "sibling-main".into()).await;
    assert_eq!(texts, [JsString::from("Sent.")]);
    let [mail] = sends.as_slice() else {
        panic!("one mail expected: {sends:?}")
    };
    assert_eq!(mail["recipientSessionId"], json!("sibling-main"));
    let body = mail["body"].as_string().unwrap().to_utf8_lossy();
    let (header, text) = body.split_once('\n').unwrap();
    assert!(header.starts_with("[From sub-agent agent_"), "{header}");
    assert_eq!(text, "status\nready");
}

/// Live 2026-12-17: WoO periodic audits addressing their own project main got
/// "Project mailbox: Recipient main is not running", because the daemon saw the worker main as
/// both sender and recipient.
#[tokio::test]
async fn child_of_a_daemon_worker_sends_its_own_main_mail_locally() {
    let ChildMail { texts, sends, .. } = send_from_child(|parent| parent.clone()).await;
    assert_eq!(texts, [JsString::from("Sent message to main.")]);
    assert_eq!(sends, Vec::<JsValue>::new());
}

/// Children named a report by its path in the working directory and had to send the whole message
/// again, because the store accepts only absolute paths.
#[tokio::test]
async fn relative_file_reference_of_a_child_reaches_the_parent_as_an_absolute_path() {
    let mail = run_child(|_| {
        (
            "contact_parent",
            json!({"body": "report", "fileRefs": [{"path": "docs/../report.md", "label": "Report"}, {"path": "/tmp/log"}]}),
        )
    })
    .await;
    assert_eq!(mail.texts, [JsString::from("Contacted parent for implement.")]);
    assert_eq!(
        mail.details[0]["message"]["fileRefs"],
        json!([{"path": format!("{}/report.md", mail.cwd), "label": "Report"}, {"path": "/tmp/log"}])
    );
}

/// What one mailbox tool call of a child produced.
struct ChildMail {
    cwd: String,
    /// Results of the tool call.
    texts: Vec<JsString>,
    /// Payloads sent to the daemon.
    sends: Vec<JsValue>,
    /// Structured details of these results; `message` is the stored mailbox message.
    details: Vec<JsValue>,
}

/// Lets a child of a daemon-worker main send one main message to `target(parent id)`.
async fn send_from_child(target: impl Fn(&JsString) -> JsString) -> ChildMail {
    run_child(|parent_id| {
        (
            "send_agent_message",
            json!({"toAgentId": "main", "toSessionId": target(parent_id), "body": "status\nready"}),
        )
    })
    .await
}

/// Spawns a child of a daemon-worker main that makes the tool call `call(parent id)`.
async fn run_child(call: impl Fn(&JsString) -> (&'static str, JsValue)) -> ChildMail {
    let dir = tempfile::tempdir().expect("temp dir");
    let cwd = dir.path().join("repo").display().to_string();
    std::fs::create_dir_all(&cwd).expect("cwd");
    let agent_dir = write_faux_agent_dir(dir.path());
    let control_db_path = get_control_db_path(pi_coding_agent::config::get_user_state_root().expect("state root"));
    let faux = faux_provider(RegisterFauxProviderOptions {
        provider: Some("faux".to_owned()),
        models: Some(vec![faux_model()]),
        ..Default::default()
    });
    let runtime = model_registry(&faux).await;
    let model = faux.get_model(None).expect("model");
    let parent_manager = create_parent_manager(dir.path(), &cwd, &control_db_path);
    let store = create_first_party_multi_agent_store();
    store.set_persistence_session_manager(Some(&TestPersistence {
        control_db_path: control_db_path.clone(),
        session_path: parent_manager.get_session_file().expect("session file").to_owned(),
    }));
    let handles = create_multi_agent_runtime_handles();
    // As in startup: children load the same first-party extensions as their main.
    let child_factories = Arc::new(std::sync::Mutex::new(Vec::new()));
    let factories = create_first_party_extension_factories(
        Some(&FirstPartyOrchestration {
            store: Arc::clone(&store),
            runtime_handles: handles.clone(),
            is_agent_view_user_owned: Arc::default(),
        }),
        pi_ai::http::default_fetch(),
        &agent_dir.as_str().into(),
        Arc::new({
            let child_factories = Arc::clone(&child_factories);
            move || child_factories.lock().unwrap().clone()
        }),
    )
    .expect("first-party factories");
    child_factories.lock().unwrap().clone_from(&factories);
    let parent = create_agent_session(CreateAgentSessionOptions {
        cwd: Some(cwd.as_str().into()),
        agent_dir: Some(agent_dir.into()),
        model_registry: Some(runtime),
        model: Some(model),
        thinking_level: Some(ThinkingLevel::Off),
        session_manager: Some(parent_manager),
        control_db_path: Some(control_db_path.clone()),
        multi_agent_store: Some(Arc::clone(&store)),
        extension_factories: factories,
        ..Default::default()
    })
    .await
    .expect("parent session")
    .session;
    let parent_id = parent.session_manager().get_session_id().clone();
    let (tool, arguments) = call(&parent_id);
    let (daemon, mut requests) = mpsc::unbounded_channel();
    parent
        .bind_extensions(ExtensionBindings {
            worker_rpc: Some(Arc::new(Daemon(daemon, vec!["sibling-main".into(), parent_id]))),
            ..Default::default()
        })
        .await
        .expect("bind parent extensions");

    faux.set_responses(vec![
        tool_call_message(tool, arguments),
        faux_assistant_message("sent", FauxAssistantMessageOptions::default()).into(),
        tool_call_message("end_turn", json!({"reason": "done"})),
    ]);
    let spawn = parent
        .extension_runner()
        .get_tool_definition("spawn_agent")
        .expect("spawn_agent definition");
    let spawned = (spawn.execute)(
        "spawn".to_owned(),
        json!({"prompt": "Send the status to the sibling main session", "agentType": "implement", "context": "fresh"}),
        None,
        None,
        Some(parent.extension_runner().create_context()),
    )
    .await
    .expect("spawn_agent tool");
    let agent_id = spawned.details.expect("details")["agent"]["id"]
        .as_string()
        .expect("agent id")
        .to_owned();
    let dispatch = handles.dispatches.lock().expect("dispatches").get(&agent_id).cloned();
    dispatch.expect("dispatch future").await.expect("dispatch result");

    let transcript = store
        .get_agent(&agent_id)
        .expect("child")
        .transcript
        .expect("transcript");
    let (texts, details) = tool_results(&transcript.path.expect("child session file"), tool);
    ChildMail {
        cwd,
        texts,
        sends: drain_mailbox_sends(&mut requests),
        details,
    }
}

/// Writes an agent dir whose `implement` agents use the faux model; returns its path.
fn write_faux_agent_dir(root: &std::path::Path) -> String {
    let agent_dir = root.join("agent");
    std::fs::create_dir_all(&agent_dir).expect("agent dir");
    std::fs::write(
        agent_dir.join("settings.json"),
        pi_js_compat::js_json::stringify_lossless(
            &json!({"agents": {"implement": {"model": "faux/faux-1", "thinkingLevel": "off"}}}),
        ),
    )
    .expect("settings");
    agent_dir.display().to_string()
}

fn create_parent_manager(root: &std::path::Path, cwd: &str, control_db_path: &JsString) -> SessionManager {
    let mut manager = SessionManager::create(
        &JsString::from(cwd),
        Some(&JsString::from(root.join("sessions").display().to_string())),
        None,
    )
    .expect("parent manager");
    manager
        .set_metadata_control_db_path(Some(control_db_path), Default::default())
        .expect("metadata control db");
    manager
}

fn drain_mailbox_sends(requests: &mut UnboundedReceiver<(String, JsValue)>) -> Vec<JsValue> {
    let mut sent = Vec::new();
    while let Ok((method, payload)) = requests.try_recv() {
        if method == "mailbox_send" {
            sent.push(payload);
        }
    }
    sent
}

/// Text and details of each result of `tool_name` in the transcript.
fn tool_results(session_file: &JsString, tool_name: &str) -> (Vec<JsString>, Vec<JsValue>) {
    use pi_agent_core::agent::types::AgentMessage;
    use pi_coding_agent::core::session_manager::KnownSessionEntry;
    let manager = SessionManager::open(session_file, None, None).expect("child session");
    manager
        .get_entries()
        .into_iter()
        .filter_map(|entry| match entry.known().expect("entry").into_owned() {
            KnownSessionEntry::Message(message) => match *message.message {
                AgentMessage::ToolResult(result) if result.tool_name == tool_name => {
                    let text = JsString::join(
                        result.content.iter().filter_map(|block| match block {
                            pi_ai::types::TextOrImageContent::Text(text) => Some(text.text.clone()),
                            pi_ai::types::TextOrImageContent::Image(_) => None,
                        }),
                        "",
                    );
                    Some((text, result.details.unwrap_or(JsValue::Null)))
                }
                _ => None,
            },
            _ => None,
        })
        .unzip()
}
