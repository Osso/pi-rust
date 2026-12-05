#![cfg(unix)]

//! Real isolated server workers and the frozen peer, in both transport directions.

#[path = "server_remote/grant_admin.rs"]
mod grant_admin;
#[path = "server_remote/grant_roundtrip.rs"]
mod grant_roundtrip;
#[path = "support/oracle.rs"]
mod oracle;
#[path = "server_remote/tool_session_grants.rs"]
mod tool_session_grants;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

const TIMEOUT: Duration = Duration::from_secs(40);

#[derive(Clone, Copy, Debug)]
enum Engine {
    Native,
    Frozen,
}

impl Engine {
    fn argv(self) -> Vec<String> {
        match self {
            Self::Native => vec![env!("CARGO_BIN_EXE_pi").to_owned()],
            Self::Frozen => frozen_argv(FrozenEntry::Cli),
        }
    }
}

enum FrozenEntry {
    Cli,
    LinkHandler,
}

fn frozen_argv(entry: FrozenEntry) -> Vec<String> {
    let lock = oracle::read_source_lock();
    oracle::verify_source_head(&lock);
    let root = lock.worktree;
    let mut argv = vec![
        path_text(&root.join("node_modules/.bin/tsx")),
        "--tsconfig".to_owned(),
        path_text(&root.join("tsconfig.json")),
    ];
    match entry {
        FrozenEntry::Cli => argv.push(path_text(&root.join("packages/coding-agent/src/cli.ts"))),
        FrozenEntry::LinkHandler => argv.extend([
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../oracle/server-link-fixture.mts").to_owned(),
            path_text(&root.join("packages/coding-agent/src/cli/server-daemon.ts")),
        ]),
    }
    argv
}

fn path_text(path: &Path) -> String {
    path.to_str().expect("fixture path is UTF-8").to_owned()
}

struct Machine {
    root: tempfile::TempDir,
    engine: Engine,
    host: &'static str,
    settings: Value,
    move_full_copy_max_bytes: Option<String>,
}

