use super::*;

const FOLLOW_UP: &str = "Check the domain transfer status";
const APPROVED_REMINDER_PROMPT: &str =
    "I approve a reminder to check the transfer later. Keep working in the meantime.";
const REMINDER_IDLE_MS: u64 = 300_000;
const REMINDER_LEAD: Duration = Duration::from_secs(3_600);
const REMINDER_OBSERVATION: Duration = Duration::from_secs(2);

async fn begin_schedule_turn(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    provider: &MockProvider,
    prompt: &str,
    goal: Option<&str>,
) -> tokio::net::TcpStream {
    worker_rpc(client, session, json!({"type":"prompt","message":prompt})).await;
    let (stream, context) = provider.request().await;
    assert!(
        context["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == "schedule_resume"),
        "missing schedule_resume"
    );
    if let Some(objective) = goal {
        reply_with_tool(
            stream,
            "goal",
            "manage_goal",
            json!({"action":"set","objective":objective}),
            None,
        )
        .await;
        let (stream, result) = provider.request().await;
        assert!(result.to_string().contains("Goal set:"));
        stream
    } else {
        stream
    }
}

async fn request_schedule(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    provider: &MockProvider,
    at: jiff::Timestamp,
    goal: Option<&str>,
) -> tokio::net::TcpStream {
    let stream = begin_schedule_turn(client, session, provider, "Schedule the check", goal).await;
    reply_with_tool(
        stream,
        "schedule",
        "schedule_resume",
        json!({"at":at.to_string(),"prompt":FOLLOW_UP,"reminder":false}),
        None,
    )
    .await;
    let (stream, result) = provider.request().await;
    let last = result["messages"].as_array().unwrap().last().unwrap();
    assert!(last.to_string().contains("Scheduled"), "{last}");
    assert!(last.to_string().contains("does not change this schedule"), "{last}");
    stream
}

async fn schedule(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    provider: &MockProvider,
    at: jiff::Timestamp,
    goal: Option<&str>,
) {
    let stream = request_schedule(client, session, provider, at, goal).await;
    reply_with_tool(
        stream,
        "end-schedule",
        "end_turn",
        json!({"reason":"scheduled"}),
        Some("Check scheduled."),
    )
    .await;
    let id = session["sessionId"].as_str().unwrap();
    tokio::time::timeout(Duration::from_secs(3), wait_session_ended(client, id))
        .await
        .unwrap_or_else(|_| {
            panic!(
                "waiting for scheduled unload: {}",
                std::fs::read_to_string(fixture.path("daemon.log")).unwrap()
            );
        });
    assert_eq!(session_summary(client, id).await.unwrap()["unloaded"], true);
}

#[tokio::test]
async fn steering_mail_before_release_keeps_the_schedule() {
    use pi_coding_agent::core::session_control_db::{enqueue_stored_runtime_mailbox_message, list_scheduled_resumes};
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = fixture.start().await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let at = jiff::Timestamp::now() + Duration::from_secs(60);
    let stream = request_schedule(&mut client, &session, &provider, at, None).await;
    let mail = serde_json::from_value(json!({
        "kind":"message","recipient":{"sessionId":session["sessionId"],"agentId":null},
        "sender":{"sessionId":"sender","agentId":null},
        "storeRef":{"sessionPath":"/sender.jsonl","messageId":"early"},
        "message":{"id":"early","kind":"message","status":"pending","fromAgentId":"main","toAgentId":"main",
            "body":"Check immediately instead","createdAt":pi_coding_agent::utils::iso_time::now_iso_string()}
    }))
    .unwrap();
    enqueue_stored_runtime_mailbox_message(fixture.db(), &mail).unwrap();
    reply_with_tool(stream, "status", "manage_goal", json!({"action":"status"}), None).await;
    let (stream, context) = provider.request().await;
    assert_eq!(
        count_user_text(&context, "Check immediately instead"),
        1,
        "{}",
        context["messages"]
    );
    assert_eq!(list_scheduled_resumes(&fixture.db()).unwrap()[0].prompt, FOLLOW_UP);
    reply_with_tool(
        stream,
        "finish",
        "end_turn",
        json!({"reason":"checked"}),
        Some("Checked early."),
    )
    .await;
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn scheduled_wait_is_reviewed_again_after_early_mail_but_not_after_reopening() {
    use pi_coding_agent::core::session_control_db::{list_scheduled_resumes, read_session_metadata, schedule_resume};
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    crate::questions::configure_supervisor_fixture(&fixture, "local");
    let (mut server, mut client) = start_fixture_with_idle(&fixture, REMINDER_IDLE_MS).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let id = session["sessionId"].as_str().unwrap();
    let objective = "Verify the domain transfer";
    let at = jiff::Timestamp::now() + REMINDER_LEAD;
    let stream = request_schedule(&mut client, &session, &provider, at, Some(objective)).await;
    reply_with_tool(
        stream,
        "end",
        "end_turn",
        json!({"reason":"scheduled"}),
        Some("Waiting for the transfer."),
    )
    .await;
    let first = claim_idle_review(&fixture).await;
    assert_scheduled_review(&first, id, at, "Waiting for the transfer.");
    assert_eq!(first.payload.get("objective"), Some(&JsValue::String(objective.into())));
    wait_on_schedule(&fixture, &first);
    wait_session_ended(&mut client, id).await;
    assert_eq!(session_summary(&mut client, id).await.unwrap()["unloaded"], true);
    let schedules = list_scheduled_resumes(&fixture.db()).unwrap();
    assert_eq!(schedules.len(), 1);
    assert!(!schedules[0].reminder);
    let goal = || {
        let metadata = read_session_metadata(fixture.db(), schedules[0].session_path.clone())
            .unwrap()
            .unwrap();
        serde_json::from_str::<serde_json::Value>(&metadata.goal_json.unwrap().to_utf8_lossy()).unwrap()
    };
    let before = goal();
    assert_eq!(before["objective"], objective);
    assert!(before["pausedAt"].is_null() && before["completedAt"].is_null());
    let wake = json!({"id":"wake","type":"send_session_message","sessionId":session["sessionId"],"message":"Check early instead"});
    daemon_data(daemon_request(&mut client, wake).await);
    let (stream, context) = provider.request().await;
    assert_eq!(count_user_text(&context, "Check early instead"), 1);
    let after = goal();
    assert_eq!(after["objective"], objective);
    assert_eq!(after["createdAt"], before["createdAt"]);
    assert!(after["pausedAt"].is_null() && after["completedAt"].is_null());
    assert_eq!(list_scheduled_resumes(&fixture.db()).unwrap()[0].prompt, FOLLOW_UP);
    reply_with_tool(
        stream,
        "finish",
        "end_turn",
        json!({"reason":"checked"}),
        Some("Checked early."),
    )
    .await;
    let second = claim_idle_review(&fixture).await;
    assert_ne!(first.id, second.id);
    assert_scheduled_review(&second, id, at, "Checked early.");
    wait_on_schedule(&fixture, &second);
    wait_for_reminder_turn_to_settle(&mut client, id).await;
    assert_eq!(list_scheduled_resumes(&fixture.db()).unwrap(), schedules);
    drop(client);
    fixture.stop(&mut server).await;

    let (mut server, mut client) = start_fixture_with_idle(&fixture, REMINDER_IDLE_MS).await;
    if session_summary(&mut client, id).await.unwrap()["unloaded"] == true {
        open_waiting_session(&fixture, &mut client, &session).await;
    }
    assert!(
        tokio::time::timeout(REMINDER_OBSERVATION, provider.request())
            .await
            .is_err()
    );
    assert_no_idle_review(&fixture);
    assert_eq!(list_scheduled_resumes(&fixture.db()).unwrap(), schedules);

    // Make the saved deferral due. It wakes with its own prompt, not a continuation.
    let mut due = schedules[0].clone();
    due.due_ms = jiff::Timestamp::now().as_millisecond();
    schedule_resume(&fixture.db(), &due).unwrap();
    let (stream, context) = provider.request().await;
    assert_eq!(count_user_text(&context, FOLLOW_UP), 1, "{}", context["messages"]);
    assert!(list_scheduled_resumes(&fixture.db()).unwrap().is_empty());
    drop(stream);
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn scheduled_resume_rejects_client_control_and_honors_explicit_stop() {
    use pi_coding_agent::core::session_control_db::list_scheduled_resumes;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 300_000).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let at = jiff::Timestamp::now() + Duration::from_secs(60);
    let direct = json!({"id":"direct","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":"call_tool","toolName":"schedule_resume","params":{"at":at.to_string(),"prompt":FOLLOW_UP}}});
    let response = daemon_request(&mut client, direct).await;
    assert_eq!(response["error"]["code"], "not_allowed", "{response}");
    schedule(&fixture, &mut client, &session, &provider, at, None).await;
    let stop = json!({"id":"stop","type":"stop_session","sessionId":session["sessionId"]});
    let stopped = daemon_data(daemon_request(&mut client, stop).await);
    assert!(stopped["session"].get("unloaded").is_none());
    assert!(list_scheduled_resumes(&fixture.db()).unwrap().is_empty());
    drop(client);
    fixture.stop(&mut server).await;
}

/// The turn that cancelled its schedule has no timed prompt to wait for, so a restart continues it.
#[tokio::test]
async fn an_interrupted_turn_that_cancelled_its_schedule_continues_after_a_restart() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 300_000).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let at = jiff::Timestamp::now() + Duration::from_secs(3_600);
    let stream = request_schedule(&mut client, &session, &provider, at, None).await;
    reply_with_tool(stream, "cancel", "schedule_resume", json!({}), None).await;
    let (unanswered, context) = provider.request().await;
    assert!(context.to_string().contains("No schedule waits now."), "{context}");
    drop(client);
    fixture.stop(&mut server).await;
    drop(unanswered);

    let (mut server, client) = start_fixture_with_idle(&fixture, 300_000).await;
    let (stream, context) = tokio::time::timeout(Duration::from_secs(20), provider.request())
        .await
        .expect("the interrupted turn continues");
    assert!(context.to_string().contains("No schedule waits now."), "{context}");
    reply_with_tool(stream, "end", "end_turn", json!({"reason":"done"}), Some("Done.")).await;
    drop(client);
    fixture.stop(&mut server).await;
}

