use super::{Model, TIMEOUT};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};

fn path_text(path: &Path) -> String {
    path.to_str().expect("fixture path is UTF-8").to_owned()
}

pub(super) struct Machine {
    root: tempfile::TempDir,
    host: &'static str,
    settings: Value,
}

impl Machine {
    pub(super) fn new(host: &'static str, provider: std::net::SocketAddr, hub: Option<&Machine>) -> Self {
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
            "quietStartup":true, "autoCompaction":false,
            "disabledExtensions":["claude-memory-enrich","claude-memory-session-end"]
        });
        let machine = Self { root, host, settings };
        machine.write_settings();
        machine.write_model(provider);
        machine.write_stubs();
        machine
    }

    #[cfg(target_os = "linux")]
    pub(super) fn enable_managed_parent(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        self.settings["server"]["fileManagerPilot"] = json!(true);
        self.write_settings();
        std::fs::create_dir(self.path("project")).unwrap();
        let models = self.path("project-models");
        std::fs::create_dir(&models).unwrap();
        std::fs::copy(self.path("agent/models.json"), models.join("models.json")).unwrap();
        std::fs::write(models.join("preferences.json"), "{}").unwrap();
        let launcher = self.path("bin/sudo");
        // Use the real project worker and a separate state directory, without the privileged launcher.
        let script = format!(
            r#"#!/usr/bin/python3
import os, sys
assert sys.argv[1:6] == ['-n','/usr/local/libexec/pi-project-launch','file-manager','.','--'], sys.argv
root = '/home/osso/file-manager'
worker = '/opt/pi-project/pi-rust'
os.execlp('bwrap', 'bwrap', '--bind', '/', '/', '--unshare-pid', '--die-with-parent', '--proc', '/proc',
          '--tmpfs', '/opt', '--ro-bind', {worker:?}, worker, '--ro-bind', {models:?}, '/opt/pi-project/models',
          '--tmpfs', '/home/osso',
          '--bind', {project:?}, root, '--chdir', root, '--setenv', 'HOME', root,
          '--setenv', 'PI_CODING_AGENT_STATE_DIR', root, '--setenv', 'PI_CODING_AGENT_SESSION_DIR', root,
          '--', worker, *sys.argv[6:])
"#,
            worker = env!("CARGO_BIN_EXE_pi"),
            project = self.path("project")
        );
        std::fs::write(&launcher, script).unwrap();
        std::fs::set_permissions(launcher, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn socket_path(&self) -> PathBuf {
        self.path("run/pi/server.sock")
    }

    /// Another control connection to this machine's daemon.
    pub(super) async fn connect(&self) -> Client {
        Client::new(
            UnixStream::connect(self.socket_path())
                .await
                .expect("connect to daemon"),
        )
    }

    fn connector_argv(&self, runtime_dir: &Path) -> Vec<String> {
        let mut args = vec!["env".to_owned(), format!("XDG_RUNTIME_DIR={}", path_text(runtime_dir))];
        args.push(env!("CARGO_BIN_EXE_pi").to_owned());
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
            "models":[{"id":"remote-model","name":"Remote fixture","reasoning":false,"input":["text"],"contextWindow":64000,"maxTokens":4096,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}},
                {"id":"remote-model-2","name":"Second remote fixture","reasoning":false,"input":["text"],"contextWindow":64000,"maxTokens":4096,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}}]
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

    pub(super) fn command(&self) -> Command {
        self.command_with_prefix(&[])
    }

    fn command_with_prefix(&self, prefix: &[&str]) -> Command {
        let mut argv: Vec<std::ffi::OsString> = prefix.iter().map(Into::into).collect();
        argv.push(env!("CARGO_BIN_EXE_pi").into());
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
        command
    }

    pub(super) async fn start_daemon(&self) -> (Daemon, Client) {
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
                        "daemon {} exited {status}: {}",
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
                "daemon {} did not start: {}",
                self.host,
                std::fs::read_to_string(&stderr).unwrap()
            )
        });
        (Daemon { process, stderr }, client)
    }

    fn assert_no_sessions(&self) {
        let control = self.path("state/control.sqlite");
        let entries = pi_coding_agent::core::session_directory::list_sessions(
            &path_text(&control).into(),
            &pi_coding_agent::core::session_directory::SessionDirectoryOptions::default(),
        )
        .expect("list private machine sessions");
        assert!(entries.is_empty(), "target has session metadata");
        assert!(
            std::fs::read_dir(self.path("sessions")).unwrap().next().is_none(),
            "target has a transcript"
        );
    }
}

pub(super) struct Daemon {
    process: Child,
    stderr: PathBuf,
}

impl Daemon {
    /// Kills every hub connector this spoke daemon runs, as a hub outage would; the daemon relinks
    /// by itself. Besides the link, the daemon keeps an owner-probe client connection through the
    /// same connector command while it caches tool workers owned by remote sessions.
    pub(super) fn kill_hub_connectors(&self) {
        let connectors = self.hub_connectors();
        assert!(!connectors.is_empty(), "the spoke daemon runs no hub connector");
        for pid in connectors {
            signal_connector(pid, rustix::process::Signal::KILL);
        }
    }

    /// Stops (SIGSTOP) every hub connector: the link stays open but carries nothing, like a
    /// half-open TCP connection. Returns the frozen PIDs.
    pub(super) fn freeze_hub_connectors(&self) -> Vec<i32> {
        let connectors = self.hub_connectors();
        for pid in &connectors {
            signal_connector(*pid, rustix::process::Signal::STOP);
        }
        connectors
    }