impl Machine {
    fn new(engine: Engine, host: &'static str, provider: std::net::SocketAddr, hub: Option<&Machine>) -> Self {
        let root = tempfile::tempdir().expect("private machine root");
        for directory in ["agent", "state", "home", "work", "run", "bin", "sessions"] {
            std::fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        let server = match hub {
            Some(hub) => json!({"hub":hub.host,"hubCommand":hub.connector_argv(&hub.path("run"))}),
            None => json!({"hub":host}),
        };
        let settings = json!({
            "server":server,
            "defaultProvider":"remote-fixture","defaultModel":"remote-model","defaultThinkingLevel":"off",
            "approvalPreset":"auto-approve","approvalPolicy":"auto-approve","sandboxProfile":"full-access",
            "quietStartup":true, "autoCompaction":false
        });
        let machine = Self {
            root,
            engine,
            host,
            settings,
            move_full_copy_max_bytes: None,
        };
        machine.write_settings();
        machine.write_model(provider);
        machine.write_stubs();
        machine
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn socket_path(&self) -> PathBuf {
        self.path("run/pi/server.sock")
    }

    fn set_move_limit(&mut self, limit: &str) {
        self.move_full_copy_max_bytes = Some(limit.to_owned());
    }

    fn connector_argv(&self, runtime_dir: &Path) -> Vec<String> {
        let mut args = vec!["env".to_owned(), format!("XDG_RUNTIME_DIR={}", path_text(runtime_dir))];
        args.extend(match self.engine {
            Engine::Frozen => frozen_argv(FrozenEntry::LinkHandler),
            Engine::Native => self.engine.argv(),
        });
        args.extend(["server".to_owned(), "--link".to_owned()]);
        args
    }

    fn write_settings(&self) {
        std::fs::write(self.path("agent/settings.json"), self.settings.to_string()).unwrap();
        std::fs::write(self.path("agent/auth.json"), "{}").unwrap();
    }

    fn write_model(&self, provider: std::net::SocketAddr) {
        let model = json!({"providers":{"remote-fixture":{
            "baseUrl":format!("http://{provider}/v1"), "api":"openai-completions", "apiKey":"fixture-only",
            "models":[{"id":"remote-model","name":"Remote fixture","reasoning":false,"input":["text"],"contextWindow":64000,"maxTokens":4096,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}}]
        }}});
        std::fs::write(self.path("agent/models.json"), model.to_string()).unwrap();
    }

    fn write_stubs(&self) {
        use std::os::unix::fs::PermissionsExt;
        for (name, content) in [
            (
                "browser-cli",
                "#!/usr/bin/python3\nimport os\nprint(os.environ['PI_SERVER_HOST_ID'] + ':' + os.environ['BROWSER_CLI_SESSION'] + ':' + os.getcwd())\n",
            ),
            (
                "systemctl",
                "#!/usr/bin/python3\nimport sys\nsys.exit(0 if sys.argv[1:] == ['--user', 'show-environment'] else 1)\n",
            ),
        ] {
            let path = self.path("bin").join(name);
            std::fs::write(&path, content).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn command(&self) -> Command {
        self.command_with_prefix(&[])
    }

    fn command_with_prefix(&self, prefix: &[&str]) -> Command {
        let mut argv: Vec<std::ffi::OsString> = prefix.iter().map(Into::into).collect();
        argv.extend(self.engine.argv().into_iter().map(Into::into));
        let mut search = vec![self.path("bin")];
        search.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .current_dir(self.path("work"))
            .env("PATH", std::env::join_paths(search).unwrap())
            .env("HOME", self.path("home"))
            .env("XDG_CONFIG_HOME", self.path("home/.config"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("PI_CODING_AGENT_DIR", self.path("agent"))
            .env("PI_CODING_AGENT_STATE_DIR", self.path("state"))
            .env("PI_CODING_AGENT_SESSION_DIR", self.path("sessions"))
            .env("PI_SERVER_HOST_ID", self.host)
            .env("PI_OFFLINE", "1")
            .env("PI_TELEMETRY", "0")
            .env("NO_COLOR", "1");
        if let Some(limit) = &self.move_full_copy_max_bytes {
            command.env("PI_SERVER_MOVE_FULL_COPY_MAX_BYTES", limit);
        }
        command
    }

    async fn start_daemon(&self) -> (Daemon, Client) {
        let stderr = self.path("daemon.stderr");
        // The daemon has no stdin to close and its own process group, so a cancelled test
        // (killed without running drops) would leave it running; tie it to the test thread.
        let mut command = self.command_with_prefix(&["setpriv", "--pdeathsig", "TERM", "--"]);
        command.process_group(0);
        let mut process = command
            .arg("server")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&stderr).unwrap())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let socket_path = self.socket_path();
        let client = tokio::time::timeout(TIMEOUT, async {
            loop {
                if let Some(status) = process.try_wait().unwrap() {
                    panic!(
                        "{:?} daemon {} exited {status}: {}",
                        self.engine,
                        self.host,
                        std::fs::read_to_string(&stderr).unwrap()
                    );
                }
                if let Ok(socket) = UnixStream::connect(&socket_path).await {
                    break Client::new(socket);
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "{:?} daemon {} did not start: {}",
                self.engine,
                self.host,
                std::fs::read_to_string(&stderr).unwrap()
            )
        });
        (
            Daemon {
                process,
                stderr,
                engine: self.engine,
            },
            client,
        )
    }

    fn live_sessions(&self) -> Vec<serde_json::Value> {
        let control = self.path("state/control.sqlite");
        let entries = pi_coding_agent::core::session_directory::list_sessions(
            &path_text(&control).into(),
            &pi_coding_agent::core::session_directory::SessionDirectoryOptions::default(),
        )
        .expect("list private machine sessions");
        entries
            .into_iter()
            .filter(|entry| entry.status != pi_coding_agent::core::session_health::SessionLiveStatus::Ended)
            .map(|entry| json!(entry.session_id))
            .collect()
    }
}

/// Both frozen entry points must forward bytes and exit on peer EOF with client stdin still open.
#[tokio::test]
async fn frozen_link_handler_matches_cli_on_the_wire() {
    let runtime = tempfile::tempdir().unwrap();
    std::fs::create_dir(runtime.path().join("pi")).unwrap();
    let listener = tokio::net::UnixListener::bind(runtime.path().join("pi/server.sock")).unwrap();
    let request = b"{\"type\":\"hello\",\"version\":1}\n";
    let response = b"{\"type\":\"response\",\"success\":true}\n";
    for entry in [FrozenEntry::Cli, FrozenEntry::LinkHandler] {
        let argv = frozen_argv(entry);
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .args(["server", "--link"])
            .env("XDG_RUNTIME_DIR", runtime.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        tokio::time::timeout(TIMEOUT, async {
            input.write_all(request).await.unwrap();
            let (mut peer, _) = listener.accept().await.unwrap();
            let mut received = vec![0; request.len()];
            peer.read_exact(&mut received).await.unwrap();
            assert_eq!(received, request);
            peer.write_all(response).await.unwrap();
            drop(peer);
            let output = child.wait_with_output().await.unwrap();
            assert!(output.status.success(), "connector exit: {}", output.status);
            assert_eq!(output.stdout, response);
        })
        .await
        .expect("frozen link must relay the frames and exit when the socket closes");
    }
}

struct Daemon {
    process: Child,
    stderr: PathBuf,
    engine: Engine,
}

impl Daemon {
    async fn stop(mut self) {
        if self.process.try_wait().unwrap().is_none() {
            let pid = rustix::process::Pid::from_raw(i32::try_from(self.process.id().unwrap()).unwrap()).unwrap();
            let signal = rustix::process::Signal::TERM;
            match self.engine {
                Engine::Native => rustix::process::kill_process(pid, signal),
                // tsx launches the actual TypeScript CLI in its own child process.
                Engine::Frozen => rustix::process::kill_process_group(pid, signal),
            }
            .expect("signal private daemon");
        }
        tokio::time::timeout(TIMEOUT, self.process.wait())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "{:?} daemon did not stop: {}",
                    self.engine,
                    std::fs::read_to_string(&self.stderr).unwrap()
                )
            })
            .unwrap();
    }
}

struct Client {
    socket: BufReader<UnixStream>,
    next_id: u64,
}

impl Client {
    fn new(socket: UnixStream) -> Self {
        Self {
            socket: BufReader::new(socket),
            next_id: 0,
        }
    }

    async fn request(&mut self, command: &str, fields: Value) -> Value {
        self.next_id += 1;
        let id = format!("fixture-{}", self.next_id);
        let mut fields = fields.as_object().unwrap().clone();
        fields.insert("id".to_owned(), json!(id));
        fields.insert("type".to_owned(), json!(command));
        self.socket
            .get_mut()
            .write_all(format!("{}\n", Value::Object(fields)).as_bytes())
            .await
            .unwrap();
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let mut line = String::new();
                assert_ne!(
                    self.socket.read_line(&mut line).await.unwrap(),
                    0,
                    "server closed during {command}"
                );
                let frame: Value = serde_json::from_str(&line).unwrap();
                if frame["type"] == "response" && frame["id"] == id {
                    return frame;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("server timed out during {command}"))
    }

    async fn checked(&mut self, command: &str, fields: Value) -> Value {
        let frame = self.request(command, fields).await;
        assert_eq!(frame["success"], true, "{command}: {frame}");
        frame["data"].clone()
    }
}

struct Session {
    id: String,
    runtime: String,
    path: String,
}

impl Session {
    async fn start(client: &mut Client, cwd: Value, hidden: bool) -> Self {
        let data = client
            .checked("start_session", json!({"cwd":cwd,"toolSession":hidden}))
            .await;
        let session = &data["session"];
        let id = session["sessionId"].as_str().expect("started session ID").to_owned();
        let path = session["sessionPath"]
            .as_str()
            .expect("started session path")
            .to_owned();
        Self::attach(client, id, path).await
    }

    async fn resume(client: &mut Client, previous: &Self, cwd: &Path) -> Self {
        let data = client
            .checked("start_session", json!({"cwd":cwd,"resumeSessionId":previous.id}))
            .await;
        assert_eq!(data["session"]["sessionId"], previous.id);
        assert_eq!(data["session"]["sessionPath"], previous.path);
        Self::attach(client, previous.id.clone(), previous.path.clone()).await
    }

    async fn attach(client: &mut Client, id: String, path: String) -> Self {
        let attached = client
            .checked("attach_session", json!({"sessionId":id,"mode":"control"}))
            .await;
        let runtime = attached["runtimeInstanceId"]
            .as_str()
            .expect("attached runtime ID")
            .to_owned();
        assert_eq!(attached["session"]["sessionId"], id);
        Self { id, runtime, path }
    }

    async fn rpc(&self, client: &mut Client, command: Value) -> Value {
        let data = client
            .checked(
                "session_rpc",
                json!({"sessionId":self.id,"runtimeInstanceId":self.runtime,"command":command}),
            )
            .await;
        data["response"].clone()
    }

    async fn rpc_data(&self, client: &mut Client, command: Value) -> Value {
        let reply = self.rpc(client, command).await;
        assert_eq!(reply["success"], true, "worker RPC: {reply}");
        reply["data"].clone()
    }

    async fn call_tool(&self, client: &mut Client, name: &str, params: Value) -> Value {
        self.rpc_data(client, json!({"type":"call_tool","toolName":name,"params":params}))
            .await["result"]
            .clone()
    }

    async fn wait_idle(&self, client: &mut Client) {
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let state = self.rpc_data(client, json!({"type":"get_state"})).await;
                if state["isStreaming"] == false {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("worker becomes idle");
    }

    async fn stop(&self, client: &mut Client) {
        let stopped = client
            .checked(
                "stop_session",
                json!({"sessionId":self.id,"runtimeInstanceId":self.runtime}),
            )
            .await;
        assert_eq!(stopped["session"]["status"], "ended");
    }
}

async fn wait_online(hub: &mut Client, host: &str) {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let data = hub.checked("list_machines", json!({})).await;
            if data["machines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|machine| machine["hostId"] == host && machine["status"] == "online")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("spoke connected to hub");
}

fn is_whole_percent(value: &Value) -> bool {
    value
        .as_f64()
        .is_some_and(|number| number.is_finite() && number.fract() == 0.0 && (0.0..=100.0).contains(&number))
}

async fn wait_machine_load(hub: &mut Client, host: &str) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let data = hub.checked("list_machines", json!({})).await;
            let machine = data["machines"]
                .as_array()
                .and_then(|machines| machines.iter().find(|machine| machine["hostId"] == host))
                .cloned();
            if let Some(machine) = machine
                && is_whole_percent(&machine["load"]["cpu"])
                && is_whole_percent(&machine["load"]["memory"])
            {
                return machine;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("machine load reaches the hub")
}

#[tokio::test]
async fn loaded_spoke_machine_records_match_frozen_wire_order() {
    let expected = loaded_spoke_machine_records(Engine::Frozen).await;
    let actual = loaded_spoke_machine_records(Engine::Native).await;
    assert_eq!(actual, expected, "machine_updated and list_machines records");
}

async fn loaded_spoke_machine_records(engine: Engine) -> [String; 2] {
    let machine = Machine::new(engine, "wire-hub", "127.0.0.1:0".parse().unwrap(), None);
    let (daemon, mut dashboard) = machine.start_daemon().await;
    dashboard.checked("list_machines", json!({})).await; // Subscribe before sending link_load.

    let host = "wire-spoke";
    let mut spoke = UnixStream::connect(machine.socket_path()).await.unwrap();
    for frame in [
        json!({"type":"link_hello","version":1,"hostId":host,"serverInstanceId":"spoke-1","home":"/spoke/home"}),
        json!({"type":"link_load","load":{"cpu":13,"memory":47}}),
    ] {
        spoke.write_all(format!("{frame}\n").as_bytes()).await.unwrap();
    }
    let updated = read_loaded_spoke_event(&mut dashboard, host).await;
    let listed = dashboard.checked("list_machines", json!({})).await;
    let listed = listed["machines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["hostId"] == host)
        .expect("loaded spoke is listed");

    drop(spoke);
    drop(dashboard);
    daemon.stop().await;
    [stable_machine_wire(&updated), stable_machine_wire(listed)]
}

async fn read_loaded_spoke_event(client: &mut Client, host: &str) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let mut line = String::new();
            assert_ne!(client.socket.read_line(&mut line).await.unwrap(), 0);
            let event: Value = serde_json::from_str(&line).unwrap();
            let machine = &event["machine"];
            if event["type"] == "machine_updated" && machine["hostId"] == host && machine["load"].is_object() {
                return machine.clone();
            }
        }
    })
    .await
    .expect("loaded spoke update arrives")
}

fn stable_machine_wire(machine: &Value) -> String {
    let mut machine = machine.clone();
    let last_seen = machine.get_mut("lastSeenAt").expect("machine timestamp");
    let timestamp = last_seen.as_str().expect("timestamp is a string");
    assert!(
        pi_js_compat::date::date_parse_millis(timestamp).is_some(),
        "{timestamp}"
    );
    *last_seen = json!("timestamp");
    // serde_json preserves the key order read off the socket, even through this replacement.
    machine.to_string()
}

fn seed_movable_session(machine: &Machine, id: &str, first_message: &str) -> PathBuf {
    seed_movable_session_at(machine, id, first_message, &machine.path("work"))
}

fn seed_movable_session_at(machine: &Machine, id: &str, first_message: &str, cwd_path: &Path) -> PathBuf {
    let timestamp = "2026-11-30T12:00:00.000Z";
    let session_path = machine.path(&format!("sessions/{timestamp}_{id}.jsonl"));
    let cwd = path_text(cwd_path);
    let transcript = [
        json!({"type":"session","version":3,"id":id,"timestamp":timestamp,"cwd":cwd}),
        json!({"type":"message","id":"e1","parentId":null,"timestamp":timestamp,"message":{"role":"user","content":[{"type":"text","text":first_message}],"timestamp":1796040000000_i64}}),
        json!({"type":"message","id":"e2","parentId":"e1","timestamp":timestamp,"message":{"role":"assistant","content":[{"type":"text","text":"Done."}],"api":"headless-faux","provider":"headless-faux","model":"headless-faux-1","timestamp":1796040000000_i64,"stopReason":"stop"}}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n")
        + "\n";
    std::fs::write(&session_path, transcript).expect("write movable session transcript");
    pi_coding_agent::core::session_control_db::write_session_metadata(
        pi_coding_agent::core::session_control_db::get_control_db_path(path_text(&machine.path("state"))),
        &pi_coding_agent::core::session_control_db::WritableSessionMetadata {
            session_path: path_text(&session_path).into(),
            id: id.into(),
            cwd: cwd.into(),
            name: Some("Moved fixture".into()),
            parent_session_path: None,
            archived_at: None,
            is_archived: None,
            is_subagent: Some(false),
            subagent_name: None,
            model_provider: Some("headless-faux".to_owned()),
            model_id: Some("headless-faux-1".to_owned()),
            thinking_level: Some("off".to_owned()),
            created_at: timestamp.into(),
            modified_at: timestamp.into(),
            message_count: 2,
            first_message: first_message.into(),
        },
    )
    .expect("index movable session");
    session_path
}

fn seed_movable_subagent(machine: &Machine, id: &str, parent_path: &Path) -> PathBuf {
    let timestamp = "2026-11-30T12:00:01.000Z";
    let session_path = machine.path(&format!("sessions/{timestamp}_{id}.jsonl.zst"));
    let cwd = path_text(&machine.path("work"));
    let transcript = format!(
        "{}\n{}\n",
        json!({"type":"session","version":3,"id":id,"timestamp":timestamp,"cwd":cwd,"parentSession":path_text(parent_path)}),
        json!({"type":"message","id":"a1","parentId":null,"timestamp":timestamp,"message":{"role":"user","content":[{"type":"text","text":"helper work"}],"timestamp":1796040001000_i64}})
    );
    let compressed = zstd::stream::encode_all(transcript.as_bytes(), 0).expect("compress sub-agent transcript");
    std::fs::write(&session_path, compressed).expect("write sub-agent transcript");
    pi_coding_agent::core::session_control_db::write_session_metadata(
        pi_coding_agent::core::session_control_db::get_control_db_path(path_text(&machine.path("state"))),
        &pi_coding_agent::core::session_control_db::WritableSessionMetadata {
            session_path: path_text(&session_path).into(),
            id: id.into(),
            cwd: cwd.into(),
            name: None,
            parent_session_path: Some(path_text(parent_path).into()),
            archived_at: None,
            is_archived: None,
            is_subagent: Some(true),
            subagent_name: Some("helper".into()),
            model_provider: Some("headless-faux".to_owned()),
            model_id: Some("headless-faux-1".to_owned()),
            thinking_level: Some("off".to_owned()),
            created_at: timestamp.into(),
            modified_at: timestamp.into(),
            message_count: 1,
            first_message: "helper work".into(),
        },
    )
    .expect("index sub-agent transcript");
    session_path
}

fn assert_moved_subagent(machine: &Machine, session_path: &Path, original_child_path: &Path) {
    let db = pi_coding_agent::core::session_control_db::get_control_db_path(path_text(&machine.path("state")));
    let metadata =
        pi_coding_agent::core::session_control_db::read_session_metadata(db.clone(), path_text(session_path))
            .expect("read moved session metadata")
            .expect("moved session metadata");
    assert_eq!(metadata.id, "123e4567-e89b-12d3-a456-426614174001");
    assert_eq!(metadata.name, Some("Moved fixture".into()));
    let child_paths =
        pi_coding_agent::core::session_control_db::list_descendant_session_paths(db.clone(), path_text(session_path))
            .expect("list moved sub-agent transcript");
    assert_eq!(child_paths.len(), 1);
    assert!(child_paths[0].ends_with("123e4567-e89b-12d3-a456-426614174003.jsonl.zst"));
    let compressed = std::fs::read(PathBuf::from(child_paths[0].to_utf8_lossy())).expect("read compressed child");
    let child_text = zstd::stream::decode_all(compressed.as_slice()).expect("decompress moved child");
    let child_header: Value =
        serde_json::from_slice(child_text.split(|byte| *byte == b'\n').next().unwrap()).expect("parse child header");
    assert_eq!(child_header["parentSession"], path_text(session_path));
    let child_metadata = pi_coding_agent::core::session_control_db::read_session_metadata(db, child_paths[0].clone())
        .expect("read child metadata")
        .expect("moved child metadata");
    assert_eq!(child_metadata.is_subagent, Some(true));
    assert_eq!(child_metadata.subagent_name, Some("helper".into()));
    assert!(original_child_path.exists());
}

async fn move_session_back_and_check_replaced_archive(
    hub_client: &mut Client,
    hub_machine: &Machine,
    hub_path: &Path,
    transcript: &[u8],
    outbound_path: &Path,
) {
    let returned = hub_client
        .checked(
            "move_session",
            json!({"hostId":"spoke-id","sessionId":"123e4567-e89b-12d3-a456-426614174001","toHostId":"hub-id"}),
        )
        .await;
    let returned_path = PathBuf::from(returned["targetSessionPath"].as_str().expect("returned target path"));
    assert!(returned_path.exists());
    assert_eq!(
        std::fs::read(&returned_path).expect("read returned transcript"),
        transcript
    );
    let stale_archive = PathBuf::from(format!("{}.zst", hub_path.display()));
    assert!(!stale_archive.exists());
    let db = pi_coding_agent::core::session_control_db::get_control_db_path(path_text(&hub_machine.path("state")));
    assert!(
        pi_coding_agent::core::session_control_db::read_session_metadata(db.clone(), path_text(&stale_archive),)
            .expect("read replaced archive metadata")
            .is_none()
    );
    let metadata = pi_coding_agent::core::session_control_db::read_session_metadata(db, path_text(&returned_path))
        .expect("read returned session metadata")
        .expect("returned session metadata");
    assert_eq!(metadata.id, "123e4567-e89b-12d3-a456-426614174001");
    assert_eq!(metadata.name, Some("Moved fixture".into()));
    assert!(!outbound_path.exists());
    assert!(PathBuf::from(format!("{}.zst", outbound_path.display())).exists());
    let archived = hub_client.checked("list_archived_sessions", json!({})).await;
    assert!(
        archived["sessions"]
            .as_array()
            .expect("archived sessions")
            .iter()
            .all(|entry| entry["sessionId"] != "123e4567-e89b-12d3-a456-426614174001")
    );
}

async fn move_spoke_session_to_hub(hub_client: &mut Client, spoke_path: &Path) {
    let inbound = hub_client
        .checked(
            "move_session",
            json!({"hostId":"spoke-id","sessionId":"123e4567-e89b-12d3-a456-426614174002","toHostId":"hub-id"}),
        )
        .await;
    let inbound_path = PathBuf::from(inbound["targetSessionPath"].as_str().expect("returned target path"));
    assert!(inbound_path.exists());
    assert!(!spoke_path.exists());
    assert!(PathBuf::from(format!("{}.zst", spoke_path.display())).exists());
}

async fn move_session_to_missing_folder(hub_client: &mut Client, machine: &Machine) {
    let missing_cwd = machine.path("scratch/notes");
    let missing_session = seed_movable_session_at(
        machine,
        "123e4567-e89b-12d3-a456-426614174004",
        "empty folder move",
        &missing_cwd,
    );
    assert!(!missing_cwd.exists());
    let created = hub_client
        .checked(
            "move_session",
            json!({"sessionId":"123e4567-e89b-12d3-a456-426614174004","toHostId":"spoke-id"}),
        )
        .await;
    assert_eq!(created["folder"]["action"], "create");
    assert_eq!(
        created["folder"]["message"],
        format!("Created {}; the folder is empty.", missing_cwd.display())
    );
    assert!(missing_cwd.is_dir());
    assert!(!missing_session.exists());
    assert!(PathBuf::from(format!("{}.zst", missing_session.display())).exists());
}

async fn reject_move_with_duplicate_id(hub_client: &mut Client, hub_machine: &Machine, spoke_machine: &Machine) {
    let duplicate_id = "123e4567-e89b-12d3-a456-426614174005";
    let source_duplicate = seed_movable_session(hub_machine, duplicate_id, "source copy");
    let target_duplicate = seed_movable_session(spoke_machine, duplicate_id, "target copy");
    let duplicate = hub_client
        .request("move_session", json!({"sessionId":duplicate_id,"toHostId":"spoke-id"}))
        .await;
    assert_eq!(duplicate["success"], false);
    assert_eq!(duplicate["error"]["code"], "already_exists");
    assert!(source_duplicate.exists());
    assert!(target_duplicate.exists());
    assert_eq!(hub_machine.live_sessions(), Vec::<Value>::new());
}

async fn mixed_move(hub_engine: Engine, spoke_engine: Engine) {
    let model = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = model.local_addr().unwrap();
    let hub_machine = Machine::new(hub_engine, "hub-id", endpoint, None);
    let spoke_machine = Machine::new(spoke_engine, "spoke-id", endpoint, Some(&hub_machine));
    let padding = "x".repeat(1_100_000);
    let hub_path = seed_movable_session(&hub_machine, "123e4567-e89b-12d3-a456-426614174001", &padding);
    let hub_transcript = std::fs::read_to_string(&hub_path).expect("read source transcript fixture");
    let hub_child_path = seed_movable_subagent(&hub_machine, "123e4567-e89b-12d3-a456-426614174003", &hub_path);
    let spoke_path = seed_movable_session(&spoke_machine, "123e4567-e89b-12d3-a456-426614174002", "from spoke");
    let (hub, mut hub_client) = hub_machine.start_daemon().await;
    let (spoke, spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut hub_client, "spoke-id").await;
    let previous = Session {
        id: "123e4567-e89b-12d3-a456-426614174001".to_owned(),
        runtime: String::new(),
        path: path_text(&hub_path),
    };
    let _worker_session = Session::resume(&mut hub_client, &previous, &hub_machine.path("work")).await;
    let active_id = "123e4567-e89b-12d3-a456-426614174001";
    assert_eq!(hub_machine.live_sessions(), vec![json!(active_id)]);

    let dry_run = hub_client
        .checked(
            "move_session",
            json!({"sessionId":"123e4567-e89b-12d3-a456-426614174001","toHostId":"spoke-id","dryRun":true}),
        )
        .await;
    assert_eq!(dry_run["dryRun"], true);
    assert_eq!(dry_run["mode"], "full");
    assert_eq!(dry_run["folder"]["action"], "existing");
    assert!(hub_path.exists());
    assert_eq!(hub_machine.live_sessions(), vec![json!(active_id)]);

    let outbound = hub_client
        .checked(
            "move_session",
            json!({"sessionId":"123e4567-e89b-12d3-a456-426614174001","toHostId":"spoke-id"}),
        )
        .await;
    let outbound_path = PathBuf::from(outbound["targetSessionPath"].as_str().expect("target path"));
    assert_eq!(outbound["archivedOn"], "hub-id");
    assert_eq!(outbound["archivedPath"], format!("{}.zst", hub_path.display()));
    assert_eq!(
        outbound["folder"]["message"],
        format!("Uses the existing folder {}.", hub_machine.path("work").display())
    );
    assert!(outbound_path.exists());
    assert!(std::fs::read(&outbound_path).expect("read moved transcript") == hub_transcript.as_bytes());
    assert!(!hub_path.exists());
    assert!(PathBuf::from(format!("{}.zst", hub_path.display())).exists());
    assert!(spoke_machine.live_sessions().is_empty());
    assert_moved_subagent(&spoke_machine, &outbound_path, &hub_child_path);

    move_session_back_and_check_replaced_archive(
        &mut hub_client,
        &hub_machine,
        &hub_path,
        hub_transcript.as_bytes(),
        &outbound_path,
    )
    .await;

    move_spoke_session_to_hub(&mut hub_client, &spoke_path).await;
    move_session_to_missing_folder(&mut hub_client, &hub_machine).await;
    reject_move_with_duplicate_id(&mut hub_client, &hub_machine, &spoke_machine).await;

    drop(hub_client);
    drop(spoke_client);
    spoke.stop().await;
    hub.stop().await;
}

#[tokio::test]
async fn native_hub_moves_to_frozen_spoke_and_frozen_spoke_moves_back_to_native_hub() {
    mixed_move(Engine::Native, Engine::Frozen).await;
}

#[tokio::test]
async fn frozen_hub_moves_to_native_spoke_and_native_spoke_moves_back_to_frozen_hub() {
    mixed_move(Engine::Frozen, Engine::Native).await;
}

#[tokio::test]
async fn move_unwritable_target_reports_node_open_error() {
    use std::os::unix::fs::PermissionsExt;

    let provider = "127.0.0.1:0".parse().unwrap();
    let home = Machine::new(Engine::Native, "home", provider, None);
    let work = Machine::new(Engine::Native, "work", provider, Some(&home));
    let id = "123e4567-e89b-12d3-a456-426614174008";
    let transcript = seed_movable_session(&home, id, "A session to move");
    let (hub, mut client) = home.start_daemon().await;
    let (spoke, spoke_client) = work.start_daemon().await;
    wait_online(&mut client, "work").await;

    let directory = work.path("sessions");
    let permissions = std::fs::metadata(&directory).unwrap().permissions();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o555)).unwrap();
    let response = client
        .request("move_session", json!({"sessionId":id,"toHostId":"work"}))
        .await;
    std::fs::set_permissions(&directory, permissions).unwrap();
    drop(spoke_client);
    spoke.stop().await;
    hub.stop().await;

    assert_eq!(response["success"], false, "{response}");
    assert_eq!(response["error"]["code"], "server_error", "{response}");
    let target = directory.join(transcript.file_name().unwrap());
    let prefix = format!("work: EACCES: permission denied, open '{}.move-temp-", target.display());
    let uuid = r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}";
    let expected = regex::Regex::new(&format!(r"\A{}{uuid}'\z", regex::escape(&prefix))).unwrap();
    let message = response["error"]["message"].as_str().unwrap();
    assert!(expected.is_match(message), "unexpected error: {message}");
    assert!(transcript.is_file());
}

