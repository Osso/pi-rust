//! Device commands routed through a hub to a spoke, and the shared CLI ask store.

use super::*;

pub(super) async fn assert_spoke_cannot_administer_hub(hub: &RealDaemonFixture) {
    let socket = UnixStream::connect(hub.path("runtime/pi/server.sock")).await.unwrap();
    let mut link = BufReader::new(socket);
    let hello = json!({"type":"link_hello","version":1,"hostId":"untrusted-spoke","serverInstanceId":"fixture"});
    link.get_mut().write_all(format!("{hello}\n").as_bytes()).await.unwrap();
    daemon_event(&mut link, |frame| frame["type"] == "link_hello_ack").await;
    let request = json!({"type":"link_request","frame":{"type":"list_devices","id":"spoke-admin"}});
    link.get_mut()
        .write_all(format!("{request}\n").as_bytes())
        .await
        .unwrap();
    let reply = daemon_event(&mut link, |frame| frame["type"] == "link_reply").await;
    assert_failure(&reply["frame"], &json!("spoke-admin"), "list_devices", "not_allowed");
}

#[tokio::test]
async fn device_listener_routes_remote_commands_and_admin_events_and_shares_cli_ask_store() {
    let hub = RealDaemonFixture::new();
    let spoke = RealDaemonFixture::new();
    let hub_addr = reserve_address();
    let mut hub_settings = settings(hub_addr);
    hub_settings["hub"] = json!("test-hub");
    write_settings(&hub, hub_settings);
    let (mut hub_server, mut admin) = start_host(&hub, "test-hub").await;
    assert_spoke_cannot_administer_hub(&hub).await;
    let key = DeviceKey::fixture();
    let hub_device = device_client(hub_addr);
    assert_eq!(
        signed(&hub_device, &key, hello("hub-pending", 1)).await["error"]["code"],
        "device_not_approved"
    );
    assert_failure(
        &signed(&hub_device, &key, conversation_request("unapproved-conversation", 11)).await,
        &json!("unapproved-conversation"),
        "get_session_conversation",
        "device_not_approved",
    );
    approve(&mut admin, TEST_FINGERPRINT).await;
    let mut machines = hello("machines", 2);
    machines["type"] = json!("list_machines");
    assert_eq!(
        daemon_data(signed(&hub_device, &key, machines).await)["machines"][0]["hostId"],
        "test-hub"
    );

    let spoke_addr = reserve_address();
    let mut spoke_settings = settings(spoke_addr);
    spoke_settings["hub"] = json!("test-hub");
    spoke_settings["hubCommand"] = json!([
        "env",
        format!("XDG_RUNTIME_DIR={}", hub.path("runtime").display()),
        env!("CARGO_BIN_EXE_pi"),
        "server",
        "--link"
    ]);
    write_settings(&spoke, spoke_settings);
    spoke.seed_ended_session("on-spoke");
    let (mut spoke_server, _) = start_host(&spoke, "test-spoke").await;
    poll_signed(
        &hub_device,
        &key,
        command("spoke-online", 8, "list_machines"),
        |reply| {
            let machines = reply["data"]["machines"].as_array().unwrap();
            machines
                .iter()
                .any(|machine| machine["hostId"] == "test-spoke" && machine["status"] == "online")
        },
    )
    .await;

    assert_spoke_questions_dispatch(&spoke, &hub_device, &key).await;
    assert_spoke_approval_through_hub(&mut admin, spoke_addr, &key).await;
    assert_asked_entries_match_cli(&hub, &mut admin, &hub_device, &key).await;
    spoke.stop(&mut spoke_server).await;
    hub.stop(&mut hub_server).await;
}

pub(super) async fn assert_spoke_questions_dispatch(
    spoke: &RealDaemonFixture,
    hub_device: &DeviceClient,
    key: &DeviceKey,
) {
    let mut sessions = hello("sessions", 3);
    sessions["type"] = json!("list_sessions");
    sessions["hostId"] = json!("test-spoke");
    let result = signed(hub_device, key, sessions).await;
    assert_eq!(result["hostId"], "test-spoke");
    assert_eq!(daemon_data(result)["sessions"][0]["sessionId"], "on-spoke");
    let mut conversation = conversation_request("conversation", 12);
    conversation["hostId"] = json!("test-spoke");
    let result = signed(hub_device, key, conversation).await;
    assert_eq!(result["hostId"], "test-spoke");
    assert_eq!(
        daemon_data(result),
        json!({"messages":[{"role":"user","text":"Fixture prompt"},{"role":"assistant","text":"Done."}],"nextBefore":null})
    );
    let mut questions = hello("questions", 4);
    questions["type"] = json!("list_questions");
    questions["hostId"] = json!("test-spoke");
    let result = signed(hub_device, key, questions).await;
    assert_eq!(result["hostId"], "test-spoke");
    assert_eq!(daemon_data(result)["questions"], json!([]));

    spoke.seed_ended_session("new-on-spoke");
    let mut sessions = command("new-sessions", 9, "list_sessions");
    sessions["hostId"] = json!("test-spoke");
    let result = poll_signed(hub_device, key, sessions, |reply| {
        let sessions = reply["data"]["sessions"].as_array().unwrap();
        sessions.iter().any(|session| session["sessionId"] == "new-on-spoke")
    })
    .await;
    assert_eq!(result["hostId"], "test-spoke");
    let agent_question = seed_inbox_question(spoke);
    let mut questions = command("new-questions", 10, "list_questions");
    questions["hostId"] = json!("test-spoke");
    let result = poll_signed(hub_device, key, questions, |reply| {
        let questions = reply["data"]["questions"].as_array().unwrap();
        questions
            .iter()
            .any(|question| question["questionId"] == agent_question)
    })
    .await;
    assert_eq!(result["hostId"], "test-spoke");
    let mut answer = hello("answer", 7);
    answer["type"] = json!("answer_question");
    answer["hostId"] = json!("test-spoke");
    answer["questionId"] = json!(agent_question);
    answer["answers"] = json!({"Is the page open?":"Yes"});
    let result = signed(hub_device, key, answer).await;
    assert_eq!(result["hostId"], "test-spoke");
    assert_eq!(
        daemon_data(result)["question"]["answers"],
        json!({"Is the page open?":"Yes"})
    );
}