    pub(super) fn hub_connectors(&self) -> Vec<i32> {
        let daemon = self.process.id().expect("running daemon").to_string();
        std::fs::read_dir("/proc")
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
            .filter(|pid| is_hub_connector(*pid, &daemon))
            .collect()
    }

    pub(super) async fn stop(mut self) {
        if self.process.try_wait().unwrap().is_none() {
            let pid = rustix::process::Pid::from_raw(i32::try_from(self.process.id().unwrap()).unwrap()).unwrap();
            let signal = rustix::process::Signal::TERM;
            rustix::process::kill_process(pid, signal).expect("signal private daemon");
        }
        tokio::time::timeout(TIMEOUT, self.process.wait())
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "daemon did not stop: {}",
                    std::fs::read_to_string(&self.stderr).unwrap()
                )
            })
            .unwrap();
    }
}

pub(super) struct Client {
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

    pub(super) async fn request(&mut self, command: &str, fields: Value) -> Value {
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

    /// Reads pushed frames until `machine_updated` reports `host` as `status`.
    /// The client must have subscribed with `list_machines`.
    pub(super) async fn wait_machine_status(&mut self, host: &str, status: &str) {
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let mut line = String::new();
                assert_ne!(self.socket.read_line(&mut line).await.unwrap(), 0, "server closed");
                let frame: Value = serde_json::from_str(&line).unwrap();
                let machine = &frame["machine"];
                if frame["type"] == "machine_updated" && machine["hostId"] == host && machine["status"] == status {
                    return;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{host} did not become {status}"));
    }

    pub(super) async fn checked(&mut self, command: &str, fields: Value) -> Value {
        let frame = self.request(command, fields).await;
        assert_eq!(frame["success"], true, "{command}: {frame}");
        frame["data"].clone()
    }
}

pub(super) struct Session {
    pub(super) id: String,
    pub(super) runtime: String,
    path: PathBuf,
}

impl Session {
    pub(super) async fn start(client: &mut Client, cwd: Value, hidden: bool) -> Self {
        let data = client
            .checked("start_session", json!({"cwd":cwd,"toolSession":hidden}))
            .await;
        let session = &data["session"];
        let id = session["sessionId"].as_str().expect("started session ID").to_owned();
        let path = PathBuf::from(session["sessionPath"].as_str().unwrap());
        Self::attach(client, id, path).await
    }

    async fn attach(client: &mut Client, id: String, path: PathBuf) -> Self {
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

fn signal_connector(pid: i32, signal: rustix::process::Signal) {
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    match rustix::process::kill_process(pid, signal) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => {}
        Err(error) => panic!("signal hub connector {pid:?}: {error}"),
    }
}

/// A live `pi server --link` child of `parent`; exited (zombie) processes have no command line.
fn is_hub_connector(pid: i32, parent: &str) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // The parent PID is the second field after the parenthesized command name.
    let ppid = stat
        .rsplit_once(')')
        .and_then(|(_, fields)| fields.split_whitespace().nth(1));
    ppid == Some(parent)
        && std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|argv| argv.ends_with(b"server\0--link\0"))
}

pub(super) async fn wait_online(hub: &mut Client, host: &str) {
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

#[tokio::test]
async fn a_running_turn_is_not_moved() {
    let mut model = Model::new().await;
    let hub_machine = Machine::new("hub-id", model.endpoint, None);
    let spoke_machine = Machine::new("spoke-id", model.endpoint, Some(&hub_machine));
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
    spoke_machine.assert_no_sessions();

    pending.respond(None, "end_turn", json!({"reason":"done"})).await;
    assert_eq!(prompt.await.expect("prompt task")["success"], true);
    session.stop(&mut move_client).await;
    assert!(session.path.is_file(), "source transcript remains");
    drop(move_client);
    drop(spoke_client);
    spoke.stop().await;
    hub.stop().await;
    model.finish().await.unwrap();
}

#[tokio::test]
async fn a_compacting_session_is_not_moved() {
    let mut model = Model::new().await;
    let mut hub_machine = Machine::new("hub-id", model.endpoint, None);
    // Keep only the newest two messages, so the first turn is old enough to compact.
    hub_machine.settings["compaction"] = json!({"keepRecentMessages":2});
    hub_machine.write_settings();
    let spoke_machine = Machine::new("spoke-id", model.endpoint, Some(&hub_machine));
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
    assert!(refused.as_str().unwrap().contains("it is compacting"), "{refused}");
    spoke_machine.assert_no_sessions();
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
    assert!(session.path.is_file(), "source transcript remains");
    drop(spoke_client);
    spoke.stop().await;
    hub.stop().await;
    model.finish().await.unwrap();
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
    let provider = "127.0.0.1:0".parse().unwrap();
    let hub_machine = Machine::new("hub-id", provider, None);
    let spoke_machine = Machine::new("spoke-id", provider, Some(&hub_machine));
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
        "unexpected refusal"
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
        "unexpected refusal"
    );
    external.kill().await.unwrap();

    spoke_machine.assert_no_sessions();
    assert!(transcript.is_file(), "a refused move leaves the transcript in place");
    drop(spoke_client);
    spoke.stop().await;
    hub.stop().await;
}
