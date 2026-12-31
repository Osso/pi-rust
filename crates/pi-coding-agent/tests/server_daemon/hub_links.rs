//! Hub and spoke links: duplicates, questions, directory routing, and remote grants.

use super::*;

#[tokio::test]
async fn hub_acknowledges_one_link_and_rejects_a_live_duplicate_host() {
    let runtime = tempfile::tempdir().expect("runtime directory");
    let agent_dir = tempfile::tempdir().expect("agent directory");
    let state_dir = tempfile::tempdir().expect("state directory");
    let home = tempfile::tempdir().expect("home directory");
    let host_id = "server-daemon-hub-host";
    let socket_path = runtime.path().join("pi/server.sock");
    std::fs::write(
        agent_dir.path().join("settings.json"),
        serde_json::json!({"server":{"hub":host_id}}).to_string(),
    )
    .expect("write hub settings");
    let agent_env = pi_coding_agent::config::env_agent_dir();
    let state_env = pi_coding_agent::config::env_state_dir();
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .arg("server")
        .env("XDG_RUNTIME_DIR", runtime.path())
        .env("PI_SERVER_HOST_ID", host_id)
        .env(&agent_env, agent_dir.path())
        .env(&state_env, state_dir.path())
        .env("HOME", home.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("hub server starts");
    let dashboard_stream = connect_to_starting_daemon(&mut server, &socket_path).await;
    let mut dashboard = subscribe_hub_dashboard(dashboard_stream).await;
    let hello = parse_lossless(
        r#"{"type":"link_hello","version":1,"hostId":"spoke-host","serverInstanceId":"spoke-instance"}"#,
    )
    .expect("link hello is valid JSON");
    let stream = UnixStream::connect(&socket_path)
        .await
        .expect("hub accepts a spoke socket");
    let mut first = tokio::io::BufReader::new(stream);
    first
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&hello)).as_bytes())
        .await
        .expect("first link hello writes");
    let first_frame = read_socket_frame(&mut first).await;
    let second_frame = read_socket_frame(&mut first).await;
    let ack = read_socket_frame(&mut first).await;
    assert_eq!(
        first_frame.get("type").and_then(JsValue::as_string),
        Some(&"list_sessions".into())
    );
    assert_eq!(
        second_frame.get("type").and_then(JsValue::as_string),
        Some(&"list_questions".into())
    );
    assert_eq!(
        stringify_lossless(&ack),
        r#"{"type":"link_hello_ack","version":1,"hostId":"server-daemon-hub-host"}"#
    );
    let machine_event = read_socket_frame(&mut dashboard).await;
    assert_eq!(
        machine_event.get("type").and_then(JsValue::as_string),
        Some(&"machine_updated".into())
    );
    assert_eq!(
        machine_event
            .get("machine")
            .and_then(|machine| machine.get("hostId"))
            .and_then(JsValue::as_string),
        Some(&"spoke-host".into())
    );
    let session_event = parse_lossless(
        r#"{"type":"session_updated","revision":1,"session":{"sessionId":"session-1","status":"running"},"client":"hub"}"#,
    )
    .expect("session event is valid JSON");
    first
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(&session_event)).as_bytes())
        .await
        .expect("spoke session event writes");
    let published = read_socket_frame(&mut dashboard).await;
    assert_eq!(
        published.get("type").and_then(JsValue::as_string),
        Some(&"session_updated".into())
    );
    assert_eq!(
        published.get("hostId").and_then(JsValue::as_string),
        Some(&"spoke-host".into())
    );

    assert_link_rejection(&socket_path, &hello, "hub accepts a second socket", "duplicate link hello writes", r#"{"type":"link_hello_rejected","error":{"code":"duplicate_host","message":"A live link already exists for spoke-host"}}"#).await;

    let invalid = parse_lossless(
        r#"{"type":"link_hello","version":2,"hostId":"other-host","serverInstanceId":"other-instance"}"#,
    )
    .expect("invalid-version link hello is valid JSON");
    assert_link_rejection(&socket_path, &invalid, "hub accepts an invalid link request", "invalid link hello writes", r#"{"type":"link_hello_rejected","error":{"code":"invalid_link_hello","message":"version 1, hostId, and serverInstanceId are required; home is a string"}}"#).await;

    let self_link = parse_lossless(format!(
        r#"{{"type":"link_hello","version":1,"hostId":"{host_id}","serverInstanceId":"self-instance"}}"#
    ))
    .expect("self-link hello is valid JSON");
    assert_link_rejection(&socket_path, &self_link, "hub accepts a self-link request", "self-link hello writes", r#"{"type":"link_hello_rejected","error":{"code":"invalid_link_hello","message":"A spoke cannot use the hub's host ID"}}"#).await;
    drop(first);
    stop_server(&mut server, &socket_path).await;
}

pub(super) async fn subscribe_hub_dashboard(dashboard_stream: UnixStream) -> tokio::io::BufReader<UnixStream> {
    let mut dashboard = tokio::io::BufReader::new(dashboard_stream);
    for (id, kind) in [("machines", "list_machines"), ("sessions", "list_sessions")] {
        let request =
            parse_lossless(format!(r#"{{"id":"{id}","type":"{kind}"}}"#)).expect("hub list request is valid JSON");
        dashboard
            .get_mut()
            .write_all(format!("{}\n", stringify_lossless(&request)).as_bytes())
            .await
            .expect("hub list request writes");
        let response = read_socket_frame(&mut dashboard).await;
        assert_eq!(response.get("success").and_then(JsValue::as_bool), Some(true));
    }
    dashboard
}

#[cfg(target_os = "linux")]
pub(super) fn assert_machine_load(machine: &serde_json::Value) {
    for key in ["cpu", "memory"] {
        let value = machine["load"][key].as_f64().expect("load percentage is numeric");
        assert!(value.is_finite() && value.fract() == 0.0 && (0.0..=100.0).contains(&value));
    }
}

pub(super) async fn send_question_test_frame(client: &mut tokio::io::BufReader<UnixStream>, frame: &serde_json::Value) {
    client
        .get_mut()
        .write_all(format!("{frame}\n").as_bytes())
        .await
        .unwrap();
}

pub(super) async fn connect_question_spoke(
    hub: &RelayServerFixture,
) -> (tokio::io::BufReader<UnixStream>, serde_json::Value) {
    use serde_json::json;
    let mut spoke = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    let hello = json!({"type":"link_hello","version":1,"hostId":"question-spoke","serverInstanceId":"spoke-1"});
    send_question_test_frame(&mut spoke, &hello).await;
    let snapshot_request = daemon_event(&mut spoke, |frame| frame["type"] == "list_questions").await;
    daemon_event(&mut spoke, |frame| frame["type"] == "link_hello_ack").await;
    (spoke, snapshot_request)
}

pub(super) fn seed_remote_escalated_question(hub: &RelayServerFixture) -> String {
    use pi_coding_agent::core::session_control_db::{
        PostSupervisorRequestInput, SupervisorReplyRoute, SupervisorRequestKind, claim_next_supervisor_request,
        complete_supervisor_request, post_supervisor_request,
    };
    use serde_json::json;
    let db = hub.database();
    let route = SupervisorReplyRoute {
        session_id: "remote-session".into(),
        agent_id: None,
        request_id: "remote-tool".into(),
        host: Some("question-spoke".into()),
    };
    let stored = post_supervisor_request(
        &db,
        &PostSupervisorRequestInput {
            sender_session_id: "remote-session".into(),
            project_id: "test".into(),
            kind: SupervisorRequestKind::Question,
            payload: parse_lossless(json!({"questions":[{"question":"Which runner?"}],"blocking":true}).to_string())
                .unwrap()
                .into_object()
                .unwrap(),
            reply_to: Some(pi_js_compat::js_json::to_value(&route).unwrap()),
            deadline_at: "9999-12-31T23:59:59.999Z".into(),
        },
    )
    .unwrap();
    let claim = "test-claim".into();
    assert_eq!(claim_next_supervisor_request(&db, &claim).unwrap().unwrap().id, stored);
    complete_supervisor_request(
        &db,
        stored,
        &claim,
        &json!({"kind":"escalate","reason":"Ask the user"}).into(),
    )
    .unwrap();
    format!("a{stored}")
}

#[tokio::test]
async fn hub_lists_escalated_question_once_while_spoke_dialog_is_live() {
    use serde_json::json;

    let hub = RelayServerFixture::new();
    let mut server = hub.start("question-hub", "question-hub", None).await;
    let mut dashboard = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    let (mut spoke, snapshot_request) = connect_question_spoke(&hub).await;
    daemon_data(daemon_request(&mut dashboard, json!({"id":"subscribe","type":"list_questions"})).await);

    let dialog = json!({
        "questionId":"remote-session:fc95d933-5561-44d2-961b-59d0bb67d161",
        "sessionId":"remote-session","toolCallId":"remote-tool","state":"pending",
        "review":"supervisor","answerable":true,"blocking":true,
        "questions":[{"question":"Which runner?"}]
    });
    let snapshot = json!({"type":"response","id":snapshot_request["id"],"command":"list_questions","success":true,
        "data":{"questions":[dialog]}});
    send_question_test_frame(&mut spoke, &snapshot).await;
    daemon_event(&mut dashboard, |frame| {
        frame["type"] == "resync_required" && frame["scope"] == "questions"
    })
    .await;

    let stored_id = seed_remote_escalated_question(&hub);

    let mut dialog = dialog;
    dialog["review"] = json!("escalated");
    let update = json!({"type":"question_updated","revision":1,"client":"hub","question":dialog});
    send_question_test_frame(&mut spoke, &update).await;
    daemon_event(&mut dashboard, |frame| {
        frame["question"]["questionId"] == dialog["questionId"]
    })
    .await;
    let list_request = json!({"id":"live","type":"list_questions"});
    send_question_test_frame(&mut dashboard, &list_request).await;
    let listed = daemon_data(
        daemon_event(&mut dashboard, |frame| {
            assert_ne!(
                frame["question"]["questionId"], stored_id,
                "stored copy published while dialog is live"
            );
            frame["type"] == "response" && frame["id"] == "live"
        })
        .await,
    );
    let questions = listed["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 1, "{questions:?}");
    assert_eq!(questions[0]["questionId"], dialog["questionId"]);
    assert_eq!(questions[0]["hostId"], "question-spoke");

    dialog["state"] = json!("cancelled");
    let dismissed = json!({"type":"question_updated","revision":2,"client":"hub","question":dialog});
    send_question_test_frame(&mut spoke, &dismissed).await;
    let restored = daemon_event(&mut dashboard, |frame| {
        frame["type"] == "question_updated"
            && frame["question"]["questionId"] == stored_id
            && frame["question"]["state"] == "pending"
    })
    .await;
    assert_eq!(restored["question"]["answerable"], true);
    let listed = daemon_data(daemon_request(&mut dashboard, json!({"id":"gone","type":"list_questions"})).await);
    assert_eq!(listed["questions"].as_array().unwrap().len(), 1);
    assert_eq!(listed["questions"][0]["questionId"], stored_id);

    dialog["state"] = json!("pending");
    let reappeared = json!({"type":"question_updated","revision":3,"client":"hub","question":dialog});
    send_question_test_frame(&mut spoke, &reappeared).await;
    daemon_event(&mut dashboard, |frame| {
        frame["question"]["questionId"] == stored_id && frame["question"]["state"] == "cancelled"
    })
    .await;
    drop(spoke);
    daemon_event(&mut dashboard, |frame| {
        frame["question"]["questionId"] == stored_id && frame["question"]["state"] == "pending"
    })
    .await;
    let offline = daemon_data(daemon_request(&mut dashboard, json!({"id":"offline","type":"list_questions"})).await);
    let questions = offline["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2);
    assert_eq!(questions[0]["questionId"], stored_id);
    assert_eq!(questions[1]["questionId"], dialog["questionId"]);
    assert_eq!(questions[1]["stale"], true);

    let (mut spoke, snapshot_request) = connect_question_spoke(&hub).await;
    let reconnecting =
        daemon_data(daemon_request(&mut dashboard, json!({"id":"reconnecting","type":"list_questions"})).await);
    assert_eq!(
        reconnecting["questions"], offline["questions"],
        "old inventory stays stale until refreshed"
    );
    let snapshot = json!({"type":"response","id":snapshot_request["id"],"command":"list_questions","success":true,
        "data":{"questions":[dialog]}});
    send_question_test_frame(&mut spoke, &snapshot).await;
    daemon_event(&mut dashboard, |frame| {
        frame["question"]["questionId"] == stored_id && frame["question"]["state"] == "cancelled"
    })
    .await;
    let refreshed =
        daemon_data(daemon_request(&mut dashboard, json!({"id":"refreshed","type":"list_questions"})).await);
    assert_eq!(refreshed["questions"].as_array().unwrap().len(), 1);
    assert_eq!(refreshed["questions"][0]["questionId"], dialog["questionId"]);
    assert_eq!(refreshed["questions"][0]["stale"], false);
    drop(spoke);
    stop_server(&mut server, &hub.socket()).await;
}

#[tokio::test]
async fn hub_lists_secret_prompts_of_online_spokes_only() {
    use serde_json::json;

    let hub = RelayServerFixture::new();
    let mut server = hub.start("question-hub", "question-hub", None).await;
    let mut dashboard = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    let (mut spoke, snapshot_request) = connect_question_spoke(&hub).await;
    daemon_data(daemon_request(&mut dashboard, json!({"id":"subscribe","type":"list_questions"})).await);
    let is_update = |frame: &serde_json::Value| frame["type"] == "secret_prompts_updated";

    let prompt = |dialog: &str| {
        json!({"sessionId":"remote-session","dialogId":dialog,"title":"Passphrase",
        "createdAt":"2026-12-24T19:00:00.000Z"})
    };
    let tagged = |dialog: &str| {
        let mut prompt = prompt(dialog);
        prompt["hostId"] = json!("question-spoke");
        prompt
    };
    let snapshot = json!({"type":"response","id":snapshot_request["id"],"command":"list_questions","success":true,
        "data":{"questions":[],"secretPrompts":[prompt("first")]}});
    send_question_test_frame(&mut spoke, &snapshot).await;
    let listed = daemon_event(&mut dashboard, is_update).await;
    assert_eq!(listed["secretPrompts"], json!([tagged("first")]));

    let update = json!({"type":"secret_prompts_updated","revision":7,"client":"hub",
        "secretPrompts":[prompt("first"),prompt("second")]});
    send_question_test_frame(&mut spoke, &update).await;
    let changed = daemon_event(&mut dashboard, is_update).await;
    assert_eq!(changed["secretPrompts"], json!([tagged("first"), tagged("second")]));
    let all = daemon_data(daemon_request(&mut dashboard, json!({"id":"all","type":"list_questions"})).await);
    assert_eq!(all["secretPrompts"], changed["secretPrompts"]);
    assert_eq!(all["revision"], changed["revision"]);

    drop(spoke);
    let offline = daemon_event(&mut dashboard, is_update).await;
    assert_eq!(offline["secretPrompts"], json!([]));
    stop_server(&mut server, &hub.socket()).await;
}

/// Incident: a phone answered a spoke dialog, then saw the stored escalation `a{id}` for the same
/// tool call as a new pending question (with a new push) until the spoke's relayed cancellation
/// resolved it on the hub.
#[tokio::test]
async fn hub_hides_stored_escalation_after_spoke_dialog_is_answered() {
    use pi_coding_agent::core::session_control_db::{SupervisorReplyRoute, cancel_supervisor_request_by_route};
    use serde_json::json;

    let hub = RelayServerFixture::new();
    let mut server = hub.start("question-hub", "question-hub", None).await;
    let mut phone = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    let (mut spoke, snapshot_request) = connect_question_spoke(&hub).await;
    daemon_data(daemon_request(&mut phone, json!({"id":"subscribe","type":"list_questions"})).await);
    daemon_data(daemon_request(&mut phone, json!({"id":"machines","type":"list_machines"})).await);
    let stored_id = seed_remote_escalated_question(&hub);
    let dialog = json!({
        "questionId":"remote-session:dialog-1","sessionId":"remote-session","toolCallId":"remote-tool",
        "state":"pending","review":"escalated","answerable":true,"blocking":true,
        "questions":[{"question":"Which runner?"}]
    });
    let snapshot = json!({"type":"response","id":snapshot_request["id"],"command":"list_questions","success":true,
        "data":{"questions":[dialog]}});
    send_question_test_frame(&mut spoke, &snapshot).await;
    daemon_event(&mut phone, |frame| {
        frame["type"] == "resync_required" && frame["scope"] == "questions"
    })
    .await;

    let answer = json!({"id":"answer","type":"answer_question","hostId":"question-spoke",
        "questionId":dialog["questionId"],"answers":{"Which runner?":"vitest"}});
    send_question_test_frame(&mut phone, &answer).await;
    answer_forwarded_dialog(&mut spoke, &dialog).await;

    let no_stored_pending = |frame: &serde_json::Value| {
        assert!(
            !(frame["question"]["questionId"] == stored_id && frame["question"]["state"] == "pending"),
            "stored escalation reappeared as a new pending question: {frame}"
        );
    };
    let (mut responded, mut relayed) = (false, false);
    daemon_event(&mut phone, |frame| {
        no_stored_pending(frame);
        responded |= frame["type"] == "response" && frame["id"] == "answer" && frame["success"] == true;
        relayed |= frame["type"] == "question_updated" && frame["question"]["state"] == "answered";
        responded && relayed
    })
    .await;
    assert_lists_no_questions(&mut phone, "after-answer", no_stored_pending).await;

    // The link drops before the relayed cancellation (report from Pi Android, 2026-12-31).
    drop(spoke);
    daemon_event(&mut phone, |frame| {
        no_stored_pending(frame);
        frame["type"] == "machine_updated" && frame["machine"]["status"] == "offline"
    })
    .await;
    assert_lists_no_questions(&mut phone, "offline", no_stored_pending).await;
    let (mut spoke, snapshot_request) = connect_question_spoke(&hub).await;
    let snapshot = json!({"type":"response","id":snapshot_request["id"],"command":"list_questions","success":true,
        "data":{"questions":[]}});
    send_question_test_frame(&mut spoke, &snapshot).await;
    daemon_event(&mut phone, |frame| {
        no_stored_pending(frame);
        frame["type"] == "resync_required" && frame["scope"] == "questions"
    })
    .await;
    assert_lists_no_questions(&mut phone, "reconnected", no_stored_pending).await;

    // The spoke's relayed cancellation records the local answer on the hub.
    let route = SupervisorReplyRoute {
        session_id: "remote-session".into(),
        agent_id: None,
        request_id: "remote-tool".into(),
        host: Some("question-spoke".into()),
    };
    let answers = pi_js_compat::js_json::parse_lossless(json!({"Which runner?":"vitest"}).to_string())
        .unwrap()
        .into_object()
        .unwrap();
    assert!(
        cancel_supervisor_request_by_route(hub.database(), &route, &"answered".into(), Some(&answers), &[]).unwrap()
    );
    assert_lists_no_questions(&mut phone, "resolved", no_stored_pending).await;
    drop(spoke);
    stop_server(&mut server, &hub.socket()).await;
}

/// Acts as the spoke server: accepts the forwarded `answer_question` and publishes the answered dialog.
async fn answer_forwarded_dialog(spoke: &mut tokio::io::BufReader<UnixStream>, dialog: &serde_json::Value) {
    use serde_json::json;
    let forwarded = daemon_event(spoke, |frame| frame["type"] == "answer_question").await;
    let mut answered = dialog.clone();
    answered["state"] = json!("answered");
    answered["answerable"] = json!(false);
    answered["answers"] = forwarded["answers"].clone();
    answered["answeredBy"] = json!("user");
    answered["delivery"] = json!("accepted");
    let response = json!({"type":"response","id":forwarded["id"],"client":forwarded["client"],
        "command":"answer_question","success":true,"data":{"question":answered,"delivery":"accepted"}});
    send_question_test_frame(spoke, &response).await;
    let update = json!({"type":"question_updated","revision":1,"client":"hub","question":answered});
    send_question_test_frame(spoke, &update).await;
}

pub(super) async fn assert_lists_no_questions(
    client: &mut tokio::io::BufReader<UnixStream>,
    id: &str,
    check_event: impl Fn(&serde_json::Value),
) {
    let list = serde_json::json!({"id":id,"type":"list_questions"});
    send_question_test_frame(client, &list).await;
    let listed = daemon_event(client, |frame| {
        check_event(frame);
        frame["type"] == "response" && frame["id"] == id
    })
    .await;
    assert_eq!(daemon_data(listed)["questions"], serde_json::json!([]));
}

#[tokio::test]
async fn hub_reports_machine_home_and_routes_directory_listing_to_spoke() {
    let hub = RelayServerFixture::new();
    let spoke = RelayServerFixture::new();
    let hub_home = hub.path("home");
    std::fs::create_dir_all(hub_home.join("Alpha")).expect("create hub directory");
    std::fs::write(hub_home.join(".profile"), "").expect("create hub hidden file");
    std::fs::create_dir_all(hub_home.join("beta")).expect("create hub directory");
    let spoke_home = spoke.path("home");
    std::fs::create_dir_all(spoke_home.join("spoke-project")).expect("create spoke directory");
    std::fs::write(spoke_home.join("spoke.txt"), "").expect("create spoke file");

    let mut hub_server = hub.start("home-hub", "home-hub", None).await;
    let mut dashboard = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    let hello = daemon_request(
        &mut dashboard,
        serde_json::json!({"id":"hello","type":"hello","version":1}),
    )
    .await;
    assert_eq!(hello["data"]["home"], hub_home.to_string_lossy().as_ref());
    let machines = daemon_data(
        daemon_request(
            &mut dashboard,
            serde_json::json!({"id":"machines-before","type":"list_machines"}),
        )
        .await,
    );
    assert_eq!(machines["machines"][0]["home"], hub_home.to_string_lossy().as_ref());
    #[cfg(target_os = "linux")]
    assert_machine_load(&machines["machines"][0]);

    let mut spoke_server = spoke.start("home-spoke", "home-hub", Some(&hub.path("runtime"))).await;
    let online_event = daemon_event(&mut dashboard, |event| {
        event["type"] == "machine_updated"
            && event["machine"]["hostId"] == "home-spoke"
            && (cfg!(target_os = "linux") == event["machine"]["load"].is_object())
    })
    .await;
    assert_eq!(online_event["machine"]["status"], "online");
    assert_eq!(online_event["machine"]["home"], spoke_home.to_string_lossy().as_ref());
    #[cfg(target_os = "linux")]
    assert_machine_load(&online_event["machine"]);

    let local_listing = daemon_data(
        daemon_request(
            &mut dashboard,
            serde_json::json!({
                "id":"local-listing",
                "type":"list_directory",
                "path":hub_home.to_string_lossy().as_ref()
            }),
        )
        .await,
    );
    assert_eq!(
        local_listing["entries"],
        serde_json::json!([
            {"name":".profile","dir":false},
            {"name":"Alpha","dir":true},
            {"name":"beta","dir":true}
        ])
    );

    let remote_listing = daemon_request(
        &mut dashboard,
        serde_json::json!({
            "id":"remote-listing",
            "type":"list_directory",
            "hostId":"home-spoke",
            "path":spoke_home.to_string_lossy().as_ref()
        }),
    )
    .await;
    assert_eq!(remote_listing["success"], true, "{remote_listing}");
    assert_eq!(remote_listing["hostId"], "home-spoke");
    assert_eq!(
        remote_listing["data"]["entries"],
        serde_json::json!([
            {"name":"spoke-project","dir":true},
            {"name":"spoke.txt","dir":false}
        ])
    );

    stop_server(&mut spoke_server, &spoke.socket()).await;
    let offline_event = daemon_event(&mut dashboard, |event| {
        event["type"] == "machine_updated"
            && event["machine"]["hostId"] == "home-spoke"
            && event["machine"]["status"] == "offline"
    })
    .await;
    assert_eq!(offline_event["machine"]["home"], spoke_home.to_string_lossy().as_ref());
    assert!(offline_event["machine"].get("load").is_none());
    let offline_machines = daemon_data(
        daemon_request(
            &mut dashboard,
            serde_json::json!({"id":"machines-after","type":"list_machines"}),
        )
        .await,
    );
    let spoke_machine = offline_machines["machines"]
        .as_array()
        .and_then(|machines| machines.iter().find(|machine| machine["hostId"] == "home-spoke"))
        .expect("offline spoke remains listed");
    assert_eq!(spoke_machine["status"], "offline");
    assert_eq!(spoke_machine["home"], spoke_home.to_string_lossy().as_ref());
    assert!(spoke_machine.get("load").is_none());
    stop_server(&mut hub_server, &hub.socket()).await;
}

#[tokio::test]
async fn hub_keeps_legacy_spoke_online_until_hello_replies_stop() {
    use serde_json::json;
    use tokio::time::{Instant, timeout, timeout_at};

    const SPOKE_HOST: &str = "question-spoke";
    const IDLE_TIMEOUT: Duration = Duration::from_secs(20);

    let hub = RelayServerFixture::new();
    let mut server = hub.start("legacy-spoke-hub", "legacy-spoke-hub", None).await;
    let mut dashboard = subscribe_hub_dashboard(UnixStream::connect(hub.socket()).await.unwrap()).await;
    let mut requester = tokio::io::BufReader::new(UnixStream::connect(hub.socket()).await.unwrap());
    let linked_at = Instant::now();
    let (mut spoke, _) = connect_question_spoke(&hub).await;

    timeout(Duration::from_secs(35), async {
        // Five probes at five-second intervals take the link past its idle timeout.
        for _ in 0..5 {
            let probe = daemon_event(&mut spoke, |frame| frame["type"] == "hello").await;
            assert_eq!(probe["client"], "hub", "{probe}");
            assert_eq!(probe["version"], 1, "{probe}");
            send_question_test_frame(
                &mut spoke,
                &json!({"type":"response","id":probe["id"],"command":"hello","success":true,"data":{"version":1}}),
            )
            .await;
        }
    })
    .await
    .expect("hub sends periodic v1 hello probes to the legacy spoke");
    assert!(linked_at.elapsed() > IDLE_TIMEOUT);

    // Keep the socket open but send no more frames from the spoke.
    let offline_deadline = Instant::now() + Duration::from_secs(25);
    timeout_at(offline_deadline, async {
        let machines = daemon_data(daemon_request(&mut requester, json!({"id":"online","type":"list_machines"})).await);
        let machine = machines["machines"]
            .as_array()
            .and_then(|machines| machines.iter().find(|machine| machine["hostId"] == SPOKE_HOST))
            .expect("hub still lists the spoke after the heartbeat replies");
        assert_eq!(machine["status"], "online", "{machine}");

        let request = json!({"id":"pending","type":"list_directory","hostId":SPOKE_HOST,"path":"/tmp"});
        send_question_test_frame(&mut requester, &request).await;
        daemon_event(&mut spoke, |frame| {
            frame["type"] == "list_directory" && frame["path"] == request["path"]
        })
        .await;

        let response = daemon_response(&mut requester, &request["id"]).await;
        assert_eq!(response["command"], "list_directory", "{response}");
        assert_eq!(response["success"], false, "{response}");
        assert_eq!(response["error"]["code"], "machine_offline", "{response}");

        daemon_event(&mut dashboard, |event| {
            event["type"] == "machine_updated"
                && event["machine"]["hostId"] == SPOKE_HOST
                && event["machine"]["status"] == "offline"
        })
        .await;
    })
    .await
    .expect("silence fails the pending request and notifies the existing subscriber");
    stop_server(&mut server, &hub.socket()).await;
}

#[tokio::test]
async fn hub_renames_unloaded_spoke_session_and_resume_keeps_name() {
    use serde_json::json;

    let hub_host = "rename-hub";
    let spoke_host = "rename-spoke";
    let session_id = "unloaded-rename";
    let new_name = "Renamed on the spoke";
    let hub = RelayServerFixture::new();
    let spoke = RealDaemonFixture::new();
    spoke.seed_ended_session(session_id);
    std::fs::write(spoke.path("work/shot.png"), read_session_file::PNG).unwrap();
    let runtime = format!("XDG_RUNTIME_DIR={}", hub.path("runtime").display());
    let link = ["env", &runtime, env!("CARGO_BIN_EXE_pi"), "server", "--link"];
    spoke.set_server_settings(json!({"hub":hub_host,"hubCommand":link}));
    let spawn_spoke = || {
        spoke
            .server_command()
            .env("PI_SERVER_HOST_ID", spoke_host)
            .spawn()
            .unwrap()
    };
    let machine_status = |status| {
        move |event: &serde_json::Value| {
            event["type"] == "machine_updated"
                && event["machine"]["hostId"] == spoke_host
                && event["machine"]["status"] == status
        }
    };
    let mut hub_server = hub.start(hub_host, hub_host, None).await;
    let stream = UnixStream::connect(hub.socket()).await.unwrap();
    let mut dashboard = subscribe_hub_dashboard(stream).await;
    let mut spoke_server = spawn_spoke();
    daemon_event(&mut dashboard, machine_status("online")).await;

    let resume = json!({"id":"resume","type":"start_session","hostId":spoke_host,
        "resumeSessionId":session_id,"cwd":spoke.path("work")});
    let live = daemon_data(daemon_request(&mut dashboard, resume.clone()).await);
    let unload = json!({"id":"unload","type":"unload_session","hostId":spoke_host,
        "sessionId":session_id,"runtimeInstanceId":live["session"]["runtimeInstanceId"]});
    let before = daemon_data(daemon_request(&mut dashboard, unload).await);
    let session = &before["session"];
    assert_eq!(session["sessionId"], session_id, "{before}");
    assert_eq!(session["unloaded"], true, "{session}");
    assert!(session["name"].is_null(), "{session}");

    let mut read = read_session_file::read_request(session_id, "shot.png");
    read["hostId"] = json!(spoke_host);
    let reply = daemon_request(&mut dashboard, read).await;
    assert_eq!(reply["hostId"], spoke_host, "{reply}");
    assert_eq!(daemon_data(reply)["data"], read_session_file::PNG_BASE64);
    let mut write = write_session_file::write_request(session_id, "mail.eml", b"mail");
    write["hostId"] = json!(spoke_host);
    let reply = daemon_request(&mut dashboard, write).await;
    assert_eq!(reply["hostId"], spoke_host, "{reply}");
    let stored = daemon_data(reply)["path"].as_str().unwrap().to_owned();
    assert_eq!(std::fs::read(stored).unwrap(), b"mail");

    let rename =
        |id: &str, name| json!({"id":"rename","type":"rename_session","hostId":spoke_host,"sessionId":id,"name":name});
    let reply = daemon_request(&mut dashboard, rename(session_id, json!(new_name))).await;
    assert_eq!(reply["hostId"], spoke_host, "{reply}");
    assert_eq!(daemon_data(reply), json!({"sessionId":session_id,"name":new_name}));

    for (request, code, message) in [
        (
            rename(session_id, json!(42)),
            "invalid_request",
            "name must be a string",
        ),
        (
            rename("missing", json!("Unused")),
            "not_found",
            "Session is not in the session directory",
        ),
    ] {
        let reply = daemon_request(&mut dashboard, request).await;
        assert_eq!(reply["hostId"], spoke_host, "{reply}");
        assert_eq!(reply["success"], false, "{reply}");
        assert_eq!(reply["error"], json!({"code":code,"message":message}), "{reply}");
    }

    spoke.stop(&mut spoke_server).await;
    daemon_event(&mut dashboard, machine_status("offline")).await;
    assert_session_command_errors(
        &mut dashboard,
        [(
            rename(session_id, json!("Not sent")),
            "machine_offline",
            format!("Machine {spoke_host} is offline"),
        )],
    )
    .await;
    let mut spoke_server = spawn_spoke();
    daemon_event(&mut dashboard, machine_status("online")).await;

    // A host-targeted list reads the restarted spoke, not the hub's cached sessions.
    let list = json!({"id":"list","type":"list_sessions","hostId":spoke_host});
    let persisted = daemon_data(daemon_request(&mut dashboard, list).await);
    let session = &persisted["sessions"][0];
    assert_eq!(session["sessionId"], session_id, "{persisted}");
    assert_eq!(session["unloaded"], true, "{session}");
    assert_eq!(session["name"], new_name, "{session}");

    let resumed = daemon_data(daemon_request(&mut dashboard, resume).await);
    let session = &resumed["session"];
    assert_eq!(session["sessionId"], session_id, "{resumed}");
    assert_eq!(session["status"], "running", "{session}");
    assert_eq!(session["name"], new_name, "{session}");
    spoke.stop(&mut spoke_server).await;
    stop_server(&mut hub_server, &hub.socket()).await;
}

pub(super) async fn assert_link_rejection(
    socket_path: &std::path::Path,
    hello: &JsValue,
    connect_message: &str,
    write_message: &str,
    expected: &str,
) {
    let stream = UnixStream::connect(socket_path).await.expect(connect_message);
    let mut client = tokio::io::BufReader::new(stream);
    client
        .get_mut()
        .write_all(format!("{}\n", stringify_lossless(hello)).as_bytes())
        .await
        .expect(write_message);
    let rejected = read_socket_frame(&mut client).await;
    assert_eq!(stringify_lossless(&rejected), expected);
}

#[tokio::test]
async fn spoke_dispatches_a_final_prompt_before_client_closed_in_the_same_read() {
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let hub_runtime = fixture.path("hub");
    let listener = bind_test_daemon_socket(&hub_runtime);
    let settings_path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    settings["server"] = json!({
        "hub":"fake-hub", "hubCommand":[
            "env", format!("XDG_RUNTIME_DIR={}", hub_runtime.display()), env!("CARGO_BIN_EXE_pi"), "server", "--link"
        ]
    });
    std::fs::write(settings_path, settings.to_string()).unwrap();
    let (mut server, mut local) = fixture.start().await;
    let mut hub = tokio::io::BufReader::new(accept_test_daemon_socket(&listener).await);
    assert_eq!(
        read_socket_frame(&mut hub).await["type"].as_string().unwrap(),
        "link_hello"
    );
    hub.get_mut()
        .write_all(b"{\"type\":\"link_hello_ack\",\"version\":1,\"hostId\":\"fake-hub\"}\n")
        .await
        .unwrap();
    let session = start_daemon_session(&fixture, &mut local).await;
    let attached = daemon_request(
        &mut hub,
        json!({"client":"controller","callerPeer":"user","id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"}),
    )
    .await;
    assert_eq!(attached["client"], "controller");
    assert_eq!(daemon_data(attached)["mode"], "control");

    let prompt = json!({
        "client":"controller", "callerPeer":"user", "id":"final-prompt", "type":"session_rpc", "sessionId":session["sessionId"],
        "runtimeInstanceId":session["runtimeInstanceId"], "command":{"type":"prompt","message":"Spoke final prompt"},
    });
    let close = json!({"type":"client_closed","client":"controller"});
    hub.get_mut()
        .write_all(format!("{prompt}\n{close}\n").as_bytes())
        .await
        .unwrap();
    let reply = daemon_response(&mut hub, &prompt["id"]).await;
    assert_eq!(reply["client"], "controller");
    let data = daemon_data(reply);
    assert_eq!(data["response"]["command"], "prompt");
    assert_eq!(data["response"]["success"], true, "{data}");
    fixture.stop(&mut server).await;
}

pub(super) async fn start_grant_test_spoke(
    fixture: &RealDaemonFixture,
    allow: Option<bool>,
) -> (
    tokio::process::Child,
    tokio::io::BufReader<UnixStream>,
    tokio::io::BufReader<UnixStream>,
) {
    use serde_json::json;
    let hub_runtime = fixture.path("hub");
    let listener = bind_test_daemon_socket(&hub_runtime);
    let settings_path = fixture.path("agent/settings.json");
    let mut settings: serde_json::Value = serde_json::from_slice(&std::fs::read(&settings_path).unwrap()).unwrap();
    settings["server"] = json!({"hub":"fake-hub","hubCommand":["env",format!("XDG_RUNTIME_DIR={}",hub_runtime.display()),env!("CARGO_BIN_EXE_pi"),"server","--link"]});
    if let Some(allow) = allow {
        settings["server"]["allowRemoteExecution"] = json!(allow);
    }
    std::fs::write(settings_path, settings.to_string()).unwrap();
    let (server, local) = fixture.start().await;
    let mut hub = tokio::io::BufReader::new(accept_test_daemon_socket(&listener).await);
    assert_eq!(
        read_socket_frame(&mut hub).await["type"].as_string().unwrap(),
        "link_hello"
    );
    hub.get_mut()
        .write_all(b"{\"type\":\"link_hello_ack\",\"version\":1,\"hostId\":\"fake-hub\"}\n")
        .await
        .unwrap();
    (server, local, hub)
}

pub(super) async fn grant_test_start(
    client: &mut tokio::io::BufReader<UnixStream>,
    cwd: &Path,
    fields: serde_json::Value,
) -> serde_json::Value {
    use serde_json::json;
    let mut frame = json!({"id":"start","type":"start_session","cwd":cwd});
    frame
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    daemon_request(client, frame).await
}

pub(super) fn assert_grant_start_succeeded(response: serde_json::Value) {
    let session = daemon_data(response)["session"].clone();
    assert!(session["sessionId"].is_string());
    assert_eq!(session["owner"], "server");
    assert_eq!(session["status"], "running");
}

#[tokio::test]
async fn native_gap_remote_execution_defaults_to_allow_and_requires_issued_grant_when_disabled() {
    use pi_coding_agent::cli::server_remote_grants::{Grantee, RemoteGrantStore};
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let (mut server, mut local, mut hub) = start_grant_test_spoke(&fixture, Some(false)).await;
    let cwd = fixture.path("work");
    let host =
        daemon_data(daemon_request(&mut local, json!({"id":"hello","type":"hello","version":1})).await)["hostId"]
            .clone();
    let message = format!(
        "{} refuses remote tools and sub-agents (server.allowRemoteExecution is false)",
        host.as_str().unwrap()
    );
    let tool = json!({"client":"operator","callerPeer":"user","toolSession":true});
    let parent = json!({"client":"operator","callerPeer":"user","parent":{"hostId":"fake-hub","sessionId":"parent","agentId":"agent"}});
    for fields in [
        tool.clone(),
        parent.clone(),
        json!({"client":"operator","callerPeer":"user","toolSession":true,"grant":"unknown-fixture"}),
    ] {
        let response = grant_test_start(&mut hub, &cwd, fields).await;
        assert_eq!(
            response,
            json!({"type":"response","id":"start","command":"start_session","client":"operator","success":false,"error":{"code":"remote_execution_refused","message":message}})
        );
    }
    assert_grant_start_succeeded(grant_test_start(&mut local, &cwd, json!({"toolSession":true})).await);
    assert_grant_start_succeeded(
        grant_test_start(&mut hub, &cwd, json!({"client":"operator","callerPeer":"user"})).await,
    );
    let store = RemoteGrantStore::new(fixture.path("agent"));
    let token = store
        .issue_remote_grant(&Grantee {
            host_id: "fake-hub".into(),
            session_id: "parent".into(),
        })
        .unwrap();
    for mut fields in [tool, parent] {
        fields["grant"] = serde_json::to_value(&token).unwrap();
        assert_grant_start_succeeded(grant_test_start(&mut hub, &cwd, fields).await);
    }
    fixture.stop(&mut server).await;
    let fixture = RealDaemonFixture::new();
    let (mut server, _local, mut hub) = start_grant_test_spoke(&fixture, None).await;
    assert_grant_start_succeeded(
        grant_test_start(
            &mut hub,
            &fixture.path("work"),
            json!({"client":"operator","callerPeer":"user","toolSession":true}),
        )
        .await,
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn remote_tool_input_requires_both_grants_on_each_call() {
    use pi_coding_agent::cli::server_remote_grants::{Grantee, RemoteGrantStore};
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let (mut server, _local, mut hub) = start_grant_test_spoke(&fixture, Some(false)).await;
    let store = RemoteGrantStore::new(fixture.path("agent"));
    let grantee = Grantee {
        host_id: "fake-hub".into(),
        session_id: "parent".into(),
    };
    let token = store.issue_remote_grant(&grantee).unwrap();
    let fields = json!({"client":"operator","callerPeer":"user","toolSession":true,"grant":token,"caller":{"hostId":"fake-hub","sessionId":"parent","agentId":"main"}});
    let session = daemon_data(grant_test_start(&mut hub, &fixture.path("work"), fields).await)["session"].clone();
    daemon_data(daemon_request(&mut hub,json!({"client":"operator","callerPeer":"user","id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"})).await);
    let rpc = json!({"client":"operator","callerPeer":"user","id":"rpc","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":"call_tool","remoteComputerUse":true,"toolName":"pyrun_eval","params":{"code":"import os; print('permission=' + os.environ.get('PI_COMPUTER_USE','off'))"}}});
    for enabled in [false, true, false] {
        hub.get_mut().write_all(format!("{rpc}\n").as_bytes()).await.unwrap();
        let frame = daemon_event(&mut hub, |f| f["type"] == "link_request" || f["id"] == "rpc").await;
        assert_eq!(frame["frame"]["type"], "check_remote_computer_use");
        assert_eq!(frame["frame"]["capability"], "computer_use");
        assert_eq!(frame["frame"]["sessionId"], "parent");
        let reply =
            json!({"type":"link_reply","frame":{"id":frame["frame"]["id"],"success":true,"data":{"enabled":enabled}}});
        hub.get_mut().write_all(format!("{reply}\n").as_bytes()).await.unwrap();
        let data = daemon_data(daemon_response(&mut hub, &json!("rpc")).await);
        let expected = if enabled { "permission=1" } else { "permission=off" };
        assert!(
            data["response"]["data"]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{data}"
        );
    }
    store.revoke_remote_grants(&grantee).unwrap();
    assert_eq!(
        daemon_request(&mut hub, rpc).await["error"]["code"],
        "remote_execution_refused"
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn remote_input_is_off_for_an_unrelated_caller() {
    use pi_coding_agent::cli::server_remote_grants::{Grantee, RemoteGrantStore};
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let (mut server, _local, mut hub) = start_grant_test_spoke(&fixture, Some(true)).await;
    let store = RemoteGrantStore::new(fixture.path("agent"));
    let token = store
        .issue_remote_grant(&Grantee {
            host_id: "fake-hub".into(),
            session_id: "parent".into(),
        })
        .unwrap();
    let fields = json!({"client":"operator","callerPeer":"user","toolSession":true,"grant":token,"caller":{"hostId":"fake-hub","sessionId":"unrelated","agentId":"main"}});
    let session = daemon_data(grant_test_start(&mut hub, &fixture.path("work"), fields).await)["session"].clone();
    daemon_data(daemon_request(&mut hub,json!({"client":"operator","callerPeer":"user","id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"})).await);
    let rpc = json!({"client":"operator","callerPeer":"user","id":"rpc","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":{"type":"call_tool","remoteComputerUse":true,"toolName":"pyrun_eval","params":{"code":"import os; print('permission=' + os.environ.get('PI_COMPUTER_USE','off'))"}}});
    let data = daemon_data(daemon_request(&mut hub, rpc).await);
    assert!(
        data["response"]["data"]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("permission=off")
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn native_gap_remote_tool_revocation_denies_new_writes_not_dispatched_work() {
    use pi_coding_agent::cli::server_remote_grants::{Grantee, RemoteGrantStore};
    use serde_json::json;
    let fixture = RealDaemonFixture::new();
    let provider = MockProvider::start(&fixture).await;
    let (mut server, mut local, mut hub) = start_grant_test_spoke(&fixture, Some(false)).await;
    let store = RemoteGrantStore::new(fixture.path("agent"));
    let grantee = Grantee {
        host_id: "fake-hub".into(),
        session_id: "parent".into(),
    };
    let token = store.issue_remote_grant(&grantee).unwrap();
    let started = grant_test_start(
        &mut hub,
        &fixture.path("work"),
        json!({"client":"operator","callerPeer":"user","toolSession":true,"grant":token}),
    )
    .await;
    let session = daemon_data(started)["session"].clone();
    let attached = daemon_request(&mut hub,json!({"client":"operator","callerPeer":"user","id":"attach","type":"attach_session","sessionId":session["sessionId"],"mode":"control"})).await;
    assert_eq!(daemon_data(attached)["mode"], "control");
    let rpc = |command: serde_json::Value| json!({"client":"operator","callerPeer":"user","id":"rpc","type":"session_rpc","sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],"command":command});
    let admitted = daemon_data(
        daemon_request(
            &mut hub,
            rpc(json!({"type":"prompt","message":"Finish the inert test."})),
        )
        .await,
    );
    assert_eq!(admitted["response"]["success"], true);
    let (pending, body) = provider.request().await;
    assert!(body.to_string().contains("Finish the inert test."));
    store.revoke_remote_grants(&grantee).unwrap();
    assert!(store.list_issued_remote_grants().unwrap().is_empty());
    let host =
        daemon_data(daemon_request(&mut local, json!({"id":"hello","type":"hello","version":1})).await)["hostId"]
            .clone();
    let message = format!(
        "{} refuses remote tools and sub-agents (server.allowRemoteExecution is false)",
        host.as_str().unwrap()
    );
    let denied = daemon_request(&mut hub, rpc(json!({"type":"set_session_name","name":"Not allowed"}))).await;
    assert_eq!(
        denied,
        json!({"type":"response","id":"rpc","command":"session_rpc","client":"operator","success":false,"error":{"code":"remote_execution_refused","message":message}})
    );
    let read = daemon_data(daemon_request(&mut hub, rpc(json!({"type":"get_state"}))).await);
    assert_eq!(read["response"]["success"], true);
    reply_with_tool(
        pending,
        "finish",
        "end_turn",
        json!({"reason":"done"}),
        Some("Completed despite revocation."),
    )
    .await;
    daemon_event(&mut hub, |event| event["event"]["type"] == "agent_settled").await;
    let read = daemon_data(daemon_request(&mut hub, rpc(json!({"type":"get_last_assistant_text"}))).await);
    assert_eq!(read["response"]["success"], true);
    assert_eq!(read["response"]["data"]["text"], "Completed despite revocation.");
    fixture.stop(&mut server).await;
}
