//! `set_agent_model` on a child that runs on another host, across real daemons and workers.

use pi_coding_agent::core::tools::end_turn::MISSING_VISIBLE_REPLY_ERROR;
use serde_json::json;

use super::move_eligibility::{Client, Machine, Session, wait_online};
use super::{Model, ModelRequest};

pub(super) const PARENT_MARK: &str = "PARENT-MARK-7";
pub(super) const CHILD_MARK: &str = "CHILD-MARK-9";

pub(super) fn is_parent(request: &ModelRequest) -> bool {
    request.body.to_string().contains(PARENT_MARK)
}

/// The `agent_<n>` ID that the spawn result reported to the parent.
pub(super) fn spawned_agent_id(request: &ModelRequest) -> String {
    let result = request.body["messages"]
        .as_array()
        .and_then(|messages| messages.last())
        .expect("the spawn result is the last message")
        .to_string();
    let ids = result.match_indices("agent_").filter_map(|(start, _)| {
        let digits = result[start + 6..].chars().take_while(char::is_ascii_digit).count();
        (digits > 0).then(|| result[start..start + 6 + digits].to_owned())
    });
    ids.into_iter()
        .next()
        .unwrap_or_else(|| panic!("spawn result names no agent: {result}"))
}

/// One request from each session, in either order.
pub(super) async fn parent_and_child(model: &mut Model) -> (ModelRequest, ModelRequest) {
    let first = model.next().await;
    let second = model.next().await;
    match (is_parent(&first), is_parent(&second)) {
        (true, false) => (first, second),
        (false, true) => (second, first),
        _ => panic!(
            "expected one parent and one child request: {}, {}",
            first.body, second.body
        ),
    }
}

/// A session on `host` that is not the parent's child: its ID and runtime.
async fn start_unrelated(client: &mut Client, host: &str, cwd: serde_json::Value) -> (String, String) {
    let started = client.checked("start_session", json!({"hostId":host, "cwd":cwd})).await;
    let id = started["session"]["sessionId"].as_str().unwrap().to_owned();
    let attached = client
        .checked(
            "attach_session",
            json!({"hostId":host, "sessionId":id, "mode":"control"}),
        )
        .await;
    (id, attached["runtimeInstanceId"].as_str().unwrap().to_owned())
}

async fn session_model(client: &mut Client, host: &str, (id, runtime): &(String, String)) -> serde_json::Value {
    let command = json!({"type":"get_state"});
    let fields = json!({"hostId":host, "sessionId":id, "runtimeInstanceId":runtime, "command":command});
    let state = client.checked("session_rpc", fields).await;
    state["response"]["data"]["model"]["id"].clone()
}

/// 2026-12-08: set_agent_model on a child spawned with `host` failed with
/// "does not support live session mutation".
#[tokio::test]
async fn set_agent_model_changes_the_next_request_of_a_child_on_another_host() {
    let mut model = Model::new().await;
    let hub_machine = Machine::new("hub-id", model.endpoint, None);
    let spoke_machine = Machine::new("spoke-id", model.endpoint, Some(&hub_machine));
    let (hub, mut hub_client) = hub_machine.start_daemon().await;
    let (spoke, spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut hub_client, "spoke-id").await;
    let unrelated = start_unrelated(&mut hub_client, "spoke-id", json!(spoke_machine.path("work"))).await;
    let parent = Session::start(&mut hub_client, json!(hub_machine.path("work")), false).await;
    let (parent_id, parent_runtime) = (parent.id.clone(), parent.runtime.clone());
    let prompt = tokio::spawn(async move {
        let command = json!({"type":"prompt","message":format!("{PARENT_MARK} delegate")});
        let fields = json!({"sessionId":parent_id,"runtimeInstanceId":parent_runtime,"command":command});
        let reply = hub_client.request("session_rpc", fields).await;
        (hub_client, reply)
    });

    let spawn = json!({"prompt":format!("{CHILD_MARK} work"), "host":"spoke-id", "cwd":spoke_machine.path("work")});
    model.next().await.respond(None, "spawn_agent", spawn).await;
    let (after_spawn, child_first) = parent_and_child(&mut model).await;
    assert_eq!(child_first.body["model"], "remote-model");
    let agent_id = spawned_agent_id(&after_spawn);
    let change = json!({"agentId":agent_id, "provider":"remote-fixture", "modelId":"remote-model-2"});
    after_spawn.respond(None, "set_agent_model", change).await;

    let after_change = model.next().await;
    assert!(is_parent(&after_change), "the child waits for its first reply");
    let reported = after_change.body.to_string();
    assert!(
        reported.contains("now uses remote-fixture/remote-model-2"),
        "set_agent_model result: {reported}"
    );
    // A running session on the child's host that is not the parent's child cannot be targeted.
    let outside = json!({"agentId":unrelated.0, "provider":"remote-fixture", "modelId":"remote-model-2"});
    after_change.respond(None, "set_agent_model", outside).await;
    let refused = model.next().await;
    assert!(is_parent(&refused));
    let refused_text = refused.body["messages"].as_array().unwrap().last().unwrap().to_string();
    assert!(
        refused_text.contains(&format!("Agent not found: {}", unrelated.0)),
        "only the parent's own children can be targeted: {refused_text}"
    );
    refused.respond(None, "end_turn", json!({"reason":"done"})).await;

    // The parent must retry end_turn with a visible reply. Independently, the
    // child's request in flight keeps its model; the next one uses the new model.
    child_first.respond(None, "no_such_tool", json!({})).await;
    let (parent_retry, child_next) = parent_and_child(&mut model).await;
    let rejection = parent_retry.body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(rejection["role"], "tool");
    assert_eq!(rejection["content"], MISSING_VISIBLE_REPLY_ERROR);
    parent_retry
        .respond(Some("Changed the child's model."), "end_turn", json!({"reason":"done"}))
        .await;
    assert_eq!(child_next.body["model"], "remote-model-2");
    child_next
        .respond(Some("Child work complete."), "end_turn", json!({"reason":"done"}))
        .await;

    let (mut hub_client, reply) = prompt.await.expect("prompt task");
    assert_eq!(reply["success"], true, "{reply}");
    assert_eq!(
        session_model(&mut hub_client, "spoke-id", &unrelated).await,
        "remote-model"
    );
    for machine in [&hub_machine, &spoke_machine] {
        let settings = std::fs::read_to_string(machine.path("agent/settings.json")).unwrap();
        let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(
            settings["defaultModel"], "remote-model",
            "a child change keeps the defaults"
        );
    }
    drop((hub_client, spoke_client));
    spoke.stop().await;
    hub.stop().await;
    model.finish().await.unwrap();
}
