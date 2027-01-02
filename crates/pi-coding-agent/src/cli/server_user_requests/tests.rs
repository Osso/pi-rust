use std::sync::Mutex;

use super::*;
use crate::cli::server_capability::tests::run_with_project_mapping;
use pi_coding_agent_extensions::user_requests::call;

type Calls = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// A tracker that ignores the project filter and records each call. `write_exit` is the exit code of changes.
fn tracker(write_exit: i32) -> (Tracker, Calls) {
    let calls = Calls::default();
    let recorded = Arc::clone(&calls);
    let tracker: Tracker = Arc::new(move |args, body| {
        let read = args[1] == "GET";
        recorded.lock().unwrap().push((args.join(" "), body.clone()));
        let stdout = if read {
            json!([
                {"id":"req-a","project":"alpha","title":"A"},
                {"id":"req-e","project":"engine","title":"E"},
                {"id":"req-b","project":"beta","title":"secret of beta"},
            ])
            .to_string()
        } else {
            body.unwrap()
        };
        let output = LtOutput {
            exit_code: Some(if read { 0 } else { write_exit }),
            stdout,
            stderr: "no answer".into(),
        };
        Box::pin(async move { Ok(output) })
    });
    (tracker, calls)
}

/// Serves the tracker to this process as project `alpha`, which also does the work of `engine`.
fn serve_alpha(tracker: Tracker) -> (tempfile::TempDir, Relay, std::path::PathBuf) {
    let uid = rustix::process::getuid().as_raw();
    std::fs::write(
        std::env::var_os("PI_PROJECTS_MAPPING").unwrap(),
        format!("alpha {uid} /alpha\n"),
    )
    .unwrap();
    let agent_dir = std::path::PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").unwrap());
    let settings = r#"{"trackerProjects":{"alpha":["engine"],"beta":["other"]}}"#;
    std::fs::write(agent_dir.join("settings.json"), settings).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let relay = bind(dir.path(), tracker, Arc::new(|| None)).unwrap();
    let socket = dir.path().join(SOCKET);
    (dir, relay, socket)
}

#[tokio::test]
async fn a_project_reads_and_changes_only_its_own_requests() {
    if !run_with_project_mapping() {
        return;
    }
    let (tracker, calls) = tracker(0);
    let (_dir, _relay, socket) = serve_alpha(tracker);
    let listed = call(&socket, &json!({"action":"list"})).await.unwrap();
    let ids: Vec<_> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|request| &request["id"])
        .collect();
    assert_eq!(ids, ["req-a", "req-e"]);

    calls.lock().unwrap().clear();
    let foreign = json!({"action":"update","id":"req-b","evidence":"x"});
    let error = call(&socket, &foreign).await.unwrap_err();
    assert_eq!(error, "No request req-b in: alpha, engine");
    let moved = json!({"action":"update","id":"req-a","project":"beta"});
    assert!(
        call(&socket, &moved)
            .await
            .unwrap_err()
            .contains("unknown field `project`")
    );
    let created = json!({"action":"create","project":"beta","title":"t","description":"d"});
    let error = call(&socket, &created).await.unwrap_err();
    assert_eq!(error, "Project beta is not one of: alpha, engine");
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .all(|(args, _)| args.starts_with("api GET "))
    );
}

#[tokio::test]
async fn changes_reach_the_tracker_with_only_the_given_fields() {
    if !run_with_project_mapping() {
        return;
    }
    let (tracker, calls) = tracker(0);
    let (_dir, _relay, socket) = serve_alpha(tracker);
    let created = json!({"action":"create","title":"t","description":"d"});
    call(&socket, &created).await.unwrap();
    let updated = json!({"action":"update","id":"req-a","fulfillment":"fulfilled","add_words":"w"});
    call(&socket, &updated).await.unwrap();
    let writes: Vec<_> = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, body)| body.is_some())
        .cloned()
        .collect();
    let body = |index: usize| serde_json::from_str::<Value>(writes[index].1.as_ref().unwrap()).unwrap();
    assert_eq!(writes.len(), 2);
    assert_eq!(writes[0].0, "api POST /requests --data -");
    assert_eq!(body(0), json!({"project":"alpha","title":"t","description":"d"}));
    assert_eq!(writes[1].0, "api PATCH /requests/req-a --data -");
    assert_eq!(body(1), json!({"fulfillment":"fulfilled","add_words":"w"}));
}