#[tokio::test]
async fn a_running_turn_is_not_moved() {
    for hub_engine in [Engine::Native, Engine::Frozen] {
        let mut model = Model::new().await;
        let hub_machine = Machine::new(hub_engine, "hub-id", model.endpoint, None);
        let spoke_engine = match hub_engine {
            Engine::Native => Engine::Frozen,
            Engine::Frozen => Engine::Native,
        };
        let spoke_machine = Machine::new(spoke_engine, "spoke-id", model.endpoint, Some(&hub_machine));
        let (hub, mut hub_client) = hub_machine.start_daemon().await;
        let (spoke, spoke_client) = spoke_machine.start_daemon().await;
        wait_online(&mut hub_client, "spoke-id").await;
        let session = Session::start(&mut hub_client, json!(hub_machine.path("work")), false).await;
        let mut move_client = Client::new(
            UnixStream::connect(hub_machine.socket_path())
                .await
                .expect("move client socket"),
        );
        let session_id = session.id.clone();
        let runtime_id = session.runtime.clone();
        let prompt = tokio::spawn(async move {
            hub_client
                .request(
                    "session_rpc",
                    json!({"sessionId":session_id,"runtimeInstanceId":runtime_id,"command":{"type":"prompt","message":"hold this turn"}}),
                )
                .await
        });
        let pending = model.next().await;
        let refused = move_client
            .request("move_session", json!({"sessionId":session.id,"toHostId":"spoke-id"}))
            .await;
        assert_eq!(refused["success"], false);
        assert_eq!(refused["error"]["code"], "not_idle");
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("a turn is running")
        );
        assert!(spoke_machine.live_sessions().is_empty());

        pending.respond(None, "end_turn", json!({"reason":"done"})).await;
        assert_eq!(prompt.await.expect("prompt task")["success"], true);
        session.stop(&mut move_client).await;
        drop(move_client);
        drop(spoke_client);
        spoke.stop().await;
        hub.stop().await;
        model.finish().await.unwrap();
    }
}

#[tokio::test]
async fn a_compacting_session_is_not_moved() {
    for hub_engine in [Engine::Native, Engine::Frozen] {
        let mut model = Model::new().await;
        let mut hub_machine = Machine::new(hub_engine, "hub-id", model.endpoint, None);
        // Keep only the newest two messages, so the first turn is old enough to compact.
        hub_machine.settings["compaction"] = json!({"keepRecentMessages":2});
        hub_machine.write_settings();
        let spoke_engine = match hub_engine {
            Engine::Native => Engine::Frozen,
            Engine::Frozen => Engine::Native,
        };
        let spoke_machine = Machine::new(spoke_engine, "spoke-id", model.endpoint, Some(&hub_machine));
        let (hub, mut client) = hub_machine.start_daemon().await;
        let (spoke, spoke_client) = spoke_machine.start_daemon().await;
        wait_online(&mut client, "spoke-id").await;
        let session = Session::start(&mut client, json!(hub_machine.path("work")), false).await;
        for message in ["old question", "latest question"] {
            session
                .rpc_data(&mut client, json!({"type":"prompt","message":message}))
                .await;
            // Answer every model call of the turn (reminders can add follow-ups) until it settles.
            loop {
                if let Ok(request) = tokio::time::timeout(Duration::from_millis(500), model.next()).await {
                    request
                        .respond(Some("Noted."), "end_turn", json!({"reason":"done"}))
                        .await;
                    continue;
                }
                if session.rpc_data(&mut client, json!({"type":"get_state"})).await["isStreaming"] == false {
                    break;
                }
            }
        }
        let mut compact_client = Client::new(
            UnixStream::connect(hub_machine.socket_path())
                .await
                .expect("compact client socket"),
        );
        let compact_command =
            json!({"sessionId":session.id,"runtimeInstanceId":session.runtime,"command":{"type":"compact"}});
        let attach = json!({"sessionId":session.id,"mode":"control"});
        client
            .checked(
                "detach_session",
                json!({"sessionId":session.id,"runtimeInstanceId":session.runtime}),
            )
            .await;
        compact_client.checked("attach_session", attach).await;
        let compaction = tokio::spawn(async move { compact_client.request("session_rpc", compact_command).await });
        let mut compaction = compaction;
        let held_summary = tokio::select! {
            request = model.next() => request,
            reply = &mut compaction => panic!("compaction finished without a model call: {reply:?}"),
        };

        let refused = refused_move(&mut client, &session.id).await;
        assert!(
            refused.as_str().unwrap().contains("it is compacting"),
            "{hub_engine:?} hub: {refused}"
        );
        assert!(spoke_machine.live_sessions().is_empty());
        held_summary
            .respond(
                Some("Summary of the old question."),
                "end_turn",
                json!({"reason":"done"}),
            )
            .await;
        // Compaction can make further summary calls; answer them until it replies.
        let compacted = loop {
            tokio::select! {
                request = model.next() => {
                    request.respond(Some("Summary."), "end_turn", json!({"reason":"done"})).await;
                }
                reply = &mut compaction => break reply.expect("compaction task"),
            }
        };
        assert_eq!(compacted["data"]["response"]["success"], true, "{compacted}");
        drop(spoke_client);
        spoke.stop().await;
        hub.stop().await;
        model.finish().await.unwrap();
    }
}

