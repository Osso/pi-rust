//! Test-only private KB namespace and durable advisory responder.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use pi_coding_agent::core::extensions::types::ContextTool;
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, SupervisorReplyRoute, SupervisorResponse, claim_next_supervisor_request,
    complete_supervisor_request, read_supervisor_request, register_runtime_mailbox_listener,
};
use pi_coding_agent::core::tools::ask_supervisor::AskSupervisorTool;
use pi_coding_agent::supervisor::mail::send_supervisor_reply;
use pi_js_compat::abort::{AbortController, AbortSignal};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsObject, JsString, JsValue};

const KB: &str = "/syncthing/Sync/KB";
const ROOT_ENV: &str = "PI_ADVISORY_PRIVATE_ROOT";
const NATIVE_RESPONDER_TIMEOUT: Duration = Duration::from_secs(5);

pub fn run_isolated() {
    let root = create_private_fixture();
    let log = root.path().join("probe.log");
    let mut child = spawn_private_probe(&root, &log);
    wait_private_probe(&mut child, &log);
}

fn create_private_fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for relative in [
        "kb/memory/supervisor",
        "project",
        "tmp",
        "home",
        "config",
        "state",
        "data",
        "agent",
    ] {
        std::fs::create_dir_all(root.path().join(relative)).unwrap();
    }
    let cwd = pi_js_compat::node_fs::decode_node_path(root.path().join("project").as_os_str());
    let mapping = json!({"fixture-project": {"roots": [cwd]}});
    std::fs::write(
        root.path().join("kb/memory/supervisor/projects.json"),
        js_json::stringify_lossless(&mapping),
    )
    .unwrap();
    let settings = json!({"supervisor":{"sessionId":"private-supervisor-session"}});
    std::fs::write(
        root.path().join("agent/settings.json"),
        js_json::stringify_lossless(&settings),
    )
    .unwrap();
    root
}

/// The host root without `/syncthing`: a read-only bind of `/` cannot get a new mount point.
fn host_root_mounts() -> Vec<std::ffi::OsString> {
    let mut mounts = Vec::new();
    for entry in std::fs::read_dir("/").unwrap() {
        let path = entry.unwrap().path();
        if ["/dev", "/proc", "/syncthing"].iter().any(|own| path == Path::new(own)) {
            continue;
        }
        if let Ok(target) = std::fs::read_link(&path) {
            mounts.extend(["--symlink".into(), target.into(), path.into()]);
        } else if path.is_dir() {
            mounts.extend(["--ro-bind".into(), path.clone().into(), path.into()]);
        }
    }
    mounts
}

fn spawn_private_probe(root: &tempfile::TempDir, log: &Path) -> Child {
    let stdout = std::fs::File::create(log).unwrap();
    let mut command = Command::new("bwrap");
    command
        .args(["--die-with-parent", "--unshare-user", "--tmpfs", "/"])
        .args(host_root_mounts())
        .args(["--dev", "/dev", "--proc", "/proc", "--dir", "/syncthing/Sync", "--bind"])
        .arg(root.path())
        .arg(root.path())
        .arg("--ro-bind")
        .arg(root.path().join("kb"))
        .arg(KB);
    for (name, relative) in [
        ("TMPDIR", "tmp"),
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_DATA_HOME", "data"),
        ("PI_CODING_AGENT_DIR", "agent"),
    ] {
        command.arg("--setenv").arg(name).arg(root.path().join(relative));
    }
    command
        .arg("--setenv")
        .arg(ROOT_ENV)
        .arg(root.path())
        .arg("--")
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "gap_ask_supervisor_isolated_advisory_probe",
            "--ignored",
            "--nocapture",
        ])
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().unwrap())
        .stderr(stdout);
    command.spawn().unwrap()
}

fn wait_private_probe(child: &mut Child, log: &Path) {
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > Duration::from_secs(30) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!(
                "private advisory fixture timed out: {}",
                std::fs::read_to_string(log).unwrap()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        status.success(),
        "private advisory fixture failed: {}",
        std::fs::read_to_string(log).unwrap()
    );
}