async fn request_reminder(
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
    provider: &MockProvider,
    at: jiff::Timestamp,
    goal: Option<&str>,
) -> tokio::net::TcpStream {
    let stream = begin_schedule_turn(client, session, provider, APPROVED_REMINDER_PROMPT, goal).await;
    reply_with_tool(
        stream,
        "reminder",
        "schedule_resume",
        json!({"at":at.to_string(),"prompt":FOLLOW_UP}),
        None,
    )
    .await;
    let (stream, context) = provider.request().await;
    assert_reminder_result(&context);
    stream
}

fn assert_reminder_result(context: &serde_json::Value) {
    let messages = context["messages"].as_array().unwrap();
    assert!(
        messages.iter().any(|message| {
            let text = message["content"].as_str().unwrap_or_default();
            message["role"] == "tool" && text.to_ascii_lowercase().starts_with("reminder scheduled.")
        }),
        "missing successful reminder tool result: {}",
        context["messages"]
    );
}

use pi_coding_agent::core::session_control_db::{SupervisorRequest, SupervisorRequestKind};

const REVIEW_CLAIM: &str = "scheduled-resume-review";
const CONTINUE_INSTRUCTIONS: &str = "Verify the registrar now.";
const REFUSED_WAIT: &str = "Your scheduled wait was not accepted: the goal has work that does not need that time. The follow-up is now a reminder and still arrives at its time.";