fn seed_active_agent(machine: &Machine, session_path: &Path, id: &str, name: &str, agent_type: &str, lifecycle: &str) {
    let now = "2026-11-30T12:00:00.000Z";
    let agent = json!({"id":id,"parentId":"main","displayName":name,"agentType":agent_type,"lifecycle":lifecycle,
        "revision":1,"createdAt":now,"updatedAt":now,"cwd":path_text(&machine.path("work")),
        "permission":{"policy":"on-request","narrowed":true},"model":{"providerId":"headless-faux","modelId":"headless-faux-1"}});
    pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent(
        pi_coding_agent::core::session_control_db::get_control_db_path(path_text(&machine.path("state"))),
        path_text(session_path),
        &id.into(),
        &(&agent).into(),
    )
    .expect("seed agent record");
}

/// Returns the stdout reader so the process never writes into a closed pipe.
async fn wait_for_rpc_answer(process: &mut Child) -> tokio::io::Lines<BufReader<tokio::process::ChildStdout>> {
    let mut stdin = process.stdin.take().expect("rpc stdin");
    stdin
        .write_all(b"{\"id\":\"ready\",\"type\":\"get_state\"}\n")
        .await
        .unwrap();
    let mut lines = BufReader::new(process.stdout.take().expect("rpc stdout")).lines();
    tokio::time::timeout(TIMEOUT, async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if serde_json::from_str::<Value>(&line).is_ok_and(|frame| frame["id"] == "ready") {
                return;
            }
        }
        panic!("rpc process closed stdout before answering");
    })
    .await
    .expect("rpc process answers get_state");
    process.stdin = Some(stdin);
    lines
}

async fn refused_move(client: &mut Client, id: &str) -> Value {
    let refused = client
        .request("move_session", json!({"sessionId":id,"toHostId":"spoke-id"}))
        .await;
    assert_eq!(refused["success"], false, "{refused}");
    assert_eq!(refused["error"]["code"], "not_idle", "{refused}");
    refused["error"]["message"].clone()
}

