//! Ordered turn summaries across real daemon/worker processes and mixed links.

use super::{
    Client, Engine, Machine, Model, ModelRequest, Session, TIMEOUT, find_listed_session, listed_session_summary,
    path_text, wait_online, wait_session_summary_event,
};
use pi_coding_agent::core::session_control_db::{
    SupervisorReplyRoute, SupervisorRequestKind, claim_next_supervisor_request, complete_supervisor_request,
    get_control_db_path, read_session_metadata,
};
use pi_coding_agent::supervisor::mail::send_supervisor_reply;
use pi_js_compat::js_json::{self, JsString, JsValue};
use serde_json::{Value, json};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncBufReadExt;
use tokio::net::UnixStream;
use tokio::process::Child;

#[tokio::test]
async fn turn_activity_delta_native_spoke_publishes_to_source_hub() {
    mixed_turn_activity(Engine::Frozen, Engine::Native).await;
}

#[tokio::test]
async fn turn_activity_delta_source_spoke_publishes_to_native_hub() {
    mixed_turn_activity(Engine::Native, Engine::Frozen).await;
}

async fn mixed_turn_activity(hub_engine: Engine, spoke_engine: Engine) {
    let mut model = Model::new().await;
    let hub_machine = Machine::new(hub_engine, "hub-id", model.endpoint, None);
    let spoke_machine = Machine::new(spoke_engine, "spoke-id", model.endpoint, Some(&hub_machine));
    let (hub, mut dashboard) = hub_machine.start_daemon().await;
    let (spoke, mut client) = spoke_machine.start_daemon().await;
    wait_online(&mut dashboard, "spoke-id").await;

    let mut external = spawn_external_worker(&spoke_machine, "external-fixture");
    wait_external(&mut client, "external-fixture").await;
    wait_external(&mut dashboard, "external-fixture").await;
    let mut local_events = Client::new(UnixStream::connect(spoke_machine.socket_path()).await.unwrap());
    local_events.checked("list_sessions", json!({})).await;
    let hub_started_at = now_millis();
    let hub_session = Session::start(&mut dashboard, json!(hub_machine.path("work")), false).await;

    let started_at = now_millis();
    let started = client
        .checked("start_session", json!({"cwd":spoke_machine.path("work")}))
        .await;
    let session = &started["session"];
    let id = session["sessionId"].as_str().unwrap().to_owned();
    let path = session["sessionPath"].as_str().unwrap().to_owned();
    let initial = checked_turn(session, false, started_at);
    let idle = check_turn_update(&mut local_events, &mut dashboard, &id, false, 0).await;
    assert_eq!(&idle["session"]["turn"], initial);
    let attach = client
        .checked("attach_session", json!({"sessionId":id,"mode":"control"}))
        .await;
    assert_eq!(attach["session"]["turn"], *initial);
    let runtime = attach["runtimeInstanceId"].as_str().unwrap().to_owned();
    assert_eq!(attach["runtimeInstanceId"], session["runtimeInstanceId"]);
    let attached = Session { id, path, runtime };
    assert_eq!(
        listed_session_summary(&mut client, &attached.id).await["turn"],
        *initial
    );
    let live = dashboard.checked("list_sessions", json!({"includeEnded":true})).await;
    let hub_turn = checked_turn(find_listed_session(&live, &hub_session.id), false, hub_started_at);
    let spoke_turn = checked_turn(find_listed_session(&live, &attached.id), false, started_at);
    assert_eq!(spoke_turn, initial);

    let prompted_at = now_millis();
    attached
        .rpc_data(&mut client, json!({"type":"prompt","message":"Hold the turn open."}))
        .await;
    let request = model.next().await;
    assert!(request.body["messages"].to_string().contains("Hold the turn open."));
    let busy = check_turn_update(&mut local_events, &mut dashboard, &attached.id, true, revision(&idle)).await;
    let active = checked_turn(&busy["session"], true, prompted_at);
    assert_eq!(listed_session_summary(&mut client, &attached.id).await["turn"], *active);

    let answered_at = now_millis();
    request
        .respond(Some("Turn complete."), "end_turn", json!({"reason":"Turn complete."}))
        .await;
    // The publisher must send the settled transition without a list request to trigger it.
    let settled = check_turn_update(&mut local_events, &mut dashboard, &attached.id, false, revision(&busy)).await;
    let idle_turn = checked_turn(&settled["session"], false, answered_at);
    assert!(turn_millis(idle_turn) > turn_millis(active));
    assert_eq!(
        listed_session_summary(&mut client, &attached.id).await["turn"],
        *idle_turn
    );

    stop_and_assert_turn_omitted(&mut client, &attached.id, &attached.runtime).await;
    let ended = wait_session_summary_event(&mut local_events, &attached.id, |entry| entry["status"] == "ended").await;
    let remote = wait_session_summary_event(&mut dashboard, &attached.id, |entry| entry["status"] == "ended").await;
    assert!(revision(&ended) > revision(&settled));
    assert_ended(&ended["session"]);
    assert_forwarded_summary(&ended, &remote);
    assert_ended(&listed_session_summary(&mut client, &attached.id).await);
    let listed = dashboard.checked("list_sessions", json!({"includeEnded":true})).await;
    assert_ended(find_listed_session(&listed, &attached.id));
    assert_eq!(
        checked_turn(find_listed_session(&listed, &hub_session.id), false, hub_started_at),
        hub_turn
    );
    stop_and_assert_turn_omitted(&mut dashboard, &hub_session.id, &hub_session.runtime).await;
    assert_empty_stop_omits_turn(&spoke_machine, &mut client).await;

    stop_external_worker(&mut external).await;
    drop((local_events, client, dashboard));
    spoke.stop().await;
    hub.stop().await;
    model.finish().await.unwrap();
}

