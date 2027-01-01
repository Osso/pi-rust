//! Nonblocking questions survive the daemon restart a deploy performs.

use super::rpc_control::attach_restored_session;
use super::*;
use pi_coding_agent::core::session_control_db::{
    SupervisorRequestKind, claim_next_supervisor_request, complete_supervisor_request,
};
use pi_coding_agent::supervisor::request_evaluation::reply_to_finished_supervisor_request;
use serde_json::{Value, json};
use std::io::Write;

const QUESTION: &str = "Survives a deploy?";
const TRIGGER: &str = "Daily trigger.";
const ESCALATED_REQUEST: &str = "escalated-question";

/// Polls `list_questions` until `toolCallId`'s question is listed as pending.
async fn wait_for_listed_question(
    client: &mut tokio::io::BufReader<UnixStream>,
    tool_call_id: &str,
) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let list = daemon_data(daemon_request(client, json!({"id":"list","type":"list_questions"})).await);
            if let Some(question) = list["questions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|question| question["toolCallId"] == tool_call_id)
            {
                break question.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the queued question is listed")
}

async fn restart_daemon(
    fixture: &RealDaemonFixture,
    server: &mut tokio::process::Child,
    session: &serde_json::Value,
) -> (
    tokio::process::Child,
    tokio::io::BufReader<UnixStream>,
    serde_json::Value,
) {
    fixture.stop(server).await;
    let (server, mut client) = fixture.start().await;
    let restored = attach_restored_session(&mut client, session).await;
    worker_rpc(&mut client, &restored, json!({"type":"get_state"})).await;
    (server, client, restored)
}

#[tokio::test]
async fn queued_question_is_listed_and_answerable_after_daemon_restart() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    queue_question_before_restart(&mut client, &session, &provider, "deploy-question").await;

    let (mut server, mut client, restored) = restart_daemon(&fixture, &mut server, &session).await;
    let question = wait_for_listed_question(&mut client, "deploy-question").await;
    assert_eq!(question["sessionId"], session["sessionId"]);
    assert_eq!(question["state"], "pending");
    let answer =
        json!({"id":"answer","type":"answer_question","questionId":question["questionId"],"answers":{QUESTION:"Yes"}});
    assert_eq!(
        daemon_data(daemon_request(&mut client, answer).await)["delivery"],
        "accepted"
    );
    let (request, context) = provider.request().await;
    assert!(
        context
            .to_string()
            .contains("User answered questions (request deploy-question)"),
        "{context}"
    );
    reply_with_tool(
        request,
        "answered",
        "end_turn",
        json!({"reason":"answered"}),
        Some("Answered."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_questions"})).await);
    assert_eq!(list["questions"], json!([]));

    drop(client);
    let (mut server, mut client, _) = restart_daemon(&fixture, &mut server, &restored).await;
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_questions"})).await);
    assert_eq!(list["questions"], json!([]), "an answered question is not asked again");
    drop(client);
    fixture.stop(&mut server).await;
}

/// Starts a turn that waits in a tool, then queues the trigger for the end of the turn.
async fn queue_trigger_during_tool(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    provider: &MockProvider,
) {
    let prompt = json!({"type":"prompt","message":"Ask one question."});
    daemon_rpc(client, session, prompt).await;
    let (request, _) = provider.request().await;
    let arguments = json!({"blocking":true,"questions":[{"question":QUESTION}]});
    reply_with_tool(request, "open-tool", "ask_questions", arguments, None).await;
    wait_for_listed_question(client, "open-tool").await;
    let trigger =
        json!({"id":"trigger","type":"send_session_message","sessionId":session["sessionId"],"message":TRIGGER});
    daemon_data(daemon_request(client, trigger).await);
}

/// Incident 2026-12-31: eight alerts of a relay waited up to two hours for the end of a long turn.
#[tokio::test]
async fn an_automatic_message_reaches_the_model_inside_the_running_turn() {
    const ALERT: &str = "Alert 875: disk full.";
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    queue_trigger_during_tool(&mut client, &session, &provider).await;
    let alert = json!({
        "id":"alert","type":"send_session_message","sessionId":session["sessionId"],"message":ALERT,"automatic":true
    });
    daemon_data(daemon_request(&mut client, alert).await);

    let question = wait_for_listed_question(&mut client, "open-tool").await;
    let answer =
        json!({"id":"answer","type":"answer_question","questionId":question["questionId"],"answers":{QUESTION:"Yes"}});
    daemon_data(daemon_request(&mut client, answer).await);
    let (_request, context) = provider.request().await;
    let context = context.to_string();
    assert_eq!(context.matches(ALERT).count(), 1);
    assert_eq!(
        context.matches(TRIGGER).count(),
        0,
        "other messages wait for the end of the turn"
    );
    drop(client);
    fixture.stop(&mut server).await;
}

/// Incident 2026-12-30: a daily trigger was accepted while a tool ran, then a deploy restarted
/// the server and the message was gone.
#[tokio::test]
async fn accepted_messages_reach_the_model_after_a_daemon_restart() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    queue_trigger_during_tool(&mut client, &session, &provider).await;

    let attach = json!({"id":"queue","type":"attach_session","sessionId":session["sessionId"],"mode":"control"});
    let before = daemon_data(daemon_request(&mut client, attach.clone()).await);
    let queue = &before["snapshot"]["queueUpdate"];
    assert_eq!(queue["followUp"], json!([TRIGGER]));
    assert!(queue["followUpSentAtMs"][0].as_i64().unwrap() > 0);
    assert_eq!(queue["steeringSentAtMs"], json!([]));
    let (mut server, mut client, _) = restart_daemon(&fixture, &mut server, &session).await;
    let after = daemon_data(daemon_request(&mut client, attach).await);
    assert_eq!(&after["snapshot"]["queueUpdate"], queue);
    let question = wait_for_listed_question(&mut client, "open-tool").await;
    let answer =
        json!({"id":"answer","type":"answer_question","questionId":question["questionId"],"answers":{QUESTION:"Yes"}});
    daemon_data(daemon_request(&mut client, answer).await);
    let (request, context) = provider.request().await;
    assert_eq!(context.to_string().matches(TRIGGER).count(), 0);
    let reason = json!({"reason":"done"});
    reply_with_tool(request, "done", "end_turn", reason, Some("Done.")).await;
    let (_request, context) = provider.request().await;
    assert_eq!(context.to_string().matches(TRIGGER).count(), 1);
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn an_aborted_turn_and_its_queue_stay_stopped_after_a_daemon_restart() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    queue_trigger_during_tool(&mut client, &session, &provider).await;
    daemon_rpc(&mut client, &session, json!({"type":"abort"})).await;

    let (mut server, mut client, restored) = restart_daemon(&fixture, &mut server, &session).await;
    let state = worker_rpc(&mut client, &restored, json!({"type":"get_state"})).await;
    assert_eq!(state["pendingMessageCount"], 0, "{state}");
    assert_eq!(state["isStreaming"], false, "{state}");
    worker_rpc(&mut client, &restored, json!({"type":"prompt","message":"Next."})).await;
    let (_request, context) = provider.request().await;
    let context = context.to_string();
    assert!(context.contains("Next."));
    assert_eq!(context.matches(TRIGGER).count(), 0);
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn a_blocking_question_keeps_waiting_for_its_answer_after_daemon_restart() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    daemon_rpc(
        &mut client,
        &session,
        json!({"type":"prompt","message":"Ask one question."}),
    )
    .await;
    let (request, _) = provider.request().await;
    let arguments = json!({"blocking":true,"questions":[{"question":QUESTION}]});
    reply_with_tool(request, "blocking-question", "ask_questions", arguments, None).await;
    wait_for_listed_question(&mut client, "blocking-question").await;

    let (mut server, mut client, _) = restart_daemon(&fixture, &mut server, &session).await;
    let question = wait_for_listed_question(&mut client, "blocking-question").await;
    assert_eq!(question["state"], "pending");
    let answer =
        json!({"id":"answer","type":"answer_question","questionId":question["questionId"],"answers":{QUESTION:"Yes"}});
    assert_eq!(
        daemon_data(daemon_request(&mut client, answer).await)["delivery"],
        "accepted"
    );
    let (request, context) = provider.request().await;
    let messages = context["messages"].as_array().expect("model messages");
    let results = messages
        .iter()
        .map(ToString::to_string)
        .filter(|message| message.contains("blocking-question") && message.contains("Yes"))
        .count();
    assert_eq!(results, 1, "the model gets the answer once: {context}");
    assert!(
        !context.to_string().contains("Interrupted by a Pi restart"),
        "{context}"
    );
    reply_with_tool(
        request,
        "answered",
        "end_turn",
        json!({"reason":"answered"}),
        Some("Answered."),
    )
    .await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_questions"})).await);
    assert_eq!(list["questions"], json!([]));
    drop(client);
    fixture.stop(&mut server).await;
}

/// Polls `list_questions` until the only listed question is the session's own escalated dialog for `toolCallId`.
async fn wait_for_only_escalated_dialog(client: &mut tokio::io::BufReader<UnixStream>, tool_call_id: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let list = daemon_data(daemon_request(client, json!({"id":"list","type":"list_questions"})).await);
            if let [question] = list["questions"].as_array().unwrap().as_slice()
                && question["toolCallId"] == tool_call_id
                && question["review"] == "escalated"
                && question["questionId"] != "a1"
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the escalated question is the only listed question")
}

fn stored_question_statuses(fixture: &RealDaemonFixture) -> Vec<String> {
    let db = rusqlite::Connection::open(fixture.db().to_utf8().unwrap()).unwrap();
    let mut statement = db
        .prepare("SELECT status FROM supervisor_requests WHERE kind = 'question' ORDER BY id")
        .unwrap();
    let rows = statement.query_map([], |row| row.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

// An escalation can be consumed before list_questions returns, so count inserts, not live rows.
fn record_escalation_enqueues(fixture: &RealDaemonFixture) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(fixture.db().to_utf8().unwrap()).unwrap();
    db.execute_batch(
        "CREATE TABLE escalation_enqueues (message_id TEXT NOT NULL);
         CREATE TRIGGER record_escalation_enqueue AFTER INSERT ON multi_agent_mailbox_messages
         WHEN NEW.session_path = 'supervisor-mail' AND NEW.message_id LIKE 'supervisor_response:%:escalate'
         BEGIN INSERT INTO escalation_enqueues VALUES (NEW.message_id); END;",
    )
    .unwrap();
    db
}

fn count_escalation_enqueues(db: &rusqlite::Connection) -> i64 {
    db.query_row("SELECT count(*) FROM escalation_enqueues", [], |row| row.get(0))
        .unwrap()
}

async fn queue_supervisor_question(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &Value,
    provider: &MockProvider,
) {
    worker_rpc(client, session, json!({"type":"prompt","message":"Queue a question."})).await;
    reply_with_queued_question(provider, ESCALATED_REQUEST, QUESTION).await;
    end_question_turn(provider, "queued").await;
    daemon_event(client, |frame| frame["event"]["type"] == "agent_settled").await;
    assert_eq!(stored_question_statuses(fixture), ["pending"]);
}

fn answer_stored_escalation(fixture: &RealDaemonFixture) {
    let answers = pi_js_compat::js_json::JsObject::from([(QUESTION.into(), json!("Yes").into())]);
    let supervisor = "fixture-supervisor".into();
    let answered =
        pi_coding_agent::core::question_answers::answer_question_as_user(&fixture.db(), &supervisor, 1, &answers, &[]);
    assert!(answered.unwrap().is_some());
}

async fn assert_answer_reaches_model(provider: &MockProvider, client: &mut tokio::io::BufReader<UnixStream>) -> Value {
    let (request, context) = provider.request().await;
    assert_eq!(context.to_string().matches("Yes").count(), 1, "{context}");
    let end = json!({"reason":"answered"});
    reply_with_tool(request, "answered", "end_turn", end, Some("Answered.")).await;
    daemon_event(client, |frame| frame["event"]["type"] == "agent_settled").await;
    let list = daemon_data(daemon_request(client, json!({"id":"list","type":"list_questions"})).await);
    assert_eq!(list["questions"], json!([]));
    context
}

#[tokio::test]
async fn an_escalated_question_keeps_one_stored_entry_across_restarts() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    super::questions::configure_supervisor_fixture(&fixture, "local");
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    queue_supervisor_question(&fixture, &mut client, &session, &provider).await;
    let enqueues = record_escalation_enqueues(&fixture);
    super::questions::escalate_next_question(&fixture);
    wait_for_only_escalated_dialog(&mut client, ESCALATED_REQUEST).await;
    assert_eq!(count_escalation_enqueues(&enqueues), 1, "the original escalation");

    let (mut server, mut client, restored) = restart_daemon(&fixture, &mut server, &session).await;
    wait_for_only_escalated_dialog(&mut client, ESCALATED_REQUEST).await;
    drop(client);
    let (mut server, mut client, _) = restart_daemon(&fixture, &mut server, &restored).await;
    wait_for_only_escalated_dialog(&mut client, ESCALATED_REQUEST).await;
    assert_eq!(stored_question_statuses(&fixture), ["escalated"]);
    assert_eq!(
        count_escalation_enqueues(&enqueues),
        1,
        "restart must not enqueue an escalation"
    );

    // The user answers the stored entry while the session is down.
    drop(client);
    fixture.stop(&mut server).await;
    answer_stored_escalation(&fixture);
    let (mut server, mut client) = fixture.start().await;
    attach_restored_session(&mut client, &restored).await;
    assert_answer_reaches_model(&provider, &mut client).await;
    assert_eq!(stored_question_statuses(&fixture), ["completed"]);
    let late = json!({"id":"late","type":"answer_question","questionId":"a1","answers":{QUESTION:"No"}});
    assert_eq!(
        daemon_request(&mut client, late).await["error"]["code"],
        "already_resolved"
    );
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn a_restored_escalated_question_receives_waiting_mail_and_a_later_answer() {
    use pi_coding_agent::core::session_control_db::list_runtime_mailbox_messages;

    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    super::questions::configure_supervisor_fixture(&fixture, "local");
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    queue_supervisor_question(&fixture, &mut client, &session, &provider).await;
    let enqueues = record_escalation_enqueues(&fixture);
    let (mut server, client, restored) = restart_daemon(&fixture, &mut server, &session).await;
    assert_eq!(stored_question_statuses(&fixture), ["pending"]);
    drop(client);
    fixture.stop(&mut server).await;
    super::questions::escalate_next_question(&fixture);
    let original_mail = list_runtime_mailbox_messages(fixture.db()).unwrap();
    let [escalation] = original_mail.as_slice() else {
        panic!("expected original escalation mail: {original_mail:?}");
    };
    assert!(escalation.store_ref.message_id.ends_with(":escalate"));

    let (mut server, mut client) = fixture.start().await;
    attach_restored_session(&mut client, &restored).await;
    wait_for_only_escalated_dialog(&mut client, ESCALATED_REQUEST).await;
    assert!(list_runtime_mailbox_messages(fixture.db()).unwrap().is_empty());
    assert_eq!(count_escalation_enqueues(&enqueues), 1);

    answer_stored_escalation(&fixture);
    let context = assert_answer_reaches_model(&provider, &mut client).await;
    assert!(
        context
            .to_string()
            .contains(&format!("User answered questions (request {ESCALATED_REQUEST})")),
        "{context}"
    );
    fixture.stop(&mut server).await;
}

/// Replies to the next model request with one `manage_questions` call and returns the tool result text.
async fn manage_questions(provider: &MockProvider, call_id: &str, arguments: serde_json::Value) -> String {
    let (request, _) = provider.request().await;
    reply_with_tool(request, call_id, "manage_questions", arguments, None).await;
    let (request, context) = provider.request().await;
    reply_with_tool(
        request,
        &format!("{call_id}-end"),
        "end_turn",
        json!({"reason":"done"}),
        Some("Done."),
    )
    .await;
    let messages = context["messages"].as_array().expect("model messages");
    messages
        .iter()
        .rfind(|message| message["tool_call_id"] == call_id)
        .unwrap_or_else(|| panic!("no result for {call_id}: {context}"))["content"]
        .to_string()
}

async fn reply_with_queued_question(provider: &MockProvider, request_id: &str, question: &str) {
    let (request, _) = provider.request().await;
    let arguments = json!({"blocking":false,"questions":[{"question":question}]});
    reply_with_tool(request, request_id, "ask_questions", arguments, None).await;
}

async fn end_question_turn(provider: &MockProvider, call_id: &str) {
    let (request, _) = provider.request().await;
    reply_with_tool(request, call_id, "end_turn", json!({"reason":"done"}), Some("Done.")).await;
}

async fn queue_question_before_restart(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &Value,
    provider: &MockProvider,
    request_id: &str,
) {
    worker_rpc(client, session, json!({"type":"prompt","message":"Queue a question."})).await;
    reply_with_queued_question(provider, request_id, QUESTION).await;
    end_question_turn(provider, "queued").await;
    daemon_event(client, |frame| frame["event"]["type"] == "agent_settled").await;
    wait_for_listed_question(client, request_id).await;
}

#[tokio::test]
async fn a_withdrawn_question_leaves_the_user_view_and_stays_closed_after_restart() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    queue_question_before_restart(&mut client, &session, &provider, "obsolete-question").await;

    let (mut server, mut client, restored) = restart_daemon(&fixture, &mut server, &session).await;
    let question = wait_for_listed_question(&mut client, "obsolete-question").await;
    worker_rpc(
        &mut client,
        &restored,
        json!({"type":"prompt","message":"List your questions."}),
    )
    .await;
    let listed = manage_questions(&provider, "list-call", json!({"action":"list"})).await;
    assert!(
        listed.contains("obsolete-question") && listed.contains(QUESTION),
        "{listed}"
    );
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;

    worker_rpc(
        &mut client,
        &restored,
        json!({"type":"prompt","message":"Withdraw it."}),
    )
    .await;
    let arguments = json!({"action":"withdraw","requestId":"obsolete-question"});
    let withdrawn = manage_questions(&provider, "withdraw-call", arguments).await;
    assert!(
        withdrawn.contains("Withdrew question request obsolete-question"),
        "{withdrawn}"
    );
    daemon_event(&mut client, |frame| {
        frame["type"] == "question_updated"
            && frame["question"]["toolCallId"] == "obsolete-question"
            && frame["question"]["state"] == "cancelled"
    })
    .await;
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_questions"})).await);
    assert_eq!(list["questions"], json!([]));
    let late =
        json!({"id":"late","type":"answer_question","questionId":question["questionId"],"answers":{QUESTION:"Yes"}});
    assert_eq!(daemon_request(&mut client, late).await["error"]["code"], "not_found");
    let dialog_id = question["questionId"].as_str().unwrap().rsplit(':').next().unwrap();
    let late = json!({"type":"extension_ui_response","id":dialog_id,"answers":{QUESTION:"Yes"}});
    let refused = daemon_rpc(&mut client, &restored, late).await["response"].clone();
    assert_eq!(refused["success"], false, "{refused}");
    assert_eq!(refused["id"], dialog_id);
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("withdrawn or answered elsewhere"),
        "{refused}"
    );

    drop(client);
    let (mut server, mut client, _) = restart_daemon(&fixture, &mut server, &restored).await;
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_questions"})).await);
    assert_eq!(list["questions"], json!([]), "a withdrawn question is not asked again");
    drop(client);
    fixture.stop(&mut server).await;
}

