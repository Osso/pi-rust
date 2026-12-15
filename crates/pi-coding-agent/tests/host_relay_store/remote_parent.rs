//! A remote child's parent request crosses the relay to its owner main's host, which routes it to
//! the child's direct parent from the persisted agents.
use super::*;

const OWNER_PATH: &str = "/home/osso/project/owner-main.jsonl";

/// Main `owner-main` runs foreman `agent_277`, whose remote child `agent_351` runs on aso.
fn seed_remote_child_tree(path: &JsString, foreman_lifecycle: &str) {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let metadata: WritableSessionMetadata = serde_json::from_value(json!({"sessionPath":OWNER_PATH,
        "id":"owner-main","cwd":"/home/osso/project","createdAt":now,"modifiedAt":now,"messageCount":0,"firstMessage":""}))
    .unwrap();
    write_session_metadata(path, &metadata).unwrap();
    let agent = |id: &str, parent: &str, lifecycle: &str, transcript: JsValue| {
        pi_js_compat::js_json!({"id":id,"parentId":parent,"displayName":id,"agentType":"foreman","lifecycle":lifecycle,
            "revision":1,"createdAt":now,"updatedAt":now,"cwd":"/home/osso/project","transcript":transcript,
            "permission":{"policy":"on-request","narrowed":true}})
    };
    let foreman = agent(
        "agent_277",
        "main",
        foreman_lifecycle,
        pi_js_compat::js_json!({"sessionId":"foreman-session"}),
    );
    let remote = agent(
        "agent_351",
        "agent_277",
        "running",
        pi_js_compat::js_json!({"sessionId":"remote-session","host":"aso"}),
    );
    for (id, data) in [("agent_277", foreman), ("agent_351", remote)] {
        bootstrap_multi_agent_agent(path, OWNER_PATH, &id.into(), &data).unwrap();
    }
}

/// The row a remote child's `contact_parent` queues on aso, relayed and imported on agent-server.
fn relay_parent_request(aso: &JsString, agent_server: &JsString) {
    let input: EnqueueStoredRuntimeMailboxMessageInput = serde_json::from_value(json!({
        "kind":"parent_request","recipientHost":"agent-server",
        "recipient":{"sessionId":"owner-main","agentId":null},
        "sender":{"sessionId":"remote-session","agentId":"agent_351"},
        "storeRef":{"sessionPath":"remote-parent:remote-session","messageId":"request_1"},
        "message":{"id":"request_1","kind":"parent_request","status":"pending","fromAgentId":"agent_351",
            "toAgentId":"main","body":"report\nready"}}))
    .unwrap();
    enqueue_stored_runtime_mailbox_message(aso, &input).unwrap();
    let frame = next_relay_mailbox(aso, &"agent-server".into(), None).unwrap().unwrap();
    import_relay_mailbox(agent_server, &"aso".into(), &frame, &"agent-server".into()).unwrap();
}

#[test]
fn relayed_parent_request_reaches_the_remote_childs_direct_parent_agent() {
    let (_aso_dir, aso) = temp();
    let (_server_dir, agent_server) = temp();
    let (aso, agent_server) = (JsString::from(aso), JsString::from(agent_server));
    seed_remote_child_tree(&agent_server, "running");
    let foreman = RuntimeMailboxAddress {
        session_id: "foreman-session".into(),
        agent_id: Some("agent_277".into()),
    };
    register_runtime_mailbox_listener(&agent_server, &foreman, std::process::id(), None, Default::default()).unwrap();
    relay_parent_request(&aso, &agent_server);
    let rows = list_runtime_mailbox_messages(&agent_server).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].recipient.session_id, "foreman-session");
    assert_eq!(rows[0].recipient.agent_id, Some("agent_277".into()));
    assert_eq!(rows[0].sender.agent_id, Some("agent_351".into()));
    assert_eq!(rows[0].sender_host, Some("aso".into()));
    assert_eq!(rows[0].kind, RuntimeMailboxMessageKind::ParentRequest);
    assert_eq!(rows[0].body, "report\nready");
}

#[test]
fn relayed_parent_request_to_an_ended_parent_is_refused_back_to_the_sender() {
    let (_aso_dir, aso) = temp();
    let (_server_dir, agent_server) = temp();
    let (aso, agent_server) = (JsString::from(aso), JsString::from(agent_server));
    seed_remote_child_tree(&agent_server, "completed");
    relay_parent_request(&aso, &agent_server);
    assert_eq!(list_runtime_mailbox_messages(&agent_server).unwrap().len(), 1);
    let notice = next_relay_mailbox(&agent_server, &"aso".into(), None).unwrap().unwrap();
    let field = |name: &str| notice.data[name].clone();
    assert_eq!(field("recipientSessionId"), pi_js_compat::js_json!("remote-session"));
    assert_eq!(field("recipientAgentId"), pi_js_compat::js_json!("agent_351"));
    assert_eq!(field("kind"), pi_js_compat::js_json!("system"));
    assert_eq!(
        field("body"),
        pi_js_compat::js_json!(
            "Not delivered: your contact_parent message reached host agent-server but parent agent agent_277 of agent_351 is not running."
        )
    );
}