async fn claim_idle_review(fixture: &RealDaemonFixture) -> SupervisorRequest {
    use pi_coding_agent::core::session_control_db::claim_next_supervisor_request;
    let db = fixture.db();
    let claim = REVIEW_CLAIM.into();
    let request = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(request) = claim_next_supervisor_request(&db, &claim).unwrap() {
                return request;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("pending idle review");
    assert_eq!(request.kind, SupervisorRequestKind::GoalIdleReview);
    request
}

fn reply_to_idle_review(fixture: &RealDaemonFixture, request: &SupervisorRequest, decision: serde_json::Value) {
    use pi_coding_agent::core::session_control_db::complete_supervisor_request;
    use pi_coding_agent::supervisor::request_evaluation::reply_to_finished_supervisor_request;
    let db = fixture.db();
    complete_supervisor_request(&db, request.id, &REVIEW_CLAIM.into(), &decision.into()).unwrap();
    reply_to_finished_supervisor_request(&db, request.id, &"fixture-supervisor".into()).unwrap();
}

fn assert_no_idle_review(fixture: &RealDaemonFixture) {
    use pi_coding_agent::core::session_control_db::claim_next_supervisor_request;
    assert!(
        claim_next_supervisor_request(fixture.db(), &REVIEW_CLAIM.into())
            .unwrap()
            .is_none()
    );
}

fn assert_scheduled_review(request: &SupervisorRequest, id: &str, at: jiff::Timestamp, reply: &str) {
    assert_eq!(request.sender_session_id, id);
    assert_eq!(request.payload.get("finalReply"), Some(&JsValue::String(reply.into())));
    let wait = request.payload.get("scheduledWait").expect("scheduled wait evidence");
    let due: jiff::Timestamp = wait["at"].as_string().unwrap().to_utf8_lossy().parse().unwrap();
    assert_eq!(due.as_millisecond(), at.as_millisecond());
    assert_eq!(wait["prompt"], JsValue::String(FOLLOW_UP.into()));
}

fn wait_on_schedule(fixture: &RealDaemonFixture, request: &SupervisorRequest) {
    reply_to_idle_review(
        fixture,
        request,
        json!({"kind":"wait","reason":"Only the transfer remains."}),
    );
}

fn continue_goal(fixture: &RealDaemonFixture, request: &SupervisorRequest, instructions: &str) {
    reply_to_idle_review(
        fixture,
        request,
        json!({"kind":"continue","reason":"independent work","instructions":instructions}),
    );
}

#[tokio::test]
async fn scheduled_wait_continue_preserves_the_follow_up_as_a_reminder() {
    check_immediate_continuation(
        false,
        CONTINUE_INSTRUCTIONS,
        &format!("{REFUSED_WAIT} {CONTINUE_INSTRUCTIONS}"),
    )
    .await;
}

#[tokio::test]
async fn scheduled_wait_continue_without_instructions_asks_for_other_work() {
    // The Supervisor service stores this text when the Supervisor names no work.
    use pi_coding_agent::supervisor::request_evaluation::GENERIC_GOAL_CONTINUATION;
    let expected = format!("{REFUSED_WAIT} Choose the next such work and start it now.");
    check_immediate_continuation(false, GENERIC_GOAL_CONTINUATION, &expected).await;
}

#[tokio::test]
async fn scheduled_wait_default_reminder_does_not_defer_an_active_goal() {
    check_immediate_continuation(true, CONTINUE_INSTRUCTIONS, &format!("\\n{CONTINUE_INSTRUCTIONS}")).await;
}

async fn check_immediate_continuation(reminder: bool, instructions: &str, expected_text: &str) {
    use pi_coding_agent::core::session_control_db::list_scheduled_resumes;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    crate::questions::configure_supervisor_fixture(&fixture, "local");
    let (mut server, mut client) = start_fixture_with_idle(&fixture, REMINDER_IDLE_MS).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let id = session["sessionId"].as_str().unwrap();
    let at = jiff::Timestamp::now() + REMINDER_LEAD;
    let objective = Some("Verify the transfer");
    let stream = if reminder {
        request_reminder(&mut client, &session, &provider, at, objective).await
    } else {
        request_schedule(&mut client, &session, &provider, at, objective).await
    };
    let [mut expected]: [_; 1] = list_scheduled_resumes(&fixture.db()).unwrap().try_into().unwrap();
    assert_eq!(expected.reminder, reminder);
    expected.reminder = true;
    let detach =
        json!({"id":"detach","type":"detach_session","sessionId":id,"runtimeInstanceId":session["runtimeInstanceId"]});
    daemon_data(daemon_request(&mut client, detach).await);
    reply_with_tool(
        stream,
        "end",
        "end_turn",
        json!({"reason":"reminder scheduled"}),
        Some("The reminder is scheduled."),
    )
    .await;

    let review = claim_idle_review(&fixture).await;
    if reminder {
        assert!(review.payload.get("scheduledWait").is_none());
    } else {
        assert_scheduled_review(&review, id, at, "The reminder is scheduled.");
    }
    continue_goal(&fixture, &review, instructions);
    let (continuing, context) = provider.request().await;
    assert_eq!(list_scheduled_resumes(&fixture.db()).unwrap(), vec![expected]);
    assert_eq!(count_user_text(&context, expected_text), 1, "{}", context["messages"]);
    assert_eq!(count_user_text(&context, FOLLOW_UP), 0);
    let summary = session_summary(&mut client, id).await.unwrap();
    assert_eq!(summary["owner"], "server");
    assert_eq!(summary["runtimeInstanceId"], session["runtimeInstanceId"]);
    let due: jiff::Timestamp = summary["scheduledResumeAt"].as_str().unwrap().parse().unwrap();
    assert_eq!(due.as_millisecond(), at.as_millisecond());
    drop(client);
    fixture.stop(&mut server).await;
    drop(continuing);
}

#[tokio::test]
async fn an_approved_reminder_keeps_an_interrupted_turn_resumable_and_delivers_once() {
    use pi_coding_agent::core::session_control_db::{list_scheduled_resumes, schedule_resume};
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, REMINDER_IDLE_MS).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let id = session["sessionId"].as_str().unwrap();
    let at = jiff::Timestamp::now() + REMINDER_LEAD;
    // Leave the tool's own turn interrupted, not a later goal-continuation turn.
    let unanswered = request_reminder(&mut client, &session, &provider, at, None).await;
    drop(client);
    fixture.stop(&mut server).await;
    drop(unanswered);

    let (mut server, mut client) = start_fixture_with_idle(&fixture, REMINDER_IDLE_MS).await;
    let (resumed, context) = provider.request().await;
    assert_eq!(count_user_text(&context, APPROVED_REMINDER_PROMPT), 1);
    assert_reminder_result(&context);
    assert_eq!(count_user_text(&context, FOLLOW_UP), 0);
    let restored = session_summary(&mut client, id).await.unwrap();
    assert_ne!(restored["runtimeInstanceId"], session["runtimeInstanceId"]);
    let [mut reminder]: [_; 1] = list_scheduled_resumes(&fixture.db())
        .unwrap()
        .try_into()
        .expect("one reminder survived the restart");
    assert!(reminder.reminder);
    assert_eq!(reminder.session_id, id);
    assert_eq!(reminder.due_ms, at.as_millisecond());
    assert_eq!(reminder.prompt, FOLLOW_UP);

    reply_with_tool(
        resumed,
        "end-resumed",
        "end_turn",
        json!({"reason":"done"}),
        Some("Done."),
    )
    .await;
    wait_for_reminder_turn_to_settle(&mut client, id).await;
    // Allow scheduled unload ticks, but not the ordinary idle timeout.
    assert!(
        tokio::time::timeout(REMINDER_OBSERVATION, provider.request())
            .await
            .is_err()
    );
    let idle = session_summary(&mut client, id).await.unwrap();
    assert_eq!(idle["owner"], "server", "{idle}");
    assert_eq!(idle["runtimeInstanceId"], restored["runtimeInstanceId"]);
    assert!(idle["scheduledResumeAt"].is_string(), "{idle}");

    // Make the existing row due only after recovery and the idle check. The daemon timer delivers it.
    reminder.due_ms = jiff::Timestamp::now().as_millisecond();
    schedule_resume(&fixture.db(), &reminder).unwrap();
    let (stream, context) = provider.request().await;
    assert_eq!(count_user_text(&context, FOLLOW_UP), 1, "{}", context["messages"]);
    assert!(list_scheduled_resumes(&fixture.db()).unwrap().is_empty());
    let summary = session_summary(&mut client, id).await.unwrap();
    assert_eq!(summary["runtimeInstanceId"], restored["runtimeInstanceId"]);
    assert!(summary.get("scheduledResumeAt").is_none(), "{summary}");
    reply_with_tool(
        stream,
        "end-reminder",
        "end_turn",
        json!({"reason":"checked"}),
        Some("Verified."),
    )
    .await;
    wait_for_reminder_turn_to_settle(&mut client, id).await;
    let next = tokio::time::timeout(REMINDER_OBSERVATION, provider.request()).await;
    assert!(
        next.is_err(),
        "unexpected request after delivery: {:?}",
        next.map(|(_, context)| context)
    );
    drop(client);
    fixture.stop(&mut server).await;
}