async fn read_question_tool_details(
    provider: &MockProvider,
    client: &mut tokio::io::BufReader<UnixStream>,
    call_id: &str,
    arguments: Value,
) -> Value {
    let (request, _) = provider.request().await;
    reply_with_tool(request, call_id, "manage_questions", arguments, None).await;
    let frame = daemon_event(client, |frame| {
        frame["event"]["type"] == "tool_execution_end" && frame["event"]["toolCallId"] == call_id
    })
    .await;
    let event = &frame["event"];
    assert_eq!(event["isError"], false, "{event}");
    event["result"]["details"].clone()
}

/// Returns the actual idle review payload after the fixture Supervisor replies.
async fn capture_idle_review(fixture: &RealDaemonFixture, session: &Value, decision: &str) -> Value {
    let db = fixture.db();
    let claim = "question-restart-review".into();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let Some(request) = claim_next_supervisor_request(&db, &claim).unwrap() else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            assert_eq!(
                request.sender_session_id.to_utf8().unwrap(),
                session["sessionId"].as_str().unwrap()
            );
            let kind = match request.kind {
                SupervisorRequestKind::Question => "escalate",
                SupervisorRequestKind::GoalIdleReview => decision,
                kind => panic!("unexpected Supervisor request: {kind:?}"),
            };
            let response = json!({"kind":kind,"reason":"Fixture decision"}).into();
            complete_supervisor_request(&db, request.id, &claim, &response).unwrap();
            reply_to_finished_supervisor_request(&db, request.id, &"fixture-supervisor".into()).unwrap();
            if request.kind == SupervisorRequestKind::GoalIdleReview {
                return serde_json::to_value(request).unwrap()["payload"].clone();
            }
        }
    })
    .await
    .expect("the restored session submits an idle goal review")
}

