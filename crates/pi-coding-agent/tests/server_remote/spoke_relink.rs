//! A spoke whose hub link drops and returns, across real daemons and workers.
//! Incident 2026-12-10: the aso link to the hub died mid-run and was relinked by the spoke.

use serde_json::{Value, json};

use super::Model;
use super::ModelRequest;
use super::move_eligibility::{Client, Daemon, Machine, Session, wait_online};
use super::remote_set_model::{CHILD_MARK, PARENT_MARK, is_parent, parent_and_child, spawned_agent_id};

const SPOKE: &str = "spoke-id";

struct LinkedPair {
    model: Model,
    spoke_machine: Machine,
    hub: Daemon,
    spoke: Option<Daemon>,
    /// Kept open so the spoke daemon serves the whole test.
    spoke_client: Client,
    watcher: Client,
    prompt: tokio::task::JoinHandle<Value>,
    hub_machine: Machine,
    parent_id: String,
}

impl LinkedPair {
    /// Hub and spoke daemons with a parent session on the hub that runs a prompt.
    async fn prompting_parent() -> Self {
        Self::start_parent(false).await
    }

    async fn start_parent(managed: bool) -> Self {
        let model = Model::new().await;
        let mut hub_machine = Machine::new("hub-id", model.endpoint, None);
        let parent_cwd = if managed {
            #[cfg(target_os = "linux")]
            hub_machine.enable_managed_parent();
            json!("/home/osso/file-manager")
        } else {
            json!(hub_machine.path("work"))
        };
        let spoke_machine = Machine::new(SPOKE, model.endpoint, Some(&hub_machine));
        let (hub, mut hub_client) = hub_machine.start_daemon().await;
        let (spoke, spoke_client) = spoke_machine.start_daemon().await;
        wait_online(&mut hub_client, SPOKE).await;
        let mut watcher = hub_machine.connect().await;
        watcher.checked("list_machines", json!({})).await;
        let parent = Session::start(&mut hub_client, parent_cwd, false).await;
        let parent_id = parent.id.clone();
        let prompt = tokio::spawn(async move {
            let command = json!({"type":"prompt","message":format!("{PARENT_MARK} delegate")});
            let fields = json!({"sessionId":parent.id,"runtimeInstanceId":parent.runtime,"command":command});
            hub_client.request("session_rpc", fields).await
        });
        Self {
            model,
            spoke_machine,
            hub,
            spoke: Some(spoke),
            spoke_client,
            watcher,
            prompt,
            hub_machine,
            parent_id,
        }
    }

    async fn restart_hub(self) -> Self {
        drop(self.watcher);
        self.hub.stop().await;
        let (hub, mut watcher) = self.hub_machine.start_daemon().await;
        wait_online(&mut watcher, SPOKE).await;
        Self { hub, watcher, ..self }
    }

    async fn resume_parent(&mut self) {
        let attached = self
            .watcher
            .checked("attach_session", json!({"sessionId":self.parent_id,"mode":"control"}))
            .await;
        // The restart can interrupt the last tool call of the parent. The restored session finishes it
        // first and rejects a prompt that may not queue.
        let sent = self
            .watcher
            .checked(
                "session_rpc",
                json!({
                    "sessionId": self.parent_id,
                    "runtimeInstanceId": attached["runtimeInstanceId"],
                    "command": {"type":"prompt","message":"Resume the open question.","streamingBehavior":"followUp"},
                }),
            )
            .await;
        assert_eq!(sent["response"]["success"], true, "{sent}");
    }

    async fn drop_link(&mut self) {
        self.spoke.as_ref().expect("spoke daemon").kill_hub_connectors();
        self.watcher.wait_machine_status(SPOKE, "offline").await;
    }

    /// Stops the spoke daemon as a deploy does, then starts it again on the same state.
    async fn restart_spoke(&mut self) {
        self.stop_spoke().await;
        self.start_spoke().await;
    }