async fn wait_for_reminder_turn_to_settle(client: &mut tokio::io::BufReader<UnixStream>, id: &str) {
    daemon_event(client, |frame| {
        frame["type"] == "session_updated"
            && frame["session"]["sessionId"] == id
            && frame["session"]["turn"]["outcome"] == "completed"
    })
    .await;
}

#[tokio::test]
async fn scheduled_wait_without_a_goal_catches_up_once_after_daemon_downtime() {
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    crate::questions::configure_supervisor_fixture(&fixture, "local");
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 300_000).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let at = jiff::Timestamp::now() + Duration::from_secs(4);
    schedule(&fixture, &mut client, &session, &provider, at, None).await;
    drop(client);
    fixture.stop(&mut server).await;
    assert_no_idle_review(&fixture);
    assert!(jiff::Timestamp::now() < at);
    tokio::time::sleep(Duration::from_secs(4)).await;
    let (mut server, client) = start_fixture_with_idle(&fixture, 300_000).await;
    let (stream, context) = provider.request().await;
    assert_eq!(count_user_text(&context, FOLLOW_UP), 1, "{}", context["messages"]);
    reply_with_tool(
        stream,
        "end-check",
        "end_turn",
        json!({"reason":"checked"}),
        Some("Transfer verified."),
    )
    .await;
    assert!(
        tokio::time::timeout(Duration::from_secs(2), provider.request())
            .await
            .is_err()
    );
    drop(client);
    fixture.stop(&mut server).await;
}