#[tokio::test]
async fn goal_review_lists_open_questions_after_daemon_restart() {
    const RESTORED: &str = "restored-question";
    const FRESH: &str = "fresh-question";
    const FOLLOW_UP: &str = "Which report format?";
    const OBJECTIVE: &str = "Prepare the report";

    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    super::questions::configure_supervisor_fixture(&fixture, "local");
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    queue_question_before_restart(&mut client, &session, &provider, RESTORED).await;

    let (mut server, mut client, restored) = restart_daemon(&fixture, &mut server, &session).await;
    worker_rpc(&mut client, &restored, json!({"type":"prompt","message":OBJECTIVE})).await;
    let (request, _) = provider.request().await;
    let goal = json!({"action":"set","objective":OBJECTIVE});
    reply_with_tool(request, "goal", "manage_goal", goal, None).await;
    reply_with_queued_question(&provider, FRESH, FOLLOW_UP).await;
    let list = json!({"action":"list"});
    let before = read_question_tool_details(&provider, &mut client, "list-before", list.clone()).await;
    end_question_turn(&provider, "review-before").await;
    let review_before = capture_idle_review(&fixture, &restored, "pause").await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;

    let prompt = json!({"type":"prompt","message":"Withdraw the pre-restart question."});
    worker_rpc(&mut client, &restored, prompt).await;
    let withdraw = json!({"action":"withdraw","requestId":RESTORED});
    let withdrawn = read_question_tool_details(&provider, &mut client, "withdraw-restored", withdraw).await;
    assert_eq!(withdrawn, json!({"withdrawn":true,"requestId":RESTORED}));
    let after = read_question_tool_details(&provider, &mut client, "list-after", list).await;
    end_question_turn(&provider, "review-after").await;
    let review_after = capture_idle_review(&fixture, &restored, "complete").await;
    daemon_event(&mut client, |frame| frame["event"]["type"] == "agent_settled").await;
    drop(client);
    fixture.stop(&mut server).await;

    let restored_question = json!({"requestId":RESTORED,"questions":[QUESTION]});
    let fresh_question = json!({"requestId":FRESH,"questions":[FOLLOW_UP]});
    assert_eq!(before["openQuestions"], json!([restored_question, fresh_question]));
    assert_eq!(after["openQuestions"], json!([fresh_question]));
    for (stage, review, listed) in [("restored", review_before, before), ("withdrawn", review_after, after)] {
        assert_eq!(review["objective"], OBJECTIVE);
        assert_eq!(review["openQuestions"], listed["openQuestions"], "{stage}: {review}");
    }
}