#[tokio::test]
async fn a_change_without_an_answer_is_not_repeated() {
    if !run_with_project_mapping() {
        return;
    }
    let (tracker, calls) = tracker(LT_NO_ANSWER);
    let (_dir, _relay, socket) = serve_alpha(tracker);
    let created = json!({"action":"create","title":"t","description":"d"});
    let error = call(&socket, &created).await.unwrap_err();
    assert!(error.contains("It is not known if the change was stored"), "{error}");
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_process_without_a_project_is_refused() {
    if !run_with_project_mapping() {
        return;
    }
    let (tracker, calls) = tracker(0);
    let (_dir, _relay, socket) = serve_alpha(tracker);
    std::fs::write(std::env::var_os("PI_PROJECTS_MAPPING").unwrap(), "alpha 1 /alpha\n").unwrap();
    let error = call(&socket, &json!({"action":"list"})).await.unwrap_err();
    assert!(error.contains("Only a managed project"), "{error}");
    assert!(calls.lock().unwrap().is_empty());
}

/// A linked server without managed projects, whose hub knows the link as `host`.
fn serve_linked(tracker: Tracker, host: &'static str) -> (tempfile::TempDir, Relay, std::path::PathBuf) {
    let agent_dir = std::path::PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").unwrap());
    let settings = r#"{"trackerHosts":{"kernel":"alpha"},"trackerProjects":{"alpha":["engine"]}}"#;
    std::fs::write(agent_dir.join("settings.json"), settings).unwrap();
    let hub = HubRequest::new(move |frame| {
        let tracker = Arc::clone(&tracker);
        Box::pin(async move {
            assert_eq!(frame["type"], JsValue::String(COMMAND.into()));
            let request = frame["request"].as_string().unwrap().to_utf8_lossy();
            let reply = match answer_host(&tracker, host, &request).await {
                Ok(data) => json!({"success":true,"data":data}),
                Err(message) => json!({"success":false,"error":{"code":"user_requests_failed","message":message}}),
            };
            parse_lossless(reply.to_string()).unwrap()
        })
    });
    let unused: Tracker = Arc::new(|_, _| panic!("the linked server has no tracker"));
    let dir = tempfile::tempdir().unwrap();
    let relay = bind(dir.path(), unused, Arc::new(move || Some(hub.clone()))).unwrap();
    let socket = dir.path().join(SOCKET);
    (dir, relay, socket)
}

#[tokio::test]
async fn a_linked_host_reaches_only_the_project_that_the_hub_gives_it() {
    if !run_with_project_mapping() {
        return;
    }
    let (tracker, calls) = tracker(0);
    let (_dir, _relay, socket) = serve_linked(tracker, "kernel");
    let listed = call(&socket, &json!({"action":"list"})).await.unwrap();
    assert_eq!(
        listed,
        json!([{"id":"req-a","project":"alpha","title":"A"},{"id":"req-e","project":"engine","title":"E"}])
    );
    let foreign = json!({"action":"update","id":"req-b","evidence":"x"});
    let error = call(&socket, &foreign).await.unwrap_err();
    assert_eq!(error, "No request req-b in: alpha, engine");
    let created = json!({"action":"create","title":"t","description":"d"});
    call(&socket, &created).await.unwrap();
    let body = calls.lock().unwrap().last().unwrap().1.clone().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({"project":"alpha","title":"t","description":"d"})
    );
}

#[tokio::test]
async fn a_change_on_a_closed_link_has_an_unknown_outcome() {
    if !run_with_project_mapping() {
        return;
    }
    let closed = HubRequest::new(|_| {
        Box::pin(async {
            let reply =
                r#"{"success":false,"error":{"code":"machine_offline","message":"The link to the hub closed"}}"#;
            parse_lossless(reply).unwrap()
        })
    });
    let dir = tempfile::tempdir().unwrap();
    let _relay = bind(dir.path(), tracker(0).0, Arc::new(move || Some(closed.clone()))).unwrap();
    let socket = dir.path().join(SOCKET);
    let error = call(&socket, &json!({"action":"list"})).await.unwrap_err();
    assert_eq!(error, "The link to the hub closed");
    let created = json!({"action":"create","title":"t","description":"d"});
    let error = call(&socket, &created).await.unwrap_err();
    assert!(error.contains("It is not known if the change was stored"), "{error}");
}