/// A device conversation read of the spoke's seeded session.
fn conversation_request(id: &str, nonce: u32) -> Value {
    let mut request = command(id, nonce, "get_session_conversation");
    request["sessionId"] = json!("on-spoke");
    request
}

pub(super) async fn assert_spoke_approval_through_hub(
    admin: &mut BufReader<UnixStream>,
    spoke_addr: SocketAddr,
    key: &DeviceKey,
) {
    let list = daemon_request(
        admin,
        json!({"type":"list_device_requests","id":"remote-list","hostId":"test-spoke"}),
    )
    .await;
    assert_eq!(list["hostId"], "test-spoke");
    assert_eq!(daemon_data(list), json!({"requests":[]}));
    let spoke_device = device_client(spoke_addr);
    assert_eq!(
        signed(&spoke_device, key, hello("spoke-pending", 1)).await["error"]["code"],
        "device_not_approved"
    );
    let event = pending_event(admin).await;
    assert_eq!(event["hostId"], "test-spoke");
    assert_eq!(event["requests"][0]["fingerprint"], TEST_FINGERPRINT);
    let mut refresh = hello("spoke-refresh", 3);
    refresh["device"] = json!("Spoke phone");
    assert_eq!(
        signed(&spoke_device, key, refresh).await["error"]["code"],
        "device_not_approved"
    );
    let refresh = pending_event(admin).await;
    assert_eq!(refresh["hostId"], "test-spoke");
    assert_eq!(refresh["requests"][0]["device"], "Spoke phone");
    let approval = daemon_request(
        admin,
        json!({"type":"approve_device","id":"approve-spoke","hostId":"test-spoke","fingerprint":TEST_FINGERPRINT}),
    )
    .await;
    assert_eq!(approval["hostId"], "test-spoke");
    assert_eq!(daemon_data(approval), json!({}));
    assert_eq!(
        daemon_data(signed(&spoke_device, key, hello("spoke-approved", 2)).await)["hostId"],
        "test-spoke"
    );
}

pub(super) async fn assert_asked_entries_match_cli(
    hub: &RealDaemonFixture,
    admin: &mut BufReader<UnixStream>,
    hub_device: &DeviceClient,
    key: &DeviceKey,
) {
    let mut ask = hello("ask", 5);
    ask["type"] = json!("ask_question");
    ask["hostId"] = json!("test-spoke");
    ask["sessionId"] = json!("on-spoke");
    ask["text"] = json!("  Which page was open?  ");
    let result = signed(hub_device, key, ask).await;
    assert!(result.get("hostId").is_none(), "ask writes to the local question store");
    let reference = daemon_data(result)["ref"].clone();
    assert!(reference.as_str().unwrap().starts_with('u'));
    let local_agent_question = seed_inbox_question(hub);
    let mut list = hello("asked", 6);
    list["type"] = json!("list_asked_questions");
    let result = daemon_data(signed(hub_device, key, list).await);
    assert_eq!(
        result,
        daemon_data(daemon_request(admin, json!({"type":"list_asked_questions","id":"socket-asked"})).await)
    );
    let cli = hub.server_command();
    // Reuse the same CLI environment but replace the server subcommand.
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .envs(
            cli.as_std()
                .get_envs()
                .filter_map(|(key, value)| value.map(|value| (key, value))),
        )
        .current_dir(hub.path("work"))
        .args(["control", "questions", "list", "--json"])
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let entries: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        entries
            .iter()
            .any(|entry| entry["direction"] == "agent" && entry["ref"] == local_agent_question)
    );
    let user_entries: Vec<_> = entries
        .into_iter()
        .filter(|entry| entry["direction"] == "user")
        .collect();
    assert_eq!(result["entries"], json!(user_entries));
    assert_eq!(user_entries[0]["ref"], reference);
    assert_eq!(user_entries[0]["question"], "Which page was open?");
    assert_eq!(
        user_entries[0]["session"],
        json!({"sessionId":"on-spoke","host":"test-spoke"})
    );
}