/// Appends one assistant `ask_questions` call and its queued result, both stamped `timestamp`.
fn append_queued_question(path: &std::path::Path, parent: &str, request: &str, question: &str, timestamp: &str) {
    let millis = pi_js_compat::date::date_parse_millis(timestamp).unwrap();
    let arguments = json!({"blocking":false,"questions":[{"question":question}]});
    let call = json!({"type":"message","id":format!("{request}-call"),"parentId":parent,"timestamp":timestamp,"message":{
        "role":"assistant","content":[{"type":"toolCall","id":request,"name":"ask_questions","arguments":arguments}],
        "api":"openai-completions","provider":"demo","model":"demo-model",
        "usage":{"input":1,"output":1,"cacheRead":0,"cacheWrite":0,"totalTokens":2,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
        "stopReason":"toolUse","timestamp":millis}});
    let result = json!({"type":"message","id":format!("{request}-result"),"parentId":format!("{request}-call"),"timestamp":timestamp,"message":{
        "role":"toolResult","toolCallId":request,"toolName":"ask_questions",
        "content":[{"type":"text","text":format!("Questions queued (request {request}). Continue independent work; answers will arrive in your inbox.")}],
        "details":{"blocking":false,"queued":true,"requestId":request,"questions":[{"question":question}],"answers":{},"cancelled":false},
        "isError":false,"timestamp":millis}});
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{call}\n{result}").unwrap();
}

#[tokio::test]
async fn restored_session_reopens_only_questions_queued_within_the_mailbox_retention_window() {
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("question-window");
    append_queued_question(
        &path,
        "second",
        "stale-question",
        "Still relevant?",
        "2026-01-01T00:00:00.000Z",
    );
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    append_queued_question(&path, "stale-question-result", "fresh-question", QUESTION, &now);
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    let kept = json!({"type":"message","id":"kept","parentId":"fresh-question-result","timestamp":now,
        "message":{"role":"user","content":"Continue","timestamp":pi_js_compat::date::date_parse_millis(&now).unwrap()}});
    let cut = json!({"type":"compaction","id":"cut","parentId":"kept","timestamp":now,
        "firstKeptEntryId":"kept","summary":"Earlier work","tokensBefore":100});
    writeln!(file, "{kept}\n{cut}").unwrap();
    let owned = json!([{"sessionId":"question-window","cwd":fixture.path("work")}]);
    std::fs::write(fixture.path("agent/server-sessions.json"), owned.to_string()).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let fresh = wait_for_listed_question(&mut client, "fresh-question").await;
    assert_eq!(fresh["sessionId"], "question-window");
    let list = daemon_data(daemon_request(&mut client, json!({"id":"list","type":"list_questions"})).await);
    assert_eq!(list["questions"].as_array().unwrap().len(), 1, "{list}");
    drop(client);
    fixture.stop(&mut server).await;
}
