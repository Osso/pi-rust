#[path = "support/oracle.rs"]
mod oracle;

use std::sync::{Arc, Mutex};

use indexmap::{IndexMap, IndexSet};
use pi_coding_agent::cli::server_command::{Client, RevisionCounters, ServerState, Subscription, Worker};
use pi_coding_agent::cli::server_command_handlers::handle_command;
use pi_js_compat::js_json::{JsValue, parse_lossless};
use serde_json::{Value, json};

async fn run_command(frame: Value) -> Value {
    let output = Arc::new(Mutex::new(Vec::<JsValue>::new()));
    let output_sink = Arc::clone(&output);
    let client = Arc::new(Mutex::new(Client {
        send: Arc::new(move |frame| output_sink.lock().expect("output lock").push(frame)),
        attachments: Mutex::new(IndexMap::new()),
        subscriptions: Mutex::new(IndexSet::<Subscription>::new()),
        hub_client: None,
        via_hub_link: false,
    }));
    let state = ServerState {
        workers: Arc::new(Mutex::new(IndexMap::<
            pi_js_compat::js_json::JsString,
            Arc<Mutex<Worker>>,
        >::new())),
        server_instance_id: "server-instance".into(),
        revisions: Arc::new(Mutex::new(RevisionCounters::default())),
        publish_updates: Arc::new(|| {}),
        hub: Mutex::new(None),
        default_worker_executable: std::env::current_exe().unwrap(),
        worker_executables: Default::default(),
        allow_remote_execution: true,
        hub_request: Mutex::new(None),
    };
    let frame = parse_lossless(frame.to_string())
        .expect("request frame parses")
        .into_object()
        .expect("request frame is an object");
    handle_command(frame, client, &state).await;
    let responses = output.lock().expect("output lock");
    responses
        .first()
        .expect("command response")
        .to_serde()
        .expect("response is scalar JSON")
}

#[cfg(unix)]
#[tokio::test]
async fn list_directory_matches_frozen_entries_errors_and_limit() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("directory fixture");
    let home = root.path().join("home");
    let nested = home.join("nested");
    std::fs::create_dir_all(home.join("Alpha")).expect("create Alpha");
    std::fs::create_dir_all(&nested).expect("create nested");
    std::fs::write(home.join(".profile"), "").expect("create hidden file");
    std::fs::write(home.join("notes.txt"), "").expect("create text file");
    symlink(&nested, home.join("link-to-nested")).expect("create directory symlink");
    symlink(home.join("missing-target"), home.join("dangling")).expect("create dangling symlink");
    let many = home.join("many");
    std::fs::create_dir(&many).expect("create capped directory");
    for index in 0..=500 {
        std::fs::write(many.join(format!("f{index:03}")), "").expect("create capped entry");
    }

    let cases = [
        json!({"id":"entries","type":"list_directory","path":home}),
        json!({"id":"limit","type":"list_directory","path":many}),
        json!({"id":"missing","type":"list_directory","path":home.join("missing")}),
        json!({"id":"not-directory","type":"list_directory","path":home.join("notes.txt")}),
        json!({"id":"relative","type":"list_directory","path":"home/relative"}),
    ];
    let mut source = oracle::TsOracle::spawn(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
    );

    for (index, frame) in cases.iter().enumerate() {
        let expected: Value = source.request(&json!({"id":index,"frame":frame}));
        let expected = expected["result"]["responses"][0].clone();
        let actual = run_command(frame.clone()).await;
        assert_eq!(actual, expected, "request {frame}");
    }

    let capped = run_command(cases[1].clone()).await;
    assert_eq!(capped["data"]["entries"].as_array().unwrap().len(), 500);
}

#[cfg(unix)]
#[tokio::test]
async fn list_directory_stats_symlinks_with_frozen_path_join() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().expect("directory fixture");
    let nested = root.path().join("nested");
    let child = nested.join("child");
    std::fs::create_dir_all(&child).expect("create nested directories");
    symlink(&child, root.path().join("link")).expect("symlink used by readdir");
    symlink(&child, nested.join("shortcut")).expect("directory symlink inside the listing");
    let frame = json!({"id":"joined","type":"list_directory","path":root.path().join("link/..")});
    let mut source = oracle::TsOracle::spawn(
        "server-command-oracle.ts",
        "packages/coding-agent/src/cli/server-command.ts",
    );
    let result: Value = source.request(&json!({"id":1,"frame":frame}));
    let expected = &result["result"]["responses"][0];
    assert_eq!(
        expected["data"]["entries"],
        json!([{"name":"child","dir":true},{"name":"shortcut","dir":false}])
    );
    assert_eq!(&run_command(frame).await, expected);
}
