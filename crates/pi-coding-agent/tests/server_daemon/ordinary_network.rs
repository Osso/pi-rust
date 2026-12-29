//! Worker scopes on a host that enforces the ordinary session network flag.
use super::*;

fn granted(fixture: &RealDaemonFixture, scope: &str) -> bool {
    network_calls(fixture)
        .last()
        .is_some_and(|call| call[2] == "--workers" && call.as_array().unwrap().contains(&json!(scope)))
}

fn last_scope(fixture: &RealDaemonFixture) -> String {
    std::fs::read_to_string(fixture.path("scopes"))
        .unwrap()
        .lines()
        .last()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn ordinary_toggle_and_restore_apply_to_distinct_worker_scopes() {
    let fixture = RealDaemonFixture::new();
    let id = "ordinary";
    fixture.seed_ended_session(id);
    let (mut server, mut client) = spawn_network_daemon(&fixture, true).await;
    let request = json!({"id":"start","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
    daemon_data(daemon_request(&mut client, request).await);
    assert_eq!(network_calls(&fixture).len(), 1, "only the startup clear");
    let first = last_scope(&fixture);
    assert!(first.starts_with("piworker-") && first.ends_with(".slice"));
    assert!(!granted(&fixture, &first));
    daemon_data(daemon_request(&mut client, set_local_network(id, true)).await);
    assert!(granted(&fixture, &first));
    daemon_data(daemon_request(&mut client, set_local_network(id, true)).await);
    assert_eq!(
        network_calls(&fixture).len(),
        2,
        "unchanged grant must not call the helper"
    );
    drop(client);
    fixture.stop(&mut server).await;
    let (mut server, mut client) = spawn_network_daemon(&fixture, true).await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while last_scope(&fixture) == first || !granted(&fixture, &last_scope(&fixture)) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("new scope gets its persisted grant");
    daemon_data(daemon_request(&mut client, set_local_network(id, false)).await);
    assert!(!granted(&fixture, &last_scope(&fixture)));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn exiting_worker_removes_only_its_own_grant() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = spawn_network_daemon(&fixture, true).await;
    let mut started = Vec::new();
    for id in ["first", "second"] {
        fixture.seed_ended_session(id);
        daemon_data(daemon_request(&mut client, set_local_network(id, true)).await);
        let request = json!({"id":id,"type":"start_session","cwd":fixture.path("work"),"resumeSessionId":id});
        let reply = daemon_data(daemon_request(&mut client, request).await);
        started.push((last_scope(&fixture), reply["session"]["runtimeInstanceId"].clone()));
    }
    assert_eq!(network_calls(&fixture).len(), 3);
    assert!(started.iter().all(|(scope, _)| granted(&fixture, scope)));
    let stop = json!({"id":"stop","type":"stop_session","sessionId":"first","runtimeInstanceId":started[0].1});
    daemon_data(daemon_request(&mut client, stop).await);
    tokio::time::timeout(Duration::from_secs(5), async {
        while granted(&fixture, &started[0].0) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("worker exit removes its scope");
    assert!(granted(&fixture, &started[1].0));
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn foreign_peers_recheck_on_root_start_toggle_and_exit() {
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("origin");
    let (mut server, mut client, mut hub) = crate::hub_links::start_grant_test_spoke(&fixture, None).await;
    let changed = |frame: &serde_json::Value| frame["type"] == "local_network_changed";
    let start = json!({"id":"start","type":"start_session","cwd":fixture.path("work"),"resumeSessionId":"origin"});
    let reply = daemon_data(daemon_request(&mut client, start).await);
    daemon_event(&mut hub, changed).await;
    daemon_data(daemon_request(&mut client, set_local_network("origin", true)).await);
    daemon_event(&mut hub, changed).await;
    let stop = json!({"id":"stop","type":"stop_session","sessionId":"origin","runtimeInstanceId":reply["session"]["runtimeInstanceId"]});
    daemon_data(daemon_request(&mut client, stop).await);
    tokio::time::timeout(Duration::from_secs(3), daemon_event(&mut hub, changed))
        .await
        .expect("exit must notify foreign peers");
    fixture.stop(&mut server).await;
}

async fn answer_origin(hub: &mut tokio::io::BufReader<UnixStream>, enabled: bool) {
    let request = daemon_event(hub, |frame| frame["type"] == "link_request").await;
    let check = &request["frame"];
    assert_eq!(check["capability"], "local_network");
    assert_eq!(check["hostId"], "fake-hub");
    assert_eq!(check["sessionId"], "origin-root");
    let reply = json!({"type":"link_reply","frame":{"id":check["id"],"success":true,"data":{"enabled":enabled}}});
    hub.get_mut().write_all(format!("{reply}\n").as_bytes()).await.unwrap();
}

#[tokio::test]
async fn running_tool_session_follows_the_remote_root() {
    let fixture = RealDaemonFixture::new();
    let runtime = fixture.path("hub");
    let listener = bind_test_daemon_socket(&runtime);
    fixture.set_server_settings(json!({"hub":"fake-hub","hubCommand":[
        "env", format!("XDG_RUNTIME_DIR={}", runtime.display()), env!("CARGO_BIN_EXE_pi"), "server", "--link"
    ]}));
    let (mut server, mut client) = spawn_network_daemon(&fixture, true).await;
    let mut hub = tokio::io::BufReader::new(accept_test_daemon_socket(&listener).await);
    daemon_event(&mut hub, |frame| frame["type"] == "link_hello").await;
    hub.get_mut()
        .write_all(b"{\"type\":\"link_hello_ack\",\"version\":1,\"hostId\":\"fake-hub\"}\n")
        .await
        .unwrap();
    let request = json!({"id":"start","type":"start_session","cwd":fixture.path("work"),"toolSession":true,"rootRef":"fake-hub/origin-root"});
    let (reply, ()) = tokio::join!(daemon_request(&mut client, request), answer_origin(&mut hub, true));
    daemon_data(reply);
    let scope = last_scope(&fixture);
    assert!(granted(&fixture, &scope));
    hub.get_mut()
        .write_all(b"{\"type\":\"local_network_changed\"}\n")
        .await
        .unwrap();
    answer_origin(&mut hub, false).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while granted(&fixture, &scope) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("origin off revokes the running worker's grant");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn failed_scope_start_never_launches_an_unrestricted_worker() {
    let fixture = RealDaemonFixture::new();
    std::fs::write(fixture.path("fail-launch"), "").unwrap();
    let (mut server, mut client) = spawn_network_daemon(&fixture, false).await;
    let response = daemon_request(
        &mut client,
        json!({"id":"start","type":"start_session","cwd":fixture.path("work")}),
    )
    .await;
    assert_eq!(response["success"], false, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("failed to connect to user bus"),
        "{response}"
    );
    assert_eq!(list_sessions(&mut client).await["sessions"], json!([]));
    fixture.stop(&mut server).await;
}

/// Maintenance, 2026-12-24: the network helper calls of restored sessions kept their restore places, so the
/// last session of a restart started 5 s late.
#[tokio::test]
async fn a_queued_restore_does_not_wait_for_the_network_helper_of_earlier_sessions() {
    let fixture = RealDaemonFixture::new();
    let (mut server, mut client) = spawn_network_daemon(&fixture, true).await;
    // More sessions than restore in parallel, so the last one waits in the queue.
    let ids: Vec<String> = (0..6).map(|index| format!("restored-{index}")).collect();
    for id in &ids {
        fixture.seed_ended_session(id);
        daemon_data(daemon_request(&mut client, set_local_network(id, true)).await);
    }
    drop(client);
    fixture.stop(&mut server).await;
    let owned: Vec<_> = ids
        .iter()
        .map(|id| json!({"sessionId":id,"cwd":fixture.path("work")}))
        .collect();
    std::fs::write(fixture.path("agent/server-sessions.json"), json!(owned).to_string()).unwrap();
    let pause = fixture.path("pause-network");
    std::fs::write(&pause, "").unwrap();

    let (mut server, mut client) = spawn_network_daemon(&fixture, true).await;
    let last = ids.last().unwrap();
    let attach = json!({"id":"attach","type":"attach_session","sessionId":last,"mode":"observe"});
    let attached = tokio::time::timeout(Duration::from_secs(20), daemon_request(&mut client, attach))
        .await
        .expect("the queued session waited for the network helper");
    assert_eq!(daemon_data(attached)["session"]["sessionId"], *last);

    std::fs::remove_file(pause).unwrap();
    fixture.stop(&mut server).await;
}