/// Opens the waiting session as a client does to read it.
async fn open_waiting_session(
    fixture: &RealDaemonFixture,
    client: &mut tokio::io::BufReader<UnixStream>,
    session: &serde_json::Value,
) -> serde_json::Value {
    let id = &session["sessionId"];
    let resume = json!({"id":"open","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
    let opened = daemon_data(daemon_request(client, resume).await)["session"].clone();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":id,"mode":"control"});
    daemon_data(daemon_request(client, attach).await);
    opened
}

#[tokio::test]
async fn scheduled_wait_without_configured_supervisor_survives_opening() {
    use pi_coding_agent::core::session_control_db::list_scheduled_resumes;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 1_000).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let id = session["sessionId"].as_str().unwrap().to_owned();
    let at = jiff::Timestamp::now() + Duration::from_secs(8);
    schedule(
        &fixture,
        &mut client,
        &session,
        &provider,
        at,
        Some("Verify the transfer"),
    )
    .await;
    let due = |summary: serde_json::Value| {
        let text = summary["scheduledResumeAt"].as_str().expect("due time").to_owned();
        text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
    };
    assert_eq!(
        due(session_summary(&mut client, &id).await.unwrap()),
        at.as_millisecond()
    );

    open_waiting_session(&fixture, &mut client, &session).await;
    // Longer than the idle timeout: neither the goal nor an unload may start below the reader.
    assert!(
        tokio::time::timeout(Duration::from_secs(3), provider.request())
            .await
            .is_err()
    );
    assert_eq!(list_scheduled_resumes(&fixture.db()).unwrap().len(), 1);
    let summary = session_summary(&mut client, &id).await.unwrap();
    assert_ne!(summary["status"], "ended", "{summary}");
    assert_eq!(due(summary), at.as_millisecond());

    let (stream, context) = provider.request().await;
    assert!(jiff::Timestamp::now() >= at);
    assert_eq!(count_user_text(&context, FOLLOW_UP), 1, "{}", context["messages"]);
    let summary = session_summary(&mut client, &id).await.unwrap();
    assert!(summary.get("scheduledResumeAt").is_none(), "{summary}");
    reply_with_tool(
        stream,
        "end-check",
        "end_turn",
        json!({"reason":"checked"}),
        Some("Verified."),
    )
    .await;
    drop(client);
    fixture.stop(&mut server).await;
}

/// User report 2026-12-27: a session with Keep open on was unloaded while its schedule waited.
#[tokio::test]
async fn keep_open_holds_a_waiting_session_until_its_follow_up() {
    use pi_coding_agent::core::session_control_db::list_scheduled_resumes;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 500).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let id = session["sessionId"].as_str().unwrap().to_owned();
    let keep = json!({"id":"keep","type":"set_keep_open","sessionId":id,"enabled":true});
    daemon_data(daemon_request(&mut client, keep).await);
    let at = jiff::Timestamp::now() + Duration::from_secs(6);
    let stream = request_schedule(&mut client, &session, &provider, at, Some("Verify the transfer")).await;
    reply_with_tool(
        stream,
        "end-schedule",
        "end_turn",
        json!({"reason":"scheduled"}),
        Some("Check scheduled."),
    )
    .await;
    // An attached client also prevents an ordinary unload; only Keep open may hold the session here.
    let detach =
        json!({"id":"detach","type":"detach_session","sessionId":id,"runtimeInstanceId":session["runtimeInstanceId"]});
    daemon_data(daemon_request(&mut client, detach).await);

    // Longer than the idle timeout: no unload and no goal continuation.
    assert!(
        tokio::time::timeout(Duration::from_secs(3), provider.request())
            .await
            .is_err()
    );
    let summary = session_summary(&mut client, &id).await.unwrap();
    assert_ne!(summary["status"], "ended", "{summary}");
    assert_eq!(summary["runtimeInstanceId"], session["runtimeInstanceId"]);
    assert!(summary["scheduledResumeAt"].is_string(), "{summary}");

    let (stream, context) = provider.request().await;
    assert!(jiff::Timestamp::now() >= at);
    assert_eq!(count_user_text(&context, FOLLOW_UP), 1, "{}", context["messages"]);
    assert!(list_scheduled_resumes(&fixture.db()).unwrap().is_empty());
    drop(stream);
    drop(client);
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn a_prompt_in_an_opened_waiting_session_keeps_its_schedule_until_the_model_cancels() {
    use pi_coding_agent::core::session_control_db::list_scheduled_resumes;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut client) = start_fixture_with_idle(&fixture, 300_000).await;
    let session = start_controlled_session(&fixture, &mut client).await;
    let at = jiff::Timestamp::now() + Duration::from_secs(60);
    schedule(&fixture, &mut client, &session, &provider, at, None).await;
    let opened = open_waiting_session(&fixture, &mut client, &session).await;
    assert_eq!(list_scheduled_resumes(&fixture.db()).unwrap().len(), 1);

    worker_rpc(&mut client, &opened, json!({"type":"prompt","message":"Check now"})).await;
    let (stream, context) = provider.request().await;
    assert_eq!(count_user_text(&context, "Check now"), 1);
    assert_eq!(list_scheduled_resumes(&fixture.db()).unwrap()[0].prompt, FOLLOW_UP);
    reply_with_tool(stream, "cancel", "schedule_resume", json!({}), None).await;
    let (stream, _) = provider.request().await;
    assert!(list_scheduled_resumes(&fixture.db()).unwrap().is_empty());
    reply_with_tool(
        stream,
        "finish",
        "end_turn",
        json!({"reason":"checked"}),
        Some("Checked."),
    )
    .await;
    drop(client);
    fixture.stop(&mut server).await;
}