fn read_private_root() -> PathBuf {
    let root = PathBuf::from(std::env::var_os(ROOT_ENV).expect("private KB fixture is required"));
    let suffix = format!("/{}/kb", root.file_name().unwrap().to_str().unwrap());
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
    let private_bind = mounts.lines().any(|line| {
        let fields: Vec<_> = line.split_whitespace().collect();
        fields.len() > 4 && fields[4] == KB && fields[3].ends_with(&suffix)
    });
    assert!(private_bind, "refusing to read KB without the private namespace bind");
    root
}

fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as f64
}

fn read_supervisor_request_statuses(path: &JsString) -> String {
    let db = rusqlite::Connection::open(js_json::encode_node_utf8(path)).unwrap();
    db.query_row(
        "SELECT COALESCE(group_concat(id || ':' || status || ':' || kind, ','), '') FROM supervisor_requests",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

async fn respond(path: JsString, response: SupervisorResponse, timeout: Duration) -> JsValue {
    let started = Instant::now();
    let token = JsString::from("private-responder");
    let request = loop {
        if let Some(request) = claim_next_supervisor_request(&path, &token).unwrap() {
            break request;
        }
        assert!(
            started.elapsed() < timeout,
            "advisory request was not claimable after {timeout:?}; rows: {}",
            read_supervisor_request_statuses(&path)
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let db = rusqlite::Connection::open(js_json::encode_node_utf8(&path)).unwrap();
    let raw: String = db
        .query_row(
            "SELECT payload_json FROM supervisor_requests WHERE id=?",
            [request.id],
            |row| row.get(0),
        )
        .unwrap();
    if matches!(&response, SupervisorResponse::Approve { .. }) {
        // Exercise the tool's defensive response-kind branch using legacy/corrupt persisted state.
        // The normal completion API correctly rejects this kind for an advisory request.
        let response_json = js_json::stringify_lossless(&js_json::to_value(&response).unwrap());
        let changed = db
            .execute(
                "UPDATE supervisor_requests SET status='completed', response_json=? WHERE id=? AND claim_token=?",
                rusqlite::params![response_json, request.id, js_json::encode_node_utf8(&token)],
            )
            .unwrap();
        assert_eq!(changed, 1);
    } else {
        complete_supervisor_request(&path, request.id, &token, &js_json::to_value(&response).unwrap()).unwrap();
    }
    if let Some(route) = request.reply_to.as_ref() {
        let route: SupervisorReplyRoute = js_json::from_value(route).unwrap();
        let mut reply = JsObject::new();
        reply.insert("requestKind".into(), js_json::to_value(&request.kind).unwrap());
        reply.insert("response".into(), js_json::to_value(&response).unwrap());
        send_supervisor_reply(&path, &"private-supervisor-session".into(), &route, &reply).unwrap();
    }
    json!({"kind": request.kind, "sender": request.sender_session_id, "project": request.project_id,
        "payload": JsValue::Object(request.payload), "payloadJson": raw, "deadline": request.deadline_at})
}

struct Case {
    params: JsValue,
    response: SupervisorResponse,
}
fn build_cases() -> Vec<Case> {
    let raw = JsString::from_utf16(vec![0xd800]);
    vec![
        Case {
            params: json!({"question":"Is this complete?"}),
            response: SupervisorResponse::Advisory {
                answer: "Continue.".into(),
            },
        },
        Case {
            params: json!({"question":JsString::from("  question-")+&raw+"  "}),
            response: SupervisorResponse::Advisory {
                answer: JsString::from(" answer-") + &raw,
            },
        },
        Case {
            params: json!({"question":"","context":""}),
            response: SupervisorResponse::Advisory { answer: "".into() },
        },
        Case {
            params: json!({"question": raw.clone()+"q".repeat(3999),"context":"é".repeat(8000)}),
            response: SupervisorResponse::Advisory {
                answer: "bounded".into(),
            },
        },
        Case {
            params: json!({"question":"error","context":raw}),
            response: SupervisorResponse::Error {
                reason: JsString::from("reason-") + &raw,
            },
        },
        Case {
            params: json!({"question":"other kind"}),
            response: SupervisorResponse::Approve {
                reason: "not advisory".into(),
            },
        },
    ]
}

async fn execute_native_advisory(
    path: &JsString,
    cwd: &JsString,
    params: &JsValue,
    signal: Option<AbortSignal>,
) -> JsValue {
    register_runtime_mailbox_listener(
        path,
        &RuntimeMailboxAddress {
            session_id: "main-session".into(),
            agent_id: None,
        },
        std::process::id(),
        None,
        Default::default(),
    )
    .unwrap();
    let updates = Arc::new(AtomicUsize::new(0));
    let observed = updates.clone();
    let on_update: pi_agent_core::AgentToolUpdateCallback = Arc::new(move |_| {
        observed.fetch_add(1, Ordering::SeqCst);
        Err(pi_agent_core::ToolError::new("advisory must not emit updates"))
    });
    let (_runner, context) = super::tool_context::TestContextBuilder::new(
        cwd.clone(),
        super::tool_context::in_memory_session(cwd.clone(), "main-session"),
    )
    .control_db_path(path.clone())
    .build()
    .await;
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        AskSupervisorTool::new().execute(
            "advisory".into(),
            params.clone(),
            signal,
            Some(on_update),
            Some(context),
            None,
        ),
    )
    .await
    .unwrap();
    assert_eq!(updates.load(Ordering::SeqCst), 0);
    match result {
        Ok(result) => json!({"ok":true,"result":result,"updates":[]}),
        Err(error) => json!({"ok":false,"error":error.message,"updates":[]}),
    }
}

fn assert_request(record: &JsValue, case: &Case, before: f64, after: f64) {
    assert_eq!(record["kind"], json!("supervisor_advisory"));
    assert_eq!(record["sender"], json!("main-session"));
    assert_eq!(record["project"], json!("fixture-project"));
    assert_eq!(record["payload"], case.params);
    assert_eq!(record["payloadJson"], json!(js_json::stringify_lossless(&case.params)));
    let deadline = pi_js_compat::date::date_parse_utf16(record["deadline"].as_string().unwrap().units());
    assert!(
        deadline >= before + 180_000.0 && deadline <= after + 180_000.0,
        "wrong advisory deadline"
    );
}

/// Nobody answers this request, so only the stop can end the call.
async fn assert_a_stop_ends_the_wait(root: &Path, cwd: &JsString) {
    let path = pi_js_compat::node_fs::decode_node_path(root.join("stopped").as_os_str());
    let controller = AbortController::new();
    let params = json!({"question":"Nobody answers"});
    let stop_after_the_request = async {
        while !matches!(read_supervisor_request(&path, 1), Ok(Some(_))) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        controller.abort(None);
    };
    let (actual, ()) = tokio::join!(
        execute_native_advisory(&path, cwd, &params, Some(controller.signal())),
        stop_after_the_request
    );
    assert_eq!(actual["ok"], json!(false), "{actual:?}");
}

pub async fn run_probe() {
    let root = read_private_root();
    let cwd = pi_js_compat::node_fs::decode_node_path(root.join("project").as_os_str());
    for (index, case) in build_cases().into_iter().enumerate() {
        let native_db = pi_js_compat::node_fs::decode_node_path(root.join(format!("n{index}")).as_os_str());
        assert!(read_supervisor_request(&native_db, 1).unwrap().is_none());
        let responder = tokio::spawn(respond(
            native_db.clone(),
            case.response.clone(),
            NATIVE_RESPONDER_TIMEOUT,
        ));
        let before = now_ms();
        let actual = execute_native_advisory(&native_db, &cwd, &case.params, None).await;
        let after = now_ms();
        assert_request(&responder.await.unwrap(), &case, before, after);
        match &case.response {
            SupervisorResponse::Advisory { answer } => {
                assert_eq!(actual["ok"], json!(true));
                assert_eq!(actual["result"]["content"], json!([{"type":"text","text":answer}]));
                assert_eq!(
                    actual["result"]["details"],
                    json!({"answer":answer,"projectId":"fixture-project","senderSessionId":"main-session"})
                );
            }
            SupervisorResponse::Error { reason } => assert_eq!(actual, json!({"ok":false,"error":reason,"updates":[]})),
            _ => assert_eq!(
                actual,
                json!({"ok":false,"error":"Invalid Supervisor advisory response","updates":[]})
            ),
        }
    }
    assert_a_stop_ends_the_wait(&root, &cwd).await;
}