#[tokio::test]
async fn sub_agents_background_jobs_and_external_writers_block_a_move() {
    for hub_engine in [Engine::Native, Engine::Frozen] {
        let provider = "127.0.0.1:0".parse().unwrap();
        let hub_machine = Machine::new(hub_engine, "hub-id", provider, None);
        let spoke_engine = match hub_engine {
            Engine::Native => Engine::Frozen,
            Engine::Frozen => Engine::Native,
        };
        let spoke_machine = Machine::new(spoke_engine, "spoke-id", provider, Some(&hub_machine));
        let id = "123e4567-e89b-12d3-a456-426614174011";
        let transcript = seed_movable_session(&hub_machine, id, "Busy session");
        seed_active_agent(&hub_machine, &transcript, "agent_1", "helper", "explore", "running");
        seed_active_agent(
            &hub_machine,
            &transcript,
            "bash_1",
            "sleep job",
            "background",
            "running",
        );
        let (hub, mut client) = hub_machine.start_daemon().await;
        let (spoke, spoke_client) = spoke_machine.start_daemon().await;
        wait_online(&mut client, "spoke-id").await;

        assert_eq!(
            refused_move(&mut client, id).await,
            "Only an idle session can move: sub-agents are running: helper (running); background jobs are running: sleep job.",
            "{hub_engine:?} hub"
        );

        // With the agents finished, a pi process outside the server still owns the transcript.
        seed_active_agent(&hub_machine, &transcript, "agent_1", "helper", "explore", "completed");
        seed_active_agent(
            &hub_machine,
            &transcript,
            "bash_1",
            "sleep job",
            "background",
            "completed",
        );
        let mut external = hub_machine
            .command()
            .args(["--mode", "rpc", "--session"])
            .arg(&transcript)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("external pi writer");
        // Startup registers the mailbox listener twice (session start, then extension binding);
        // a directory read racing the second write sees a future heartbeat and reports the
        // session ended. An RPC answer means both registrations are done.
        let _external_stdout = wait_for_rpc_answer(&mut external).await;
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let sessions = client.checked("list_sessions", json!({})).await;
                let live = sessions["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|session| session["sessionId"] == id && session["status"] != "ended");
                if live {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the server lists the external writer as live");
        assert_eq!(
            refused_move(&mut client, id).await,
            "Only an idle session can move: it is open in a pi process that this server does not own (a terminal); quit it there first.",
            "{hub_engine:?} hub"
        );
        external.kill().await.unwrap();

        assert!(spoke_machine.live_sessions().is_empty());
        assert!(transcript.is_file(), "a refused move leaves the transcript in place");
        drop(spoke_client);
        spoke.stop().await;
        hub.stop().await;
    }
}

fn seed_compacted_session(machine: &Machine, id: &str, old_text: &str) -> PathBuf {
    let timestamp = "2026-11-30T13:00:00.000Z";
    let session_path = machine.path(&format!("sessions/{timestamp}_{id}.jsonl"));
    let cwd = path_text(&machine.path("work"));
    let entries = [
        json!({"type":"session","version":3,"id":id,"timestamp":timestamp,"cwd":cwd}),
        json!({"type":"message","id":"e1","parentId":null,"timestamp":timestamp,"message":{"role":"user","content":[{"type":"text","text":old_text}],"timestamp":1796043600000_i64}}),
        json!({"type":"message","id":"e2","parentId":"e1","timestamp":timestamp,"message":{"role":"assistant","content":[{"type":"text","text":"Old answer"}],"api":"headless-faux","provider":"headless-faux","model":"headless-faux-1","timestamp":1796043600000_i64,"stopReason":"stop"}}),
        json!({"type":"message","id":"e3","parentId":"e2","timestamp":timestamp,"message":{"role":"user","content":[{"type":"text","text":"Kept question"}],"timestamp":1796043600000_i64}}),
        json!({"type":"message","id":"e4","parentId":"e3","timestamp":timestamp,"message":{"role":"assistant","content":[{"type":"text","text":"Kept answer"}],"api":"headless-faux","provider":"headless-faux","model":"headless-faux-1","timestamp":1796043600000_i64,"stopReason":"stop"}}),
        json!({"type":"compaction","id":"e5","parentId":"e4","timestamp":timestamp,"summary":"Summary of old work","firstKeptEntryId":"e3","tokensBefore":1000}),
        json!({"type":"message","id":"e6","parentId":"e5","timestamp":timestamp,"message":{"role":"user","content":[{"type":"text","text":"New question"}],"timestamp":1796043600000_i64}}),
        json!({"type":"message","id":"e7","parentId":"e6","timestamp":timestamp,"message":{"role":"assistant","content":[{"type":"text","text":"New answer"}],"api":"headless-faux","provider":"headless-faux","model":"headless-faux-1","timestamp":1796043600000_i64,"stopReason":"stop"}}),
    ];
    let transcript = entries.iter().map(Value::to_string).collect::<Vec<_>>().join("\n") + "\n";
    std::fs::write(&session_path, transcript).expect("write compacted transcript");
    pi_coding_agent::core::session_control_db::write_session_metadata(
        pi_coding_agent::core::session_control_db::get_control_db_path(path_text(&machine.path("state"))),
        &pi_coding_agent::core::session_control_db::WritableSessionMetadata {
            session_path: path_text(&session_path).into(),
            id: id.into(),
            cwd: cwd.into(),
            name: Some("Compacted fixture".into()),
            parent_session_path: None,
            archived_at: None,
            is_archived: None,
            is_subagent: Some(false),
            subagent_name: None,
            model_provider: Some("headless-faux".to_owned()),
            model_id: Some("headless-faux-1".to_owned()),
            thinking_level: Some("off".to_owned()),
            created_at: timestamp.into(),
            modified_at: timestamp.into(),
            message_count: entries.len() as i64 - 1,
            first_message: old_text.into(),
        },
    )
    .expect("index compacted transcript");
    session_path
}

async fn mixed_tail_move(hub_engine: Engine, spoke_engine: Engine) {
    let model = Model::new().await;
    let mut hub_machine = Machine::new(hub_engine, "hub-id", model.endpoint, None);
    hub_machine.set_move_limit("2000");
    let spoke_machine = Machine::new(spoke_engine, "spoke-id", model.endpoint, Some(&hub_machine));
    let old_text = format!("Old question {}", "x".repeat(3000));
    let compacted_path = seed_compacted_session(&hub_machine, "123e4567-e89b-12d3-a456-426614174006", &old_text);
    let uncompacted_path = seed_movable_session(
        &hub_machine,
        "123e4567-e89b-12d3-a456-426614174007",
        &format!("Long question {}", "x".repeat(3000)),
    );
    let (hub, mut client) = hub_machine.start_daemon().await;
    let (spoke, spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut client, "spoke-id").await;

    let moved = client
        .checked(
            "move_session",
            json!({"sessionId":"123e4567-e89b-12d3-a456-426614174006","toHostId":"spoke-id"}),
        )
        .await;
    assert_eq!(moved["mode"], "tail");
    assert_eq!(moved["olderHistory"]["hostId"], "hub-id");
    assert_eq!(
        moved["olderHistory"]["sessionId"],
        "123e4567-e89b-12d3-a456-426614174006"
    );
    assert_eq!(
        moved["olderHistory"]["sessionPath"],
        format!("{}.zst", compacted_path.display())
    );
    let target_path = PathBuf::from(moved["targetSessionPath"].as_str().expect("tail target path"));
    let target_text = std::fs::read_to_string(&target_path).expect("read moved tail");
    let entries = target_text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("tail entry JSON"))
        .collect::<Vec<_>>();
    assert_eq!(entries[0]["id"], "123e4567-e89b-12d3-a456-426614174006");
    assert_eq!(entries[1]["type"], "custom");
    assert_eq!(entries[1]["customType"], "older_history");
    assert_eq!(entries[1]["data"]["hostId"], "hub-id");
    assert_eq!(entries[2]["id"], "e3");
    assert_eq!(entries[2]["parentId"], entries[1]["id"]);
    assert_eq!(
        entries
            .iter()
            .filter_map(|entry| entry["id"].as_str())
            .skip(2)
            .collect::<Vec<_>>(),
        vec!["e3", "e4", "e5", "e6", "e7"]
    );
    assert!(target_text.contains("Summary of old work"));
    assert!(target_text.contains("Kept question"));
    assert!(!target_text.contains("Old question"));

    let refused = client
        .request(
            "move_session",
            json!({"sessionId":"123e4567-e89b-12d3-a456-426614174007","toHostId":"spoke-id"}),
        )
        .await;
    assert_eq!(refused["success"], false);
    assert_eq!(refused["error"]["code"], "no_compaction");
    assert!(uncompacted_path.exists());

    drop(client);
    drop(spoke_client);
    spoke.stop().await;
    hub.stop().await;
    model.finish().await.unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn dry_run_scans_large_transcript_without_blocking_machine_list() {
    let provider = "127.0.0.1:0".parse().unwrap();
    let mut home = Machine::new(Engine::Native, "home", provider, None);
    home.set_move_limit("1");
    let work = Machine::new(Engine::Native, "work", provider, Some(&home));
    let id = "123e4567-e89b-12d3-a456-426614174009";
    let path = seed_compacted_session(&home, id, "Old text placeholder");
    // The child's size puts the move over the limit even though the FIFO reports zero bytes.
    seed_movable_subagent(&home, "123e4567-e89b-12d3-a456-426614174010", &path);
    let transcript = std::fs::read_to_string(&path)
        .unwrap()
        .replace("Old text placeholder", &"x".repeat(1024 * 1024));
    std::fs::remove_file(&path).unwrap();
    rustix::fs::mkfifoat(rustix::fs::CWD, &path, rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR).unwrap();

    let (hub, mut list_client) = home.start_daemon().await;
    let (spoke, spoke_client) = work.start_daemon().await;
    wait_online(&mut list_client, "work").await;
    let mut move_client = Client::new(UnixStream::connect(home.socket_path()).await.unwrap());
    let scan = tokio::spawn(async move {
        move_client
            .request("move_session", json!({"sessionId":id,"toHostId":"work","dryRun":true}))
            .await
    });
    let mut writer = tokio::time::timeout(TIMEOUT, async {
        let options = tokio::net::unix::pipe::OpenOptions::new();
        loop {
            match options.open_sender(&path) {
                Err(error) if error.raw_os_error() == Some(rustix::io::Errno::NXIO.raw_os_error()) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                result => break result.expect("open transcript FIFO for writing"),
            }
        }
    })
    .await
    .expect("move opened the transcript for scanning");
    tokio::time::timeout(TIMEOUT, writer.write_all(transcript.as_bytes()))
        .await
        .expect("move reads transcript data")
        .unwrap();

    let listed = tokio::time::timeout(Duration::from_secs(3), list_client.request("list_machines", json!({}))).await;
    drop(writer); // Only now can the scan see EOF and finish.
    let planned = scan.await.unwrap();
    drop(spoke_client);
    spoke.stop().await;
    hub.stop().await;

    assert_eq!(planned["success"], true, "{planned}");
    assert_eq!(planned["data"]["mode"], "tail", "{planned}");
    let machines = listed.expect("list_machines must respond before the transcript reaches EOF");
    assert_eq!(machines["success"], true, "{machines}");
}

#[tokio::test]
async fn native_large_session_moves_from_its_latest_compaction_and_requires_compaction() {
    mixed_tail_move(Engine::Native, Engine::Frozen).await;
}

#[tokio::test]
async fn frozen_large_session_moves_from_its_latest_compaction_and_requires_compaction() {
    mixed_tail_move(Engine::Frozen, Engine::Native).await;
}

fn tool_text(result: &Value) -> String {
    result["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn successful_tool_text(result: &Value) -> String {
    assert_ne!(result["isError"], true, "tool failed: {result}");
    tool_text(result)
}

async fn remote_tool_checks(hub: &mut Client, hub_machine: &Machine, spoke: &Machine, spoke_client: &mut Client) {
    let parent = Session::start(hub, json!(hub_machine.path("work")), false).await;
    let result = parent.call_tool(hub, "bash", json!({"host":"spoke-id","cwd":spoke.path("work"),"command":"printf '%s\\n%s\\n' \"$PI_SERVER_HOST_ID\" \"$PWD\""})).await;
    let text = successful_tool_text(&result);
    assert!(
        text.contains("spoke-id") && text.contains(&path_text(&spoke.path("work"))),
        "{result}"
    );

    let local = parent
        .call_tool(
            hub,
            "bash",
            json!({"host":"hub-id","cwd":"/not-used","command":"printf '%s\\n%s\\n' \"$PI_SERVER_HOST_ID\" \"$PWD\""}),
        )
        .await;
    let text = successful_tool_text(&local);
    assert!(
        text.contains("hub-id") && text.contains(&path_text(&hub_machine.path("work"))),
        "{local}"
    );

    for count in [1, 2] {
        let result = parent.call_tool(hub, "pyrun_eval", json!({"host":"spoke-id","cwd":spoke.path("work"),"session_id":"fixture-context","code":"import os; ctx['n'] = ctx.get('n', 0) + 1; print('count=' + str(ctx['n'])); print(os.getcwd()); print(os.environ['PI_SERVER_HOST_ID'])"})).await;
        let text = successful_tool_text(&result);
        assert!(
            text.contains(&format!("count={count}"))
                && text.contains(&path_text(&spoke.path("work")))
                && text.contains("spoke-id"),
            "{result}"
        );
    }

    let browser = json!({"host":"spoke-id","commands":[["get","url"]]});
    let first = parent.call_tool(hub, "browser-cli", browser.clone()).await;
    let first = successful_tool_text(&first);
    assert!(
        first.contains("spoke-id:") && first.trim().ends_with(&format!(":{}", path_text(&spoke.path("home")))),
        "{first}"
    );
    let second = parent.call_tool(hub, "browser-cli", browser).await;
    assert_eq!(first, successful_tool_text(&second), "dedicated tab key must persist");

    let result = parent
        .call_tool(hub, "bash", json!({"host":"offline-fixture","command":"true"}))
        .await;
    assert_eq!(result["isError"], true, "{result}");
    assert!(tool_text(&result).contains("machine_offline"), "{result}");

    assert!(!spoke.live_sessions().is_empty(), "remote workers must actually run");
    let visible = spoke_client.checked("list_sessions", json!({})).await;
    assert!(
        visible["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["owner"] != "server"),
        "{visible}"
    );
    parent.stop(hub).await;
    tokio::time::timeout(TIMEOUT, async {
        while !spoke.live_sessions().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("parent shutdown stops all cached remote tool workers");
}

async fn remote_connector_checks(spoke_client: &mut Client, spoke: &Machine, hub: &Machine) {
    let caller = Session::start(spoke_client, json!(spoke.path("work")), false).await;
    let result = caller.call_tool(spoke_client, "bash", json!({"host":"hub-id", "cwd":hub.path("work"), "command":"printf '%s\\n%s\\n' \"$PI_SERVER_HOST_ID\" \"$PWD\""})).await;
    let text = successful_tool_text(&result);
    assert!(
        text.contains("hub-id") && text.contains(&path_text(&hub.path("work"))),
        "{result}"
    );
    caller.stop(spoke_client).await;
    tokio::time::timeout(TIMEOUT, async {
        while !hub.live_sessions().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("spoke caller stops the remote hub tool worker");
}

#[tokio::test]
async fn native_hub_calls_frozen_spoke_tools() {
    mixed_tools(Engine::Native, Engine::Frozen).await;
}

#[tokio::test]
async fn frozen_hub_calls_native_spoke_tools() {
    mixed_tools(Engine::Frozen, Engine::Native).await;
}

async fn mixed_tools(hub_engine: Engine, spoke_engine: Engine) {
    // The model is configured but no model should be requested by programmatic tool calls.
    let model = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = model.local_addr().unwrap();
    let hub_machine = Machine::new(hub_engine, "hub-id", endpoint, None);
    let spoke_machine = Machine::new(spoke_engine, "spoke-id", endpoint, Some(&hub_machine));
    let (hub, mut hub_client) = hub_machine.start_daemon().await;
    let (spoke, mut spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut hub_client, "spoke-id").await;
    remote_tool_checks(&mut hub_client, &hub_machine, &spoke_machine, &mut spoke_client).await;
    remote_connector_checks(&mut spoke_client, &spoke_machine, &hub_machine).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), model.accept())
            .await
            .is_err(),
        "no provider request expected"
    );
    drop(hub_client);
    drop(spoke_client);
    spoke.stop().await;
    hub.stop().await;
}

#[tokio::test]
async fn server_allow_remote_execution_refusal_interoperates_in_both_directions() {
    remote_execution_refusal_pair(Engine::Native, Engine::Frozen).await;
    remote_execution_refusal_pair(Engine::Frozen, Engine::Native).await;
}

async fn remote_execution_refusal_pair(hub_engine: Engine, spoke_engine: Engine) {
    let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = provider.local_addr().unwrap();
    let hub_machine = Machine::new(hub_engine, "hub-id", endpoint, None);
    let mut spoke_machine = Machine::new(spoke_engine, "spoke-id", endpoint, Some(&hub_machine));
    spoke_machine.settings["server"]["allowRemoteExecution"] = json!(false);
    spoke_machine.write_settings();

    let (hub, mut hub_client) = hub_machine.start_daemon().await;
    let (spoke, mut spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut hub_client, "spoke-id").await;
    wait_machine_load(&mut hub_client, "hub-id").await;
    wait_machine_load(&mut hub_client, "spoke-id").await;

    let refusal_message = "spoke-id refuses remote tools and sub-agents (server.allowRemoteExecution is false)";
    let remote_tool = hub_client
        .request(
            "start_session",
            json!({"hostId":"spoke-id","cwd":path_text(&spoke_machine.path("work")),"toolSession":true}),
        )
        .await;
    assert_eq!(remote_tool["success"], false, "{remote_tool}");
    assert_eq!(remote_tool["error"]["code"], "remote_execution_refused");
    assert_eq!(remote_tool["error"]["message"], refusal_message);

    let remote_child = hub_client
        .request(
            "start_session",
            json!({"hostId":"spoke-id","cwd":path_text(&spoke_machine.path("work")),"parent":null}),
        )
        .await;
    assert_eq!(remote_child["success"], false, "{remote_child}");
    assert_eq!(remote_child["error"]["code"], "remote_execution_refused");
    assert_eq!(remote_child["error"]["message"], refusal_message);
    assert!(
        spoke_machine.live_sessions().is_empty(),
        "refused starts must not create workers"
    );

    let remote_session = hub_client
        .checked(
            "start_session",
            json!({"hostId":"spoke-id","cwd":path_text(&spoke_machine.path("work"))}),
        )
        .await;
    let remote_session = &remote_session["session"];
    hub_client
        .checked(
            "stop_session",
            json!({
                "hostId":"spoke-id",
                "sessionId":remote_session["sessionId"],
                "runtimeInstanceId":remote_session["runtimeInstanceId"]
            }),
        )
        .await;

    let local_session = spoke_client
        .checked(
            "start_session",
            json!({"cwd":path_text(&spoke_machine.path("work")),"toolSession":true}),
        )
        .await;
    let local_session = &local_session["session"];
    spoke_client
        .checked(
            "stop_session",
            json!({
                "sessionId":local_session["sessionId"],
                "runtimeInstanceId":local_session["runtimeInstanceId"]
            }),
        )
        .await;

    assert!(
        tokio::time::timeout(Duration::from_millis(80), provider.accept())
            .await
            .is_err(),
        "session setup must not contact the provider"
    );
    drop(spoke_client);
    spoke.stop().await;
    let offline_machines = hub_client.checked("list_machines", json!({})).await;
    let offline_spoke = offline_machines["machines"]
        .as_array()
        .and_then(|machines| machines.iter().find(|machine| machine["hostId"] == "spoke-id"))
        .expect("offline spoke remains listed");
    assert_eq!(offline_spoke["status"], "offline");
    assert!(offline_spoke.get("load").is_none());
    drop(hub_client);
    hub.stop().await;
}

async fn start_owned_tool(client: &mut Client, machine: &Machine, owner_host: &str, pid: u32) -> Session {
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(pid).unwrap();
    let data = client
        .checked(
            "start_session",
            json!({
                "hostId":machine.host,"cwd":machine.path("work"),"toolSession":true,
                "toolOwner":{"hostId":owner_host,"process":identity}
            }),
        )
        .await;
    let session = &data["session"];
    Session {
        id: session["sessionId"].as_str().unwrap().to_owned(),
        runtime: session["runtimeInstanceId"].as_str().unwrap().to_owned(),
        path: session["sessionPath"].as_str().unwrap().to_owned(),
    }
}

fn short_lived_owner() -> Child {
    Command::new("sleep").arg("60").kill_on_drop(true).spawn().unwrap()
}

async fn wait_for_tool_owner_exit(client: &mut Client, machine: &Machine, session: &Session) {
    // Relayed owners are probed through a hub connection with a 5 s bound; allow loaded hosts several probes.
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let response = client
                .request(
                    "attach_session",
                    json!({"hostId":machine.host,"sessionId":session.id,"mode":"observe"}),
                )
                .await;
            if response["success"] == false {
                // A stopping worker whose stdin already closed answers like frozen server-worker.ts.
                let stopping = response["error"]["code"] == "server_error"
                    && response["error"]["message"] == "RPC worker stdin is closed";
                assert!(
                    stopping
                        || matches!(
                            response["error"]["code"].as_str(),
                            Some("not_running" | "not_attachable")
                        ),
                    "{response}"
                );
                if !machine.live_sessions().contains(&json!(session.id)) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("dead owner tool worker must stop");
}

#[tokio::test]
async fn tool_owner_death_reaps_local_and_relayed_workers_only() {
    let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_machine = Machine::new(Engine::Native, "hub-id", provider.local_addr().unwrap(), None);
    let spoke_machine = Machine::new(
        Engine::Native,
        "spoke-id",
        provider.local_addr().unwrap(),
        Some(&hub_machine),
    );
    let (hub, mut client) = hub_machine.start_daemon().await;
    let (spoke, mut spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut client, "spoke-id").await;
    let mut owner = short_lived_owner();
    let pid = owner.id().unwrap();
    let local = start_owned_tool(&mut client, &hub_machine, hub_machine.host, pid).await;
    let relayed = start_owned_tool(&mut client, &spoke_machine, hub_machine.host, pid).await;
    let reverse = start_owned_tool(&mut client, &hub_machine, spoke_machine.host, pid).await;
    let neighbor = start_owned_tool(&mut client, &spoke_machine, hub_machine.host, std::process::id()).await;
    let ordinary = Session::start(&mut spoke_client, json!(spoke_machine.path("work")), false).await;
    owner.kill().await.unwrap();
    wait_for_tool_owner_exit(&mut client, &hub_machine, &local).await;
    wait_for_tool_owner_exit(&mut client, &spoke_machine, &relayed).await;
    wait_for_tool_owner_exit(&mut client, &hub_machine, &reverse).await;
    Session::attach(&mut spoke_client, neighbor.id, neighbor.path).await;
    ordinary.rpc_data(&mut spoke_client, json!({"type":"get_state"})).await;
    spoke.stop().await;
    hub.stop().await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn tool_owner_stop_finishes_before_daemon_shutdown() {
    use pi_coding_agent::core::runtime_process::{read_process_identity, read_process_identity_liveness};
    use pi_coding_agent::core::session_control_db::{RuntimeMailboxAddress, read_runtime_mailbox_listener};
    use rustix::process::{Pid, Signal, kill_process};

    let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let machine = Machine::new(Engine::Native, "hub-id", provider.local_addr().unwrap(), None);
    let (daemon, mut client) = machine.start_daemon().await;
    let mut owner = short_lived_owner();
    let worker = start_owned_tool(&mut client, &machine, machine.host, owner.id().unwrap()).await;
    let address = RuntimeMailboxAddress {
        session_id: worker.id.clone().into(),
        agent_id: None,
    };
    let listener = read_runtime_mailbox_listener(path_text(&machine.path("state/control.sqlite")), &address)
        .unwrap()
        .expect("tool worker mailbox listener");
    let identity = read_process_identity(listener.pid).unwrap();
    let pid = Pid::from_raw(i32::try_from(listener.pid).unwrap()).unwrap();
    // Prevent stdin EOF from completing the worker stop until shutdown is underway.
    kill_process(pid, Signal::STOP).unwrap();
    owner.kill().await.unwrap();
    let removed = tokio::time::timeout(TIMEOUT, async {
        loop {
            let sessions = client.checked("list_sessions", json!({})).await;
            if sessions["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|session| session["sessionId"] == worker.id && session["owner"] == "external")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    if removed.is_err() {
        kill_process(pid, Signal::CONT).unwrap();
        panic!("owner stop did not remove the still-live worker from daemon ownership");
    }
    let stop = daemon.stop();
    tokio::pin!(stop);
    let exited_early = tokio::time::timeout(Duration::from_secs(2), &mut stop).await.is_ok();
    let alive_at_early_exit = exited_early && read_process_identity_liveness(&identity) == Some(true);
    kill_process(pid, Signal::CONT).unwrap();
    if !exited_early {
        stop.await;
    }
    assert!(
        !alive_at_early_exit,
        "daemon exited while its owner-stop worker was still alive"
    );
    assert_eq!(read_process_identity_liveness(&identity), Some(false));
}

#[tokio::test]
async fn tool_owner_probe_timeout_does_not_discard_other_deaths() {
    let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_machine = Machine::new(Engine::Native, "hub-id", provider.local_addr().unwrap(), None);
    let spoke_machine = Machine::new(
        Engine::Native,
        "spoke-id",
        provider.local_addr().unwrap(),
        Some(&hub_machine),
    );
    let (hub, mut client) = hub_machine.start_daemon().await;
    let (spoke, _spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut client, spoke_machine.host).await;
    let mut stalled_peer = BufReader::new(UnixStream::connect(hub_machine.socket_path()).await.unwrap());
    let hello = json!({"type":"link_hello","version":1,"hostId":"stalled-id","serverInstanceId":"stalled"});
    stalled_peer
        .get_mut()
        .write_all(format!("{hello}\n").as_bytes())
        .await
        .unwrap();
    wait_online(&mut client, "stalled-id").await;
    let stalled = start_owned_tool(&mut client, &hub_machine, "stalled-id", std::process::id()).await;
    let mut owner = short_lived_owner();
    let dead = start_owned_tool(&mut client, &hub_machine, spoke_machine.host, owner.id().unwrap()).await;
    owner.kill().await.unwrap();
    // Observe a routed probe, then keep the link open without answering any requests.
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let mut line = String::new();
            assert_ne!(stalled_peer.read_line(&mut line).await.unwrap(), 0);
            let frame: Value = serde_json::from_str(&line).unwrap();
            if frame["type"] == "hello" && frame["toolOwner"]["hostId"] == "stalled-id" {
                break;
            }
        }
    })
    .await
    .expect("stalled owner probe reached its peer");
    wait_for_tool_owner_exit(&mut client, &hub_machine, &dead).await;
    Session::attach(&mut client, stalled.id, stalled.path).await;
    drop(stalled_peer);
    spoke.stop().await;
    hub.stop().await;
}

#[tokio::test]
async fn tool_owner_alive_survives_control_socket_reconnect() {
    let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_machine = Machine::new(Engine::Native, "hub-id", provider.local_addr().unwrap(), None);
    let spoke_machine = Machine::new(
        Engine::Native,
        "spoke-id",
        provider.local_addr().unwrap(),
        Some(&hub_machine),
    );
    let (hub, mut client) = hub_machine.start_daemon().await;
    let (spoke, _spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut client, "spoke-id").await;
    let owner = short_lived_owner();
    let pid = owner.id().unwrap();
    let local = start_owned_tool(&mut client, &hub_machine, hub_machine.host, pid).await;
    let relayed = start_owned_tool(&mut client, &spoke_machine, hub_machine.host, pid).await;
    for (host, worker) in [(hub_machine.host, &local), (spoke_machine.host, &relayed)] {
        let attached = client
            .checked(
                "attach_session",
                json!({"hostId":host,"sessionId":worker.id,"mode":"control"}),
            )
            .await;
        assert_eq!(attached["runtimeInstanceId"], worker.runtime);
    }
    drop(client);
    // Allow the daemon's 500 ms liveness poll to run while the owner is still alive.
    tokio::time::sleep(Duration::from_millis(1250)).await;
    let mut client = Client::new(UnixStream::connect(hub_machine.socket_path()).await.unwrap());
    for (host, worker) in [(hub_machine.host, local), (spoke_machine.host, relayed)] {
        let attached = client
            .checked(
                "attach_session",
                json!({"hostId":host,"sessionId":worker.id,"mode":"control"}),
            )
            .await;
        assert_eq!(attached["runtimeInstanceId"], worker.runtime);
    }
    drop(owner);
    spoke.stop().await;
    hub.stop().await;
}

#[tokio::test]
async fn tool_session_is_excluded_from_owned_session_restart() {
    for engine in [Engine::Native, Engine::Frozen] {
        let mut model = Model::new().await;
        let machine = Machine::new(engine, "hub-id", model.endpoint, None);
        let (daemon, mut client) = machine.start_daemon().await;
        let ordinary = Session::start(&mut client, json!(machine.path("work")), false).await;
        let hidden = Session::start(&mut client, json!("~"), true).await;
        // Materialize both transcripts so an accidental ownership entry would reopen either one.
        for (session, message) in [(&ordinary, "ordinary worker"), (&hidden, "tool worker")] {
            session
                .rpc_data(&mut client, json!({"type":"prompt","message":message}))
                .await;
            model
                .next()
                .await
                .respond(
                    Some("Fixture persisted."),
                    "end_turn",
                    json!({"reason":"persist fixture"}),
                )
                .await;
            session.wait_idle(&mut client).await;
            assert!(Path::new(&session.path).is_file());
        }
        let owned: Value =
            serde_json::from_str(&std::fs::read_to_string(machine.path("agent/server-sessions.json")).unwrap())
                .unwrap();
        assert_eq!(
            owned,
            json!([{"sessionId":ordinary.id,"cwd":machine.path("work")}]),
            "{engine:?}"
        );
        let listed = client.checked("list_sessions", json!({})).await;
        assert!(
            listed["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["sessionId"] == ordinary.id)
        );
        assert!(
            !listed["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["sessionId"] == hidden.id)
        );
        drop(client);
        daemon.stop().await;

        let (daemon, mut client) = machine.start_daemon().await;
        let reopened = tokio::time::timeout(TIMEOUT, async {
            loop {
                let listed = client.checked("list_sessions", json!({})).await;
                if listed["sessions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["sessionId"] == ordinary.id && entry["owner"] == "server")
                {
                    break listed;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("ordinary worker reopens after daemon restart");
        assert!(
            reopened["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .all(|entry| entry["sessionId"] != hidden.id || entry["owner"] != "server"),
            "{reopened}"
        );
        let reply = client
            .request("attach_session", json!({"sessionId":hidden.id,"mode":"control"}))
            .await;
        assert_eq!(reply["success"], false, "{reply}");
        let ordinary = Session::attach(&mut client, ordinary.id, ordinary.path).await;
        ordinary.stop(&mut client).await;
        drop(client);
        daemon.stop().await;
        model.finish().await.unwrap();
    }
}

#[path = "server_remote/turn_activity.rs"]
mod turn_activity;

const SUMMARY_MODEL: &str = "remote-fixture/remote-model";

#[tokio::test]
async fn summary_model_delta_native_spoke_publishes_to_source_hub() {
    mixed_summary_model(Engine::Frozen, Engine::Native).await;
}

#[tokio::test]
async fn summary_model_delta_source_spoke_publishes_to_native_hub() {
    mixed_summary_model(Engine::Native, Engine::Frozen).await;
}

async fn mixed_summary_model(hub_engine: Engine, spoke_engine: Engine) {
    let mut model = Model::new().await;
    let hub_machine = Machine::new(hub_engine, "hub-id", model.endpoint, None);
    let spoke_machine = Machine::new(spoke_engine, "spoke-id", model.endpoint, Some(&hub_machine));
    let (hub, mut dashboard) = hub_machine.start_daemon().await;
    let (spoke, mut client) = spoke_machine.start_daemon().await;
    wait_online(&mut dashboard, "spoke-id").await;
    dashboard.checked("list_sessions", json!({})).await;
    let mut local_events = Client::new(UnixStream::connect(spoke_machine.socket_path()).await.unwrap());
    local_events.checked("list_sessions", json!({})).await;
    let session = Session::start(&mut client, json!(spoke_machine.path("work")), false).await;
    let before = listed_session_summary(&mut client, &session.id).await;
    assert!(before.get("model").is_none(), "list before first answer: {before}");
    let before = wait_session_summary_event(&mut dashboard, &session.id, |_| true).await;
    assert!(
        before["session"].get("model").is_none(),
        "event before first answer: {before}"
    );
    let before = listed_session_summary(&mut dashboard, &session.id).await;
    assert!(before.get("model").is_none(), "hub list before first answer: {before}");

    session
        .rpc_data(&mut client, json!({"type":"prompt","message":"Say hi."}))
        .await;
    let request = model.next().await;
    assert_eq!(request.body["model"], "remote-model");
    let pending = listed_session_summary(&mut client, &session.id).await;
    assert!(pending.get("model").is_none(), "stream has not answered: {pending}");
    request.respond(Some("Hi."), "end_turn", json!({"reason":"Hi."})).await;
    session.wait_idle(&mut client).await;
    assert_completed_model_metadata(&spoke_machine, &session);
    let listed = listed_session_summary(&mut client, &session.id).await;
    assert_eq!(listed["model"], SUMMARY_MODEL, "completed answer is listed: {listed}");

    // Child snapshots carry their own models; their projection must not replace the metadata model.
    seed_summary_child(&spoke_machine, &session);
    let matches = |summary: &Value| {
        summary["model"] == SUMMARY_MODEL && summary["agents"][0]["model"] == "child-provider/child-model"
    };
    let local = wait_session_summary_event(&mut local_events, &session.id, matches).await;
    let remote = wait_session_summary_event(&mut dashboard, &session.id, matches).await;
    let mut forwarded = local.clone();
    forwarded["hostId"] = json!("spoke-id");
    assert_eq!(
        remote.to_string(),
        forwarded.to_string(),
        "session_updated wire crosses the link"
    );
    assert_model_field_order(&local["session"]);
    let cached = listed_session_summary(&mut dashboard, &session.id).await;
    let mut expected = local["session"].clone();
    expected["hostId"] = json!("spoke-id");
    expected["stale"] = json!(false);
    assert_eq!(
        cached.to_string(),
        expected.to_string(),
        "list_sessions uses the received summary"
    );
    let listed = listed_session_summary(&mut client, &session.id).await;
    assert!(matches(&listed), "{listed}");
    assert_model_field_order(&listed);
    session.stop(&mut client).await;
    drop(local_events);
    drop(client);
    drop(dashboard);
    spoke.stop().await;
    hub.stop().await;
    model.finish().await.unwrap();
}

async fn listed_session_summary(client: &mut Client, session_id: &str) -> Value {
    let list = client.checked("list_sessions", json!({"includeEnded":true})).await;
    find_listed_session(&list, session_id).clone()
}

fn find_listed_session<'a>(list: &'a Value, session_id: &str) -> &'a Value {
    list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionId"] == session_id)
        .unwrap_or_else(|| panic!("session {session_id} is not listed: {list}"))
}

async fn wait_session_summary_event(client: &mut Client, session_id: &str, matches: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let mut line = String::new();
            assert_ne!(client.socket.read_line(&mut line).await.unwrap(), 0);
            let event: Value = serde_json::from_str(&line).unwrap();
            if event["type"] == "session_updated"
                && event["session"]["sessionId"] == session_id
                && matches(&event["session"])
            {
                return event;
            }
        }
    })
    .await
    .expect("session_updated arrives")
}

fn assert_completed_model_metadata(machine: &Machine, session: &Session) {
    use pi_coding_agent::core::session_control_db::{get_control_db_path, read_session_metadata};
    let db = get_control_db_path(path_text(&machine.path("state")));
    let row = read_session_metadata(&db, session.path.as_str()).unwrap().unwrap();
    assert_eq!(row.model_provider.as_deref(), Some("remote-fixture"));
    assert_eq!(row.model_id.as_deref(), Some("remote-model"));
    let mut source = oracle::TsOracle::spawn(
        "summary-model-oracle.mts",
        "packages/coding-agent/src/core/session-control-db.ts",
    );
    let expected: Value = source.request(&json!({"op":"metadata","db":db,"path":session.path}));
    assert_eq!(
        serde_json::to_value(row).unwrap(),
        expected,
        "both engines read the completed answer's SQLite row"
    );
}

fn seed_summary_child(machine: &Machine, session: &Session) {
    use pi_coding_agent::core::session_control_db::{bootstrap_multi_agent_agent, get_control_db_path};
    let db = get_control_db_path(path_text(&machine.path("state")));
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let child = pi_js_compat::js_json::JsValue::from(&json!({
        "id":"agent_helper","parentId":"main","displayName":"helper","agentType":"default",
        "lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":machine.path("work"),
        "permission":{"policy":"on-request","narrowed":true},"model":{"providerId":"child-provider","modelId":"child-model"},
        "currentActivity":{"phase":"thinking","startedAt":now}
    }));
    bootstrap_multi_agent_agent(&db, session.path.as_str(), &"agent_helper".into(), &child).unwrap();
}

fn assert_model_field_order(summary: &Value) {
    let keys = summary
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let expected = [
        "firstMessage",
        "sessionId",
        "name",
        "cwd",
        "status",
        "checkStatus",
        "eligibleToReceive",
        "agentGeneration",
        "lastActiveAt",
        "owner",
        "attachment",
        "runtimeInstanceId",
        "turn",
        "sessionPath",
        "model",
        "agents",
    ];
    assert_eq!(keys, expected);
}

struct ModelRequest {
    stream: TcpStream,
    body: Value,
}

async fn read_model_request(stream: TcpStream) -> Option<ModelRequest> {
    let mut reader = BufReader::new(stream);
    if reader.fill_buf().await.expect("read model socket").is_empty() {
        return None;
    }
    let mut content_length = None;
    loop {
        let mut line = String::new();
        assert_ne!(
            reader.read_line(&mut line).await.unwrap(),
            0,
            "EOF in model request headers"
        );
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            content_length = Some(value.trim().parse::<usize>().unwrap());
        }
    }
    let mut bytes = vec![0; content_length.expect("request length")];
    reader
        .read_exact(&mut bytes)
        .await
        .expect("read complete model request body");
    Some(ModelRequest {
        stream: reader.into_inner(),
        body: serde_json::from_slice(&bytes).unwrap(),
    })
}

impl ModelRequest {
    async fn respond(mut self, text: Option<&str>, tool: &str, arguments: Value) {
        let delta = |delta: Value, reason: Value| json!({"id":"chatcmpl-fixture","object":"chat.completion.chunk","created":0,"model":"remote-model","choices":[{"index":0,"delta":delta,"finish_reason":reason}]});
        let mut chunks = vec![delta(json!({"role":"assistant"}), Value::Null)];
        if let Some(text) = text {
            chunks.push(delta(json!({"content":text}), Value::Null));
        }
        chunks.push(delta(json!({"tool_calls":[{"index":0,"id":"call-fixture","type":"function","function":{"name":tool,"arguments":arguments.to_string()}}]}), Value::Null));
        chunks.push(delta(json!({}), json!("tool_calls")));
        let mut body = chunks
            .into_iter()
            .map(|chunk| format!("data: {chunk}\n\n"))
            .collect::<String>();
        body.push_str("data: [DONE]\n\n");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        self.stream.write_all(response.as_bytes()).await.unwrap();
        self.stream.shutdown().await.unwrap();
    }
}

struct Model {
    endpoint: std::net::SocketAddr,
    requests: mpsc::UnboundedReceiver<ModelRequest>,
    shutdown: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Model {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        let (send, requests) = mpsc::unbounded_channel();
        let (shutdown, mut stop) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            loop {
                let (stream, _) = tokio::select! {
                    // Drain queued connections before shutdown so teardown cannot hide a truncated request.
                    biased;
                    accepted = listener.accept() => accepted.expect("accept model connection"),
                    _ = &mut stop => return,
                };
                if let Some(request) = read_model_request(stream).await
                    && send.send(request).is_err()
                {
                    return;
                }
            }
        });
        Self {
            endpoint,
            requests,
            shutdown,
            task,
        }
    }

    async fn next(&mut self) -> ModelRequest {
        tokio::time::timeout(TIMEOUT, self.requests.recv())
            .await
            .expect("model request timed out")
            .expect("model request")
    }

    async fn finish(self) -> Result<(), tokio::task::JoinError> {
        drop(self.shutdown);
        tokio::time::timeout(TIMEOUT, self.task)
            .await
            .expect("model listener did not stop")
    }
}

#[tokio::test]
async fn model_listener_serves_a_request_after_an_empty_connection() {
    let mut model = Model::new().await;
    drop(TcpStream::connect(model.endpoint).await.unwrap());
    let mut client = TcpStream::connect(model.endpoint).await.unwrap();
    client
        .write_all(b"POST / HTTP/1.1\r\nContent-Length: 13\r\n\r\n{\"turn\":\"ok\"}")
        .await
        .unwrap();
    assert_eq!(model.next().await.body, json!({"turn":"ok"}));
    model.finish().await.unwrap();
}

async fn assert_partial_model_request_fails(bytes: &[u8], expected: &str) {
    let model = Model::new().await;
    let mut client = TcpStream::connect(model.endpoint).await.unwrap();
    client.write_all(bytes).await.unwrap();
    client.shutdown().await.unwrap();
    let error = model.finish().await.expect_err("truncated request must fail teardown");
    assert!(error.is_panic() && error.to_string().contains(expected), "{error}");
}

#[tokio::test]
async fn model_listener_reports_partial_header_at_teardown() {
    assert_partial_model_request_fails(b"POST / HTTP/1.1\r\nContent-Len", "EOF in model request headers").await;
}

#[tokio::test]
async fn model_listener_reports_partial_body_at_teardown() {
    assert_partial_model_request_fails(
        b"POST / HTTP/1.1\r\nContent-Length: 4\r\n\r\n{}",
        "read complete model request body",
    )
    .await;
}

async fn wait_agent(parent: &Session, client: &mut Client, lifecycle: &str) -> Value {
    wait_agent_named(parent, client, "remote-child", lifecycle).await
}

async fn wait_agent_named(parent: &Session, client: &mut Client, display_name: &str, lifecycle: &str) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let data = parent.rpc_data(client, json!({"type":"get_agents"})).await;
            let agents = data["agents"].as_array().unwrap();
            if let Some(agent) = agents
                .iter()
                .find(|agent| agent["displayName"] == display_name && agent["lifecycle"] == lifecycle)
            {
                return agent.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("agent lifecycle reached")
}

#[tokio::test]
async fn native_parent_reuses_pyrun_and_reattaches_a_remote_frozen_child_after_restart() {
    mixed_child(Engine::Native, Engine::Frozen).await;
}

#[tokio::test]
async fn frozen_parent_reuses_pyrun_and_reattaches_a_remote_native_child_after_restart() {
    mixed_child(Engine::Frozen, Engine::Native).await;
}

async fn mixed_child(hub_engine: Engine, spoke_engine: Engine) {
    let mut parent_model = Model::new().await;
    let mut child_model = Model::new().await;
    let hub_machine = Machine::new(hub_engine, "hub-id", parent_model.endpoint, None);
    let spoke_machine = Machine::new(spoke_engine, "spoke-id", child_model.endpoint, Some(&hub_machine));
    let (hub, mut hub_client) = hub_machine.start_daemon().await;
    let (spoke, mut spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut hub_client, "spoke-id").await;
    let parent = Session::start(&mut hub_client, json!(hub_machine.path("work")), false).await;
    assert_remote_pyrun_cache(&parent, &mut hub_client, &spoke_machine, &mut parent_model).await;
    abort_remote_pyrun(&parent, &mut hub_client, &spoke_machine, &mut parent_model).await;

    let (child_request, agent) = start_remote_child_and_assert_running(
        &parent,
        &mut hub_client,
        &mut spoke_client,
        &spoke_machine,
        &mut parent_model,
        &mut child_model,
    )
    .await;
    let transcript = agent["transcript"].clone();
    let dispatched = parent_model.next().await;
    assert!(
        dispatched.body["messages"]
            .to_string()
            .contains("context: fresh, host: spoke-id")
    );
    dispatched
        .respond(
            Some("Parent waits for the fixture child."),
            "end_turn",
            json!({"reason":"Parent waits for completion"}),
        )
        .await;
    parent.wait_idle(&mut hub_client).await;
    // End only the parent worker process. Reopen the same persisted session and check that
    // recovery joins the live remote worker rather than sending its assignment a second time.
    parent.stop(&mut hub_client).await;
    let parent = Session::resume(&mut hub_client, &parent, &hub_machine.path("work")).await;
    let recovered = wait_agent(&parent, &mut hub_client, "running").await;
    assert_eq!(recovered["transcript"], transcript);
    assert_eq!(recovered["id"], agent["id"]);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), child_model.requests.recv())
            .await
            .is_err(),
        "reattachment must not send a second model request"
    );

    let completion = "The remote workspace has three files.";
    child_request
        .respond(
            Some(completion),
            "end_turn",
            json!({"reason":"Fixture child completed"}),
        )
        .await;
    let completed = wait_agent(&parent, &mut hub_client, "completed").await;
    assert_eq!(completed["transcript"], transcript);
    assert_eq!(completed["result"]["summary"], completion);
    let notification = parent_model.next().await;
    assert!(notification.body["messages"].to_string().contains(completion));
    notification
        .respond(
            Some("Completion received."),
            "end_turn",
            json!({"reason":"Completion received"}),
        )
        .await;
    assert_remote_assignment_persisted_once(&mut spoke_client, &spoke_machine.path("work"), &transcript).await;
    parent.wait_idle(&mut hub_client).await;
    cancel_remote_child(&parent, &mut hub_client, &spoke_machine, &mut child_model).await;
    parent.stop(&mut hub_client).await;
    drop(hub_client);
    drop(spoke_client);
    spoke.stop().await;
    hub.stop().await;
    parent_model.finish().await.unwrap();
    child_model.finish().await.unwrap();
}

async fn start_remote_child_and_assert_running(
    parent: &Session,
    hub_client: &mut Client,
    spoke_client: &mut Client,
    spoke_machine: &Machine,
    parent_model: &mut Model,
    child_model: &mut Model,
) -> (ModelRequest, Value) {
    let assignment = "Count the three fixture files.";
    parent
        .rpc_data(hub_client, json!({"type":"prompt","message":"Start a remote child"}))
        .await;
    parent_model
        .next()
        .await
        .respond(
            None,
            "spawn_agent",
            json!({"host":"spoke-id","cwd":spoke_machine.path("work"),"displayName":"remote-child","prompt":assignment}),
        )
        .await;
    let child_request = child_model.next().await;
    let child_messages = child_request.body["messages"].to_string();
    assert!(
        child_messages.contains(assignment) && child_messages.contains(&parent.id) && child_messages.contains("hub-id"),
        "{child_messages}"
    );

    let agent = wait_agent(parent, hub_client, "running").await;
    let transcript = agent["transcript"].clone();
    assert_eq!(transcript["host"], "spoke-id");
    assert!(transcript.get("path").is_none());
    assert_eq!(agent["cwd"], json!(spoke_machine.path("work")));

    let remote_session_id = transcript["sessionId"].as_str().unwrap();
    let spoke_sessions = spoke_client
        .checked("list_sessions", json!({"includeEnded":true}))
        .await;
    assert_session_is_not_listed(
        &spoke_sessions["sessions"],
        remote_session_id,
        "remote child must be hidden on the spoke",
    );
    let all_sessions = hub_client.checked("list_sessions", json!({"includeEnded":true})).await;
    assert_session_is_not_listed(
        &all_sessions["sessions"],
        remote_session_id,
        "remote child must be hidden from the hub list",
    );
    let parent_entry = all_sessions["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["sessionPath"] == parent.path)
        .expect("parent session is listed");
    assert_eq!(parent_entry["hostId"], "hub-id");
    assert_eq!(parent_entry["agents"][0]["displayName"], "remote-child");

    (child_request, agent)
}

fn assert_session_is_not_listed(sessions: &Value, session_id: &str, message: &str) {
    let sessions = sessions.as_array().expect("listed sessions");
    assert!(
        sessions.iter().all(|session| session["sessionId"] != session_id),
        "{message}: {sessions:?}"
    );
}

fn configure_local_child_model(machine: &mut Machine, endpoint: std::net::SocketAddr) {
    let model_path = machine.path("agent/models.json");
    let mut models: Value = serde_json::from_slice(&std::fs::read(&model_path).unwrap()).unwrap();
    models["providers"]["child-fixture"] = json!({
        "baseUrl":format!("http://{endpoint}/v1"), "api":"openai-completions", "apiKey":"fixture-only",
        "models":[{"id":"child-model","name":"Child fixture","reasoning":false,"input":["text"],"contextWindow":64000,"maxTokens":4096,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}}]
    });
    std::fs::write(model_path, models.to_string()).unwrap();
    machine.settings["agents"] = json!({"implement":{"model":"child-fixture/child-model","thinkingLevel":"off"}});
    machine.write_settings();
}

#[tokio::test]
async fn local_host_spawn_stays_a_subagent_across_daemon_restart() {
    let mut parent_model = Model::new().await;
    let mut child_model = Model::new().await;
    let mut machine = Machine::new(Engine::Native, "hub-id", parent_model.endpoint, None);
    configure_local_child_model(&mut machine, child_model.endpoint);
    let child_cwd = machine.path("work/local-child");
    std::fs::create_dir_all(&child_cwd).unwrap();
    let (daemon, mut client) = machine.start_daemon().await;
    let parent = Session::start(&mut client, json!(machine.path("work")), false).await;
    let assignment = "Inspect the local child directory.";
    parent
        .rpc_data(&mut client, json!({"type":"prompt","message":"Start a local child"}))
        .await;
    parent_model
        .next()
        .await
        .respond(
            None,
            "spawn_agent",
            json!({
                "agentType":"implement",
                "host": machine.host,
                "cwd": child_cwd,
                "context": "fresh",
                "displayName": "local-child",
                "prompt": assignment
            }),
        )
        .await;

    let child_request = child_model.next().await;
    assert!(child_request.body["messages"].to_string().contains(assignment));
    let child = wait_agent_named(&parent, &mut client, "local-child", "running").await;
    let child_id = child["id"].as_str().unwrap().to_owned();
    let transcript = child["transcript"].clone();
    let transcript_id = transcript["sessionId"].as_str().expect("local transcript session ID");
    assert!(
        transcript.get("host").is_none(),
        "local child transcript must not name a remote host"
    );
    assert!(
        transcript["path"]
            .as_str()
            .expect("local transcript path")
            .contains(transcript_id)
    );

    let listed = client.checked("list_sessions", json!({})).await;
    assert_session_is_not_listed(
        &listed["sessions"],
        transcript_id,
        "a local sub-agent transcript must not be listed as a main session",
    );
    drop(client);
    daemon.stop().await;
    drop(child_request);

    let (daemon, mut client) = machine.start_daemon().await;
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let listed = client.checked("list_sessions", json!({})).await;
            if listed["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|session| session["sessionId"] == parent.id && session["owner"] == "server")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("parent session recovers after daemon restart");
    let parent = Session::attach(&mut client, parent.id.clone(), parent.path.clone()).await;
    let recovered = wait_agent_named(&parent, &mut client, "local-child", "running").await;
    assert_eq!(recovered["id"], child_id);
    assert_eq!(recovered["transcript"], transcript);

    let resumed_request = child_model.next().await;
    assert!(resumed_request.body["messages"].to_string().contains(assignment));
    resumed_request
        .respond(
            Some("The local child directory is empty."),
            "end_turn",
            json!({"reason":"Local child completed"}),
        )
        .await;
    let completed = wait_agent_named(&parent, &mut client, "local-child", "completed").await;
    assert_eq!(completed["id"], child_id);
    assert_eq!(completed["transcript"], transcript);
    let listed = client.checked("list_sessions", json!({})).await;
    assert_session_is_not_listed(
        &listed["sessions"],
        transcript_id,
        "a recovered local sub-agent transcript must stay out of main-session listings",
    );
    parent.stop(&mut client).await;
    drop(client);
    daemon.stop().await;
    parent_model.finish().await.unwrap();
    child_model.finish().await.unwrap();
}

async fn assert_remote_assignment_persisted_once(spoke_client: &mut Client, cwd: &Path, transcript: &Value) {
    let remote_session_id = transcript["sessionId"].as_str().unwrap();
    let visible = spoke_client
        .checked("list_sessions", json!({"includeEnded":true}))
        .await;
    assert_session_is_not_listed(
        &visible["sessions"],
        remote_session_id,
        "sub-agent remains hidden after its worker stops",
    );
    let reopened = reopen_stopped_child(spoke_client, cwd, remote_session_id).await;
    assert_eq!(reopened["sessionId"], remote_session_id);
    assert_eq!(reopened["owner"], "server");
    assert_eq!(reopened["attachment"], "rpc");
    assert_eq!(count_user_messages(reopened["sessionPath"].as_str().unwrap()), 1);
    let hidden_again = spoke_client
        .checked("list_sessions", json!({"includeEnded":true}))
        .await;
    assert_session_is_not_listed(
        &hidden_again["sessions"],
        remote_session_id,
        "resumed sub-agent remains hidden",
    );
    let stopped = spoke_client
        .checked(
            "stop_session",
            json!({"sessionId":remote_session_id,"runtimeInstanceId":reopened["runtimeInstanceId"]}),
        )
        .await;
    assert_eq!(stopped["session"]["status"], "ended");
}

async fn reopen_stopped_child(client: &mut Client, cwd: &Path, session_id: &str) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let response = client
                .request(
                    "start_session",
                    json!({"cwd":path_text(cwd),"resumeSessionId":session_id}),
                )
                .await;
            if response["success"] == true {
                break response["data"]["session"].clone();
            }
            assert_eq!(response["error"]["code"], "already_running", "{response}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("completed worker stopped and session reopened by ID")
}

fn count_user_messages(path: &str) -> usize {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["type"] == "message" && entry["message"]["role"] == "user")
        .count()
}

async fn assert_remote_pyrun_cache(
    parent: &Session,
    hub_client: &mut Client,
    spoke_machine: &Machine,
    parent_model: &mut Model,
) {
    // Model-turn Pyrun calls have distinct prepareExecution agent IDs; the cache must ignore them.
    parent
        .rpc_data(hub_client, json!({"type":"prompt","message":"Count remotely"}))
        .await;
    let mut request = parent_model.next().await;
    for count in [1, 2] {
        request.respond(None,"pyrun_eval",json!({"host":"spoke-id","cwd":spoke_machine.path("work"),"session_id":"model-context","code":"ctx['n'] = ctx.get('n', 0) + 1; print('count=' + str(ctx['n']))"})).await;
        request = parent_model.next().await;
        assert!(
            request.body["messages"].to_string().contains(&format!("count={count}")),
            "{}",
            request.body
        );
    }
    request
        .respond(
            Some("Remote count complete."),
            "end_turn",
            json!({"reason":"count complete"}),
        )
        .await;
    parent.wait_idle(hub_client).await;
}

async fn abort_remote_pyrun(parent: &Session, client: &mut Client, spoke: &Machine, model: &mut Model) {
    let marker = spoke.path("work/started");
    parent
        .rpc_data(
            client,
            json!({"type":"prompt","message":"Run a cancellable remote fixture"}),
        )
        .await;
    let code = format!(
        "from pathlib import Path\nimport time\nctx['cancel_marker'] = 1\nPath({}).write_text('running')\ntime.sleep(30)",
        json!(marker)
    );
    model
        .next()
        .await
        .respond(
            None,
            "pyrun_eval",
            json!({"host":"spoke-id","cwd":spoke.path("work"),"session_id":"abort-context","code":code}),
        )
        .await;
    tokio::time::timeout(TIMEOUT, async {
        while !marker.is_file() {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("remote Python actually started");
    assert!(!spoke.live_sessions().is_empty());
    parent.rpc_data(client, json!({"type":"abort"})).await;
    parent.wait_idle(client).await;
    tokio::time::timeout(TIMEOUT, async {
        while !spoke.live_sessions().is_empty() {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("aborted call closes its remote worker");
    let fresh = parent.call_tool(client, "pyrun_eval", json!({"host":"spoke-id","cwd":spoke.path("work"),"session_id":"abort-context","code":"print('fresh=' + str(ctx.get('cancel_marker', 0)))"})).await;
    assert!(successful_tool_text(&fresh).contains("fresh=0"), "{fresh}");
}

async fn cancel_remote_child(parent: &Session, client: &mut Client, spoke: &Machine, child_model: &mut Model) {
    let spawned = parent.call_tool(client,"spawn_agent",json!({"host":"spoke-id","cwd":spoke.path("work"),"displayName":"cancel-child","prompt":"Wait until the caller cancels this fixture."})).await;
    assert_eq!(spawned["details"]["dispatched"], true, "{spawned}");
    let mut request = child_model.next().await;
    let agent_id = spawned["details"]["agent"]["id"].clone();
    let cancelled = parent
        .call_tool(
            client,
            "close_agent",
            json!({"agentId":agent_id,"reason":"cancel fixture"}),
        )
        .await;
    assert_eq!(cancelled["details"]["agent"]["lifecycle"], "aborted", "{cancelled}");
    let mut bytes = [0_u8; 1];
    assert_eq!(
        tokio::time::timeout(TIMEOUT, request.stream.read(&mut bytes))
            .await
            .expect("remote abort closes the held provider request")
            .unwrap(),
        0
    );
}