    async fn stop_spoke(&mut self) {
        self.spoke.take().expect("spoke daemon").stop().await;
        self.watcher.wait_machine_status(SPOKE, "offline").await;
    }

    async fn start_spoke(&mut self) {
        let (spoke, spoke_client) = self.spoke_machine.start_daemon().await;
        (self.spoke, self.spoke_client) = (Some(spoke), spoke_client);
    }

    async fn wait_relinked(&mut self) {
        self.watcher.wait_machine_status(SPOKE, "online").await;
    }

    async fn finish(self) {
        let reply = self.prompt.await.expect("prompt task");
        assert_eq!(reply["success"], true, "{reply}");
        drop((self.spoke_client, self.watcher));
        self.spoke.expect("spoke daemon").stop().await;
        self.hub.stop().await;
        self.model.finish().await.unwrap();
    }
}

impl LinkedPair {
    async fn wait_for_child_mail(&self, text: &str) -> bool {
        use pi_coding_agent::core::session_control_db::list_runtime_mailbox_messages;
        let db = self.spoke_machine.path("state/control.sqlite");
        let db = db.to_str().unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if list_runtime_mailbox_messages(db)
                .unwrap()
                .iter()
                .any(|mail| mail.body.contains(text))
            {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    async fn spawn_remote_child(&mut self) -> (ModelRequest, ModelRequest) {
        let spawn = json!({"prompt":format!("{CHILD_MARK} work"), "host":SPOKE, "cwd":self.spoke_machine.path("work")});
        self.model.next().await.respond(None, "spawn_agent", spawn).await;
        parent_and_child(&mut self.model).await
    }

    async fn delete_spoke_child(&mut self) {
        use pi_coding_agent::core::session_control_db::list_active_session_metadata_by_id;
        use pi_coding_agent::core::session_delete::{SessionDeleteResult, delete_session_tree};
        let manifest = self.spoke_machine.path("agent/server-sessions.json");
        let owned: Value = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
        let id = owned[0]["sessionId"].as_str().unwrap();
        let db = self.spoke_machine.path("state/control.sqlite");
        let db = db.to_str().unwrap().into();
        let rows = list_active_session_metadata_by_id(&db, &id.into()).unwrap();
        let attached = self
            .spoke_client
            .checked("attach_session", json!({"sessionId":id,"mode":"observe"}))
            .await;
        self.spoke_client
            .checked(
                "stop_session",
                json!({"sessionId":id,"runtimeInstanceId":attached["runtimeInstanceId"]}),
            )
            .await;
        // The public session directory deliberately hides remote children.
        let deleted = delete_session_tree(&rows[0].session_path, Some(&db)).await;
        assert!(matches!(deleted, SessionDeleteResult::Success { .. }), "{deleted:?}");
    }

    async fn finish_child_and_parent(mut self, child: ModelRequest) {
        let parent = self.finish_child(child).await;
        parent
            .respond(Some("Parent done."), "end_turn", json!({"reason":"done"}))
            .await;
        self.finish().await;
    }

    async fn finish_child(&mut self, child: ModelRequest) -> ModelRequest {
        child
            .respond(Some("Child done."), "end_turn", json!({"reason":"done"}))
            .await;
        let parent = self.model.next().await;
        assert!(is_parent(&parent));
        parent
    }
}

async fn remote_child_receives_mail(managed: bool, tool: &str, key: &str, text: &str) {
    let mut pair = LinkedPair::start_parent(managed).await;
    let (parent, child) = pair.spawn_remote_child().await;
    let id = spawned_agent_id(&parent);
    let text_key = if tool == "steer_agent" { "message" } else { "body" };
    parent.respond(None, tool, json!({(key):id, (text_key):text})).await;
    let parent = pair.model.next().await;
    assert!(is_parent(&parent));
    let result = last_message(&parent);
    parent
        .respond(Some("Parent waiting."), "end_turn", json!({"reason":"wait"}))
        .await;
    assert!(
        pair.wait_for_child_mail(text).await,
        "No mail for the remote child; {tool} returned {result}"
    );
    assert!(
        result.contains("for relay") && result.contains(SPOKE),
        "{tool}: {result}"
    );
    child.respond(None, "list_agents", json!({})).await;
    let child = pair.model.next().await;
    assert!(!is_parent(&child));
    assert!(
        child.body["messages"].to_string().contains(text),
        "{tool}: {}",
        child.body["messages"]
    );
    pair.finish_child_and_parent(child).await;
}

#[tokio::test]
async fn steer_agent_reaches_a_remote_child_by_agent_id() {
    remote_child_receives_mail(false, "steer_agent", "agentId", "STEER-THE-REMOTE-CHILD").await;
}

#[tokio::test]
async fn send_agent_message_reaches_a_remote_child_by_agent_id() {
    remote_child_receives_mail(false, "send_agent_message", "toAgentId", "MAIL-THE-REMOTE-CHILD").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn managed_parent_steers_its_remote_child_by_agent_id() {
    remote_child_receives_mail(true, "steer_agent", "agentId", "MANAGED-STEERING").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn managed_parent_mails_its_remote_child_by_agent_id() {
    remote_child_receives_mail(true, "send_agent_message", "toAgentId", "MANAGED-MAIL").await;
}

#[tokio::test]
async fn agent_id_mail_and_steering_reject_a_deleted_remote_session() {
    let mut pair = LinkedPair::prompting_parent().await;
    let (mut parent, child) = pair.spawn_remote_child().await;
    let id = spawned_agent_id(&parent);
    pair.delete_spoke_child().await;
    drop(child);

    let mut results = Vec::new();
    for (tool, params) in [
        ("steer_agent", json!({"agentId":id,"message":"steer deleted child"})),
        (
            "send_agent_message",
            json!({"toAgentId":id,"body":"mail deleted child"}),
        ),
    ] {
        parent.respond(None, tool, params).await;
        parent = pair.model.next().await;
        assert!(is_parent(&parent));
        results.push(last_message(&parent));
    }
    assert!(
        results.iter().all(|text| text.contains("unknown_session")),
        "{results:?}"
    );
    parent
        .respond(Some("The child is gone."), "end_turn", json!({"reason":"done"}))
        .await;
    pair.finish().await;
}

const ASK_TEXT: &str = "Which remote fixture value should I use?";
const ANSWER_TEXT: &str = "USE-REMOTE-ANSWER-42";
const REQUEST_ID: &str = "call-fixture";

async fn open_blocking_question(pair: &mut LinkedPair) -> (String, ModelRequest) {
    let (parent, child) = pair.spawn_remote_child().await;
    let id = spawned_agent_id(&parent);
    parent
        .respond(Some("Waiting for child."), "end_turn", json!({"reason":"wait"}))
        .await;
    child
        .respond(
            None,
            "ask_questions",
            json!({"blocking":true,"questions":[{"question":ASK_TEXT}]}),
        )
        .await;
    let result = tokio::time::timeout(std::time::Duration::from_secs(8), pair.model.next()).await;
    let user_questions = pair.spoke_client.checked("list_questions", json!({})).await;
    assert_eq!(
        user_questions["questions"],
        json!([]),
        "The remote child asked the spoke's user inbox: {user_questions}"
    );
    let parent = result.expect("Remote question did not reach the parent");
    assert!(is_parent(&parent), "{}", last_message(&parent));
    assert_parent_question_once(&parent, &id);
    (id, parent)
}

fn assert_parent_question_once(parent: &ModelRequest, id: &str) {
    let messages = parent.body["messages"].to_string();
    let marker = format!("Child agent {id} asks (requestId: {REQUEST_ID})");
    assert_eq!(
        messages.matches(&marker).count(),
        1,
        "Parent did not see exactly one question"
    );
    assert!(messages.contains(ASK_TEXT));
}

async fn answer_child(parent: ModelRequest, id: &str) {
    parent
        .respond(
            None,
            "answer_question",
            json!({"agentId":id,"requestId":REQUEST_ID,"answers":{(ASK_TEXT):ANSWER_TEXT}}),
        )
        .await;
}

fn assert_child_answer(child: &ModelRequest) {
    assert!(!is_parent(child));
    let messages = child.body["messages"].as_array().unwrap();
    assert!(
        messages.iter().any(|message| {
            message["role"] == "tool"
                && message["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(ANSWER_TEXT))
        }),
        "Remote answer did not return as a tool result: {}",
        last_message(child)
    );
}

#[tokio::test]
async fn a_remote_child_gets_its_blocking_answer_and_queued_steering() {
    let mut pair = LinkedPair::prompting_parent().await;
    let (id, parent) = open_blocking_question(&mut pair).await;
    let steer = "STEER-WHILE-AWAITING-ANSWER";
    parent
        .respond(None, "steer_agent", json!({"agentId":id,"message":steer}))
        .await;
    let parent = pair.model.next().await;
    assert!(is_parent(&parent));
    assert!(last_message(&parent).contains("for relay"));
    assert!(
        pair.wait_for_child_mail(steer).await,
        "Steering did not reach the blocked child"
    );
    answer_child(parent, &id).await;
    let (parent, child) = parent_and_child(&mut pair.model).await;
    assert!(
        last_message(&parent).contains("Queued answer"),
        "{}",
        last_message(&parent)
    );
    assert_child_answer(&child);
    assert!(child.body["messages"].to_string().contains(steer));
    parent
        .respond(Some("Answer sent."), "end_turn", json!({"reason":"wait"}))
        .await;
    pair.finish_child_and_parent(child).await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn managed_parent_answers_its_remote_child_after_a_spoke_restart() {
    blocking_answer_after_a_spoke_restart(true).await;
}

#[tokio::test]
async fn a_remote_child_gets_its_blocking_answer_after_a_spoke_restart() {
    blocking_answer_after_a_spoke_restart(false).await;
}

async fn blocking_answer_after_a_spoke_restart(managed: bool) {
    let mut pair = LinkedPair::start_parent(managed).await;
    let (id, parent) = open_blocking_question(&mut pair).await;
    pair.stop_spoke().await;
    answer_child(parent, &id).await;
    let parent = pair.model.next().await;
    assert!(is_parent(&parent));
    assert!(
        last_message(&parent).contains("Queued answer"),
        "{}",
        last_message(&parent)
    );
    parent
        .respond(
            Some("Answer queued while the spoke is down."),
            "end_turn",
            json!({"reason":"wait"}),
        )
        .await;
    pair.start_spoke().await;
    pair.wait_relinked().await;
    let child = pair.model.next().await;
    assert_child_answer(&child);
    let parent = pair.finish_child(child).await;
    assert_parent_question_once(&parent, &id);
    parent
        .respond(Some("Parent done."), "end_turn", json!({"reason":"done"}))
        .await;
    pair.finish().await;
}

#[tokio::test]
async fn parent_daemon_restart_reattaches_a_child_with_an_open_question() {
    let mut pair = LinkedPair::prompting_parent().await;
    let (id, parent) = open_blocking_question(&mut pair).await;
    parent
        .respond(Some("I saw the question."), "end_turn", json!({"reason":"wait"}))
        .await;

    let mut pair = pair.restart_hub().await;
    pair.resume_parent().await;
    let parent = pair.model.next().await;
    assert!(is_parent(&parent));
    assert!(parent.body["messages"].to_string().contains(ASK_TEXT));
    answer_child(parent, &id).await;
    let (parent, child) = parent_and_child(&mut pair.model).await;
    let messages = parent.body["messages"].to_string();
    assert!(messages.contains("Queued answer"), "{messages}");
    assert_child_answer(&child);
    answer_child(parent, &id).await;
    let parent = pair.model.next().await;
    assert!(is_parent(&parent));
    assert!(last_message(&parent).contains("unknown or already answered"));
    parent
        .respond(Some("Answer queued."), "end_turn", json!({"reason":"wait"}))
        .await;
    let parent = tokio::time::timeout(std::time::Duration::from_secs(8), pair.finish_child(child))
        .await
        .expect("The restarted parent did not reattach the remote child and see its completion");
    assert_parent_question_once(&parent, &id);
    parent
        .respond(Some("Done."), "end_turn", json!({"reason":"done"}))
        .await;
    pair.finish().await;
}

#[tokio::test]
async fn a_remote_child_can_list_its_nonblocking_question_until_the_answer_arrives() {
    let mut pair = LinkedPair::prompting_parent().await;
    let (parent, child) = pair.spawn_remote_child().await;
    let id = spawned_agent_id(&parent);
    parent
        .respond(Some("Waiting for child."), "end_turn", json!({"reason":"wait"}))
        .await;
    child
        .respond(
            None,
            "ask_questions",
            json!({"blocking":false,"questions":[{"question":ASK_TEXT}]}),
        )
        .await;
    let (parent, child) = parent_and_child(&mut pair.model).await;
    assert_parent_question_once(&parent, &id);
    assert!(last_message(&child).contains("queued for relay to parent"));
    child.respond(None, "manage_questions", json!({"action":"list"})).await;
    let child = pair.model.next().await;
    assert!(last_message(&child).contains(ASK_TEXT) && last_message(&child).contains(REQUEST_ID));
    child
        .respond(
            None,
            "manage_questions",
            json!({"action":"withdraw","requestId":REQUEST_ID}),
        )
        .await;
    let child = pair.model.next().await;
    assert!(last_message(&child).contains("Cannot withdraw a question sent to a remote parent"));

    answer_child(parent, &id).await;
    let parent = pair.model.next().await;
    assert!(is_parent(&parent) && last_message(&parent).contains("Queued answer"));
    parent
        .respond(Some("Answer sent."), "end_turn", json!({"reason":"wait"}))
        .await;
    assert!(
        pair.wait_for_child_mail(ANSWER_TEXT).await,
        "Answer did not reach the child inbox"
    );
    child.respond(None, "manage_questions", json!({"action":"list"})).await;
    let child = pair.model.next().await;
    let messages = child.body["messages"].as_array().unwrap();
    assert!(
        messages
            .iter()
            .any(|message| message["role"] == "tool" && message["content"] == "No open questions.")
    );
    assert!(
        messages
            .iter()
            .any(|message| message["role"] == "user" && message["content"].to_string().contains(ANSWER_TEXT))
    );
    pair.finish_child_and_parent(child).await;
}

fn last_message(request: &ModelRequest) -> String {
    request.body["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .expect("the request has messages")
        .to_string()
}

/// The cached tool worker kept running on the spoke, but the relinked spoke forgot the hub's
/// attachment: calls failed with `session_rpc failed: not_attached` until the parent restarted.
#[tokio::test]
async fn a_remote_tool_call_after_the_spoke_relinks_reattaches_its_cached_worker() {
    let mut pair = LinkedPair::prompting_parent().await;
    let work = pair.spoke_machine.path("work");
    let bash = |text: &str| json!({"command":format!("echo {text}"), "host":SPOKE, "cwd":work});
    pair.model.next().await.respond(None, "bash", bash("first-run")).await;
    let second = pair.model.next().await;
    assert!(last_message(&second).contains("first-run"), "{}", last_message(&second));

    pair.drop_link().await;
    pair.wait_relinked().await;
    second.respond(None, "bash", bash("second-run")).await;
    let third = pair.model.next().await;
    let result = last_message(&third);
    assert!(
        result.contains("second-run"),
        "the cached worker ran the call: {result}"
    );
    third
        .respond(Some("Both commands ran."), "end_turn", json!({"reason":"done"}))
        .await;
    pair.finish().await;
}

/// The restarted spoke has no tool worker for the cached session: a later call failed with
/// "Pi server control is off" until the caller restarted (File Manager, 2026-12-22).
#[tokio::test]
async fn a_remote_tool_call_after_a_spoke_restart_runs_once_on_a_new_worker() {
    let mut pair = LinkedPair::prompting_parent().await;
    let work = pair.spoke_machine.path("work");
    let bash = |text: &str| json!({"command":format!("echo {text} | tee -a runs.txt"), "host":SPOKE, "cwd":work});
    pair.model.next().await.respond(None, "bash", bash("first-run")).await;
    let second = pair.model.next().await;
    assert!(last_message(&second).contains("first-run"), "{}", last_message(&second));

    pair.restart_spoke().await;
    pair.wait_relinked().await;
    second.respond(None, "bash", bash("second-run")).await;
    let third = pair.model.next().await;
    let result = last_message(&third);
    assert!(result.contains("second-run"), "{result}");
    assert_eq!(
        std::fs::read_to_string(work.join("runs.txt")).unwrap(),
        "first-run\nsecond-run\n"
    );
    third
        .respond(Some("Both commands ran."), "end_turn", json!({"reason":"done"}))
        .await;
    pair.finish().await;
}

/// The child's `agent_settled` went out while the hub had no attachment on the spoke, so the
/// parent showed the finished child as running forever.
#[tokio::test]
async fn a_remote_child_that_settles_while_its_spoke_is_unlinked_still_reports_its_reply() {
    let mut pair = LinkedPair::prompting_parent().await;
    let spawn = json!({"prompt":format!("{CHILD_MARK} work"), "host":SPOKE, "cwd":pair.spoke_machine.path("work")});
    pair.model.next().await.respond(None, "spawn_agent", spawn).await;
    let (after_spawn, child) = parent_and_child(&mut pair.model).await;
    after_spawn
        .respond(Some("The child is working."), "end_turn", json!({"reason":"waiting"}))
        .await;

    pair.drop_link().await;
    child
        .respond(Some("CHILD-REPLY-42"), "end_turn", json!({"reason":"done"}))
        .await;
    pair.wait_relinked().await;
    let woken = pair.model.next().await;
    assert!(is_parent(&woken), "only the parent asks again: {}", woken.body);
    assert!(
        woken.body["messages"].to_string().contains("CHILD-REPLY-42"),
        "the parent receives the child's reply: {}",
        woken.body["messages"]
    );
    woken
        .respond(Some("The child finished."), "end_turn", json!({"reason":"done"}))
        .await;
    pair.finish().await;
}

/// Failure to read the parent's grant directory must not leave a completed child in the
/// spoke's restart manifest. Only the spoke owns the worker and its restore record.
#[tokio::test]
async fn a_completed_child_stops_even_when_local_grant_cleanup_fails() {
    let mut pair = LinkedPair::prompting_parent().await;
    let spawn = json!({"prompt":format!("{CHILD_MARK} work"), "host":SPOKE, "cwd":pair.spoke_machine.path("work")});
    pair.model.next().await.respond(None, "spawn_agent", spawn).await;
    let (after_spawn, child) = parent_and_child(&mut pair.model).await;
    after_spawn
        .respond(Some("The child is working."), "end_turn", json!({"reason":"waiting"}))
        .await;
    let manifest = pair.spoke_machine.path("agent/server-sessions.json");
    let records = || serde_json::from_slice::<Vec<Value>>(&std::fs::read(&manifest).unwrap()).unwrap();
    let running = records();
    assert_eq!(running.len(), 1);
    let id = running[0]["sessionId"].as_str().unwrap();
    std::fs::write(pair.hub_machine.path("agent/remote-grants-issued"), "not a directory").unwrap();
    child
        .respond(Some("CHILD-DONE"), "end_turn", json!({"reason":"done"}))
        .await;
    let woken = pair.model.next().await;
    assert!(is_parent(&woken) && woken.body["messages"].to_string().contains("CHILD-DONE"));
    woken
        .respond(Some("The child finished."), "end_turn", json!({"reason":"done"}))
        .await;

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !records().is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "completed child {id} still scheduled for restore"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let attach = pair
        .spoke_client
        .request("attach_session", json!({"sessionId":id, "mode":"observe"}))
        .await;
    assert_eq!(attach["error"]["code"], "not_running", "{attach}");
    pair.finish().await;
}

/// Incident 2026-12-09: a deploy restarted aso's daemon while two `host=aso` children ran; the
/// parent failed them with "Connection to pi server hub closed" and their workers never returned.
#[tokio::test]
async fn a_remote_child_survives_a_restart_of_its_spoke_daemon() {
    let mut pair = LinkedPair::prompting_parent().await;
    let spawn = json!({"prompt":format!("{CHILD_MARK} work"), "host":SPOKE, "cwd":pair.spoke_machine.path("work")});
    pair.model.next().await.respond(None, "spawn_agent", spawn).await;
    let (after_spawn, interrupted) = parent_and_child(&mut pair.model).await;
    after_spawn
        .respond(Some("The child is working."), "end_turn", json!({"reason":"waiting"}))
        .await;

    pair.restart_spoke().await;
    drop(interrupted);
    pair.wait_relinked().await;
    let resumed = pair.model.next().await;
    assert!(
        !is_parent(&resumed),
        "the restored child resumes its turn: {}",
        resumed.body
    );
    resumed
        .respond(Some("CHILD-REPLY-77"), "end_turn", json!({"reason":"done"}))
        .await;
    let woken = pair.model.next().await;
    assert!(is_parent(&woken), "only the parent asks again: {}", woken.body);
    assert!(
        woken.body["messages"].to_string().contains("CHILD-REPLY-77"),
        "the parent receives the child's reply: {}",
        woken.body["messages"]
    );
    woken
        .respond(Some("The child finished."), "end_turn", json!({"reason":"done"}))
        .await;
    pair.finish().await;
}

/// Incident 2026-12-10 11:53–12:37: the aso link's connection died without a reset, so both
/// daemons kept reading a silent link for 44 minutes and aso stayed unreachable.
#[tokio::test]
async fn a_silent_hub_link_is_closed_and_relinked() {
    let model = Model::new().await;
    let hub_machine = Machine::new("hub-id", model.endpoint, None);
    let spoke_machine = Machine::new(SPOKE, model.endpoint, Some(&hub_machine));
    let (hub, mut hub_client) = hub_machine.start_daemon().await;
    let (spoke, spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut hub_client, SPOKE).await;
    let mut watcher = hub_machine.connect().await;
    watcher.checked("list_machines", json!({})).await;

    let frozen = spoke.freeze_hub_connectors();
    assert!(!frozen.is_empty(), "the spoke daemon runs no hub connector");
    let mut directory_client = hub_machine.connect().await;
    let cwd = spoke_machine.path("work");
    let (start, directory, ()) = tokio::join!(
        hub_client.request("start_session", json!({"hostId":SPOKE,"cwd":cwd})),
        directory_client.request("list_directory", json!({"hostId":SPOKE,"path":cwd})),
        watcher.wait_machine_status(SPOKE, "offline"),
    );
    for response in [start, directory] {
        assert_eq!(response["error"]["code"], "machine_offline", "{response}");
        assert_eq!(response["error"]["message"], format!("Machine {SPOKE} disconnected"));
    }
    drop(directory_client);
    watcher.wait_machine_status(SPOKE, "online").await;
    let replaced = spoke.hub_connectors();
    assert!(
        replaced.iter().all(|pid| !frozen.contains(pid)),
        "the frozen connector was replaced: frozen {frozen:?}, now {replaced:?}"
    );
    let started = hub_client
        .checked(
            "start_session",
            json!({"hostId":SPOKE, "cwd":spoke_machine.path("work")}),
        )
        .await;
    assert!(started["session"]["sessionId"].is_string(), "{started}");

    drop((hub_client, spoke_client, watcher));
    spoke.stop().await;
    hub.stop().await;
    model.finish().await.unwrap();
}