fn spawn_external_worker(machine: &Machine, id: &str) -> Child {
    machine
        .command()
        .args(["--mode", "rpc", "--session-id", id])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(machine.path("external.stderr")).unwrap())
        .kill_on_drop(true)
        .spawn()
        .expect("launch an external RPC worker")
}

async fn wait_external(client: &mut Client, id: &str) {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let list = client.checked("list_sessions", json!({})).await;
            if let Some(entry) = list["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["sessionId"] == id)
            {
                assert_eq!(entry["owner"], "external", "{entry}");
                assert_ne!(entry["status"], "ended", "{entry}");
                assert!(entry.get("turn").is_none(), "{entry}");
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("external worker becomes visible");
}

async fn stop_external_worker(child: &mut Child) {
    child.stdin.take();
    let status = tokio::time::timeout(TIMEOUT, child.wait())
        .await
        .expect("external worker exits")
        .unwrap();
    assert!(status.success(), "{status}");
}

fn now_millis() -> i64 {
    pi_js_compat::date::js_now_millis() as i64
}

fn turn_millis(turn: &Value) -> i64 {
    let since = turn["since"].as_str().expect("turn since timestamp");
    let millis = pi_js_compat::date::date_parse_millis(since).unwrap();
    assert_eq!(pi_coding_agent::utils::iso_time::format_iso_millis(millis), since);
    millis
}

fn checked_turn(summary: &Value, busy: bool, earliest: i64) -> &Value {
    assert_eq!(summary["owner"], "server", "{summary}");
    let turn = summary.get("turn").expect("live server summary carries turn");
    assert_eq!(turn["busy"], busy, "{summary}");
    let since = turn_millis(turn);
    assert!((earliest..=now_millis()).contains(&since), "{turn}");
    let turn_keys = turn.as_object().unwrap().keys().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(turn_keys, ["busy", "since"]);
    let keys = summary
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    assert!(
        keys.windows(3)
            .any(|keys| keys == ["runtimeInstanceId", "turn", "sessionPath"]),
        "{summary}"
    );
    turn
}

fn revision(event: &Value) -> u64 {
    event["revision"].as_u64().unwrap()
}

async fn check_turn_update(local: &mut Client, hub: &mut Client, id: &str, busy: bool, after_revision: u64) -> Value {
    let event = wait_session_summary_event(local, id, |summary| summary["turn"]["busy"] == busy).await;
    assert!(revision(&event) > after_revision, "{event}");
    let remote = wait_session_summary_event(hub, id, |summary| summary["turn"] == event["session"]["turn"]).await;
    assert_forwarded_summary(&event, &remote);
    let mut expected = event["session"].clone();
    expected["hostId"] = json!("spoke-id");
    expected["stale"] = json!(false);
    let cached = listed_session_summary(hub, id).await;
    assert_eq!(
        cached.to_string(),
        expected.to_string(),
        "hub list preserves ordered summary"
    );
    event
}

fn assert_forwarded_summary(local: &Value, remote: &Value) {
    let mut expected = local.clone();
    expected["hostId"] = json!("spoke-id");
    assert_eq!(
        remote.to_string(),
        expected.to_string(),
        "session_updated crosses the link unchanged"
    );
}

fn assert_ended(summary: &Value) {
    assert_eq!(summary["status"], "ended", "{summary}");
    assert_eq!(summary["owner"], "external", "{summary}");
    assert_eq!(summary["attachment"], "none", "{summary}");
    assert!(summary.get("turn").is_none(), "{summary}");
    assert!(summary.get("runtimeInstanceId").is_none(), "{summary}");
}

async fn stop_and_assert_turn_omitted(client: &mut Client, id: &str, runtime: &str) {
    let stopped = client
        .checked("stop_session", json!({"sessionId":id,"runtimeInstanceId":runtime}))
        .await;
    assert_ended(&stopped["session"]);
}

async fn assert_empty_stop_omits_turn(machine: &Machine, client: &mut Client) {
    let started_at = now_millis();
    let started = client
        .checked("start_session", json!({"cwd":machine.path("work")}))
        .await;
    let summary = &started["session"];
    checked_turn(summary, false, started_at);
    let id = summary["sessionId"].as_str().unwrap();
    stop_and_assert_turn_omitted(client, id, summary["runtimeInstanceId"].as_str().unwrap()).await;
    // With no transcript left in the directory, stop_session returns its last summary.
    let db = get_control_db_path(path_text(&machine.path("state")));
    let path = summary["sessionPath"].as_str().unwrap();
    assert!(read_session_metadata(&db, path).unwrap().is_none());
    let list = client.checked("list_sessions", json!({"includeEnded":true})).await;
    assert!(
        list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["sessionId"] != id)
    );
}

const MISSION: &str = "Keep the fixture platform healthy";
const SUPERVISOR_ID: &str = "fixture-supervisor";
const CONTINUATION: &str =
    "Continue working toward the active goal. Ask questions and report blockers with ask_questions, not in plain text.";

#[tokio::test]
async fn turn_activity_delta_goal_continuation_keeps_one_busy_interval() {
    let mut model = Model::new().await;
    let mut machine = Machine::new(Engine::Native, "goal-host", model.endpoint, None);
    let (daemon, mut client) = machine.start_daemon().await;
    // Start a real external process before routing Supervisor reviews to it. The test answers those reviews.
    let mut supervisor = spawn_external_worker(&machine, SUPERVISOR_ID);
    wait_external(&mut client, SUPERVISOR_ID).await;
    machine.settings["supervisor"] = json!({"sessionId":SUPERVISOR_ID});
    machine.write_settings();
    let session = Session::start(&mut client, json!(machine.path("work")), false).await;
    client
        .checked("rename_session", json!({"sessionId":session.id,"name":"Goal fixture"}))
        .await;
    let mut events = Client::new(UnixStream::connect(machine.socket_path()).await.unwrap());
    events
        .checked("attach_session", json!({"sessionId":session.id,"mode":"observe"}))
        .await;
    let mut updates = Client::new(UnixStream::connect(machine.socket_path()).await.unwrap());
    updates.checked("list_sessions", json!({})).await;

    let prompted_at = now_millis();
    session
        .rpc_data(
            &mut client,
            json!({"type":"prompt","message":format!("/mission set {MISSION}")}),
        )
        .await;
    let first = model.next().await;
    assert_goal_prompts(&first, 1);
    let started = next_agent_boundary(&mut events, &session).await;
    assert_eq!(started["event"]["type"], "agent_start");
    let listed = listed_session_summary(&mut client, &session.id).await;
    checked_turn(&listed, true, prompted_at);
    let busy = wait_session_summary_event(&mut updates, &session.id, |summary| summary["turn"]["busy"] == true).await;
    let active = checked_turn(&busy["session"], true, prompted_at);

    first
        .respond(
            Some("Mission work is recorded."),
            "end_turn",
            json!({"reason":"Mission work recorded"}),
        )
        .await;
    let db = get_control_db_path(path_text(&machine.path("state")));
    answer_idle_review(&db, json!({"kind":"complete","reason":"Mission looks done"})).await;
    let continued = model.next().await;
    assert_goal_prompts(&continued, 2);
    let end = next_agent_boundary(&mut events, &session).await;
    assert_eq!(end["event"]["type"], "agent_end");
    let next = next_agent_boundary(&mut events, &session).await;
    assert_eq!(
        next["event"]["type"], "agent_start",
        "no agent_settled before the goal continuation"
    );
    assert_eq!(
        listed_session_summary(&mut client, &session.id).await["turn"],
        *active,
        "repeated start preserves since"
    );
    let goal = read_session_metadata(&db, &session.path)
        .unwrap()
        .unwrap()
        .goal_json
        .unwrap();
    let goal = js_json::parse_lossless(&goal).unwrap().to_serde().unwrap();
    assert_eq!(goal["objective"], MISSION);
    assert_eq!(goal["mission"], true);
    assert_eq!(goal["continuationTurns"], 1);
    assert!(goal.get("pausedAt").is_none());

    let answered_at = now_millis();
    continued
        .respond(
            Some("Ready for review."),
            "end_turn",
            json!({"reason":"Ready for review"}),
        )
        .await;
    answer_idle_review(&db, json!({"kind":"pause","reason":"Wait for the user"})).await;
    assert_eq!(
        next_agent_boundary(&mut events, &session).await["event"]["type"],
        "agent_end"
    );
    assert_eq!(
        next_agent_boundary(&mut events, &session).await["event"],
        json!({"type":"agent_settled","aborted":false})
    );
    let settled =
        wait_session_summary_event(&mut updates, &session.id, |summary| summary["turn"]["busy"] == false).await;
    let idle = checked_turn(&settled["session"], false, answered_at);
    assert!(turn_millis(idle) > turn_millis(active));
    assert!(revision(&settled) > revision(&busy));
    stop_and_assert_turn_omitted(&mut client, &session.id, &session.runtime).await;
    stop_external_worker(&mut supervisor).await;
    drop((updates, events, client));
    daemon.stop().await;
    model.finish().await.unwrap();
}

fn assert_goal_prompts(request: &ModelRequest, count: usize) {
    let messages = request.body["messages"].as_array().unwrap();
    let users = messages
        .iter()
        .filter(|message| message["role"] == "user")
        .collect::<Vec<_>>();
    assert_eq!(users.len(), count, "{users:?}");
    for user in users {
        assert_eq!(user["content"], json!([{"type":"text","text":CONTINUATION}]));
    }
}

async fn next_agent_boundary(client: &mut Client, session: &Session) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let mut line = String::new();
            assert_ne!(client.socket.read_line(&mut line).await.unwrap(), 0);
            let event: Value = serde_json::from_str(&line).unwrap();
            if event["type"] == "session_event"
                && event["sessionId"] == session.id
                && matches!(
                    event["event"]["type"].as_str(),
                    Some("agent_start" | "agent_end" | "agent_settled")
                )
            {
                return event;
            }
        }
    })
    .await
    .expect("next agent lifecycle event")
}

async fn answer_idle_review(db: &JsString, response: Value) {
    let claim = JsString::from("turn-activity-review");
    let request = tokio::time::timeout(TIMEOUT, async {
        loop {
            if let Some(request) = claim_next_supervisor_request(db, &claim).unwrap() {
                return request;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("goal review becomes claimable");
    assert_eq!(request.kind, SupervisorRequestKind::GoalIdleReview);
    assert_eq!(request.payload.get("objective"), Some(&JsValue::String(MISSION.into())));
    let response = JsValue::from(&response);
    complete_supervisor_request(db, request.id, &claim, &response).unwrap();
    let route: SupervisorReplyRoute = js_json::from_value(request.reply_to.as_ref().unwrap()).unwrap();
    let reply = pi_js_compat::js_json!({"requestKind":"goal_idle_review","response":response})
        .into_object()
        .unwrap();
    send_supervisor_reply(db, &SUPERVISOR_ID.into(), &route, &reply).unwrap();
}
