#![cfg(windows)]

//! Two native Windows `pi server` daemons in private profiles: a hub, and a spoke that links to it
//! through a real `pi server --link` connector. A parent session on the hub spawns a child on the
//! spoke; the child writes a file there and the parent receives the child's reply.

#[path = "support/model_server.rs"]
mod model_server;
#[path = "support/windows_cleanup.rs"]
mod windows_cleanup;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use model_server::{Model, ModelRequest};
use pi_coding_agent_base::local_ipc::{LocalStream, OwnedReadHalf, OwnedWriteHalf};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};

const TIMEOUT: Duration = Duration::from_secs(60);
const HUB: &str = "windows-hub";
const SPOKE: &str = "windows-spoke";
const PARENT_MARK: &str = "PARENT-MARK-7";
const CHILD_MARK: &str = "CHILD-MARK-9";
const CHILD_REPLY: &str = "CHILD-REPLY-42";
const NOTE: &str = "written by the child on the Windows spoke\n";

fn path_text(path: &Path) -> String {
    path.to_str().expect("fixture path is UTF-8").to_owned()
}

/// `powershell.exe` argv that runs `pi server --link` against the hub's pipe. The link inherits
/// the connector's stdio handles, so frames pass as bytes instead of through PowerShell text pipes.
fn hub_connector_argv(hub_local_app_data: &Path) -> Vec<String> {
    let system_root = std::env::var_os("SystemRoot").expect("SystemRoot is set on Windows");
    let powershell = PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    assert!(powershell.is_file(), "{} is missing", powershell.display());
    let quote = |text: &str| format!("'{}'", text.replace('\'', "''"));
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n\
         $start = New-Object System.Diagnostics.ProcessStartInfo\n\
         $start.FileName = {pi}\n\
         $start.Arguments = 'server --link'\n\
         $start.UseShellExecute = $false\n\
         $start.EnvironmentVariables['LOCALAPPDATA'] = {local}\n\
         $link = [System.Diagnostics.Process]::Start($start)\n\
         $link.WaitForExit()\n\
         exit $link.ExitCode\n",
        pi = quote(env!("CARGO_BIN_EXE_pi")),
        local = quote(&path_text(hub_local_app_data)),
    );
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    vec![
        path_text(&powershell),
        "-NoLogo".into(),
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-EncodedCommand".into(),
        base64::engine::general_purpose::STANDARD.encode(utf16),
    ]
}

/// A private Windows machine: home, temp, config, state, sessions, and work directories.
struct Machine {
    root: tempfile::TempDir,
    host: &'static str,
}

impl Machine {
    fn new(host: &'static str, provider: std::net::SocketAddr, hub: Option<&Machine>) -> Self {
        let machine = Self {
            root: tempfile::tempdir().expect("private machine root"),
            host,
        };
        for directory in ["agent", "state", "sessions", "run", "tmp", "kb", "work", "home"] {
            std::fs::create_dir_all(machine.path(directory)).expect("create fixture directory");
        }
        for directory in [
            machine.home().join(".config"),
            machine.roaming_app_data(),
            machine.local_app_data(),
        ] {
            std::fs::create_dir_all(directory).expect("create profile directory");
        }
        let server = match hub {
            Some(hub) => json!({"hub":HUB,"hubCommand":hub_connector_argv(&hub.local_app_data())}),
            None => json!({"hub":HUB}),
        };
        let settings = json!({
            "server":server,
            "defaultProvider":"remote-fixture","defaultModel":"remote-model","defaultThinkingLevel":"off",
            "approvalPreset":"auto-approve","approvalPolicy":"auto-approve","sandboxProfile":"full-access",
            "disabledExtensions":["claude-memory-enrich","claude-memory-session-end"],
            "quietStartup":true,"autoCompaction":false
        });
        let models = json!({"providers":{"remote-fixture":{
            "baseUrl":format!("http://{provider}/v1"),"api":"openai-completions","apiKey":"fixture-only",
            "models":[{"id":"remote-model","name":"Remote fixture","reasoning":false,"input":["text"],"contextWindow":64000,"maxTokens":4096,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}}]
        }}});
        std::fs::write(machine.path("agent/settings.json"), settings.to_string()).expect("write settings");
        std::fs::write(machine.path("agent/models.json"), models.to_string()).expect("write models");
        std::fs::write(machine.path("agent/auth.json"), "{}").expect("write auth");
        machine
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    fn home(&self) -> PathBuf {
        self.root.path().join("home")
    }

    fn roaming_app_data(&self) -> PathBuf {
        self.home().join("AppData").join("Roaming")
    }

    /// Joined with `\` only: the daemon names its pipe after the normalized `LOCALAPPDATA` path.
    fn local_app_data(&self) -> PathBuf {
        self.home().join("AppData").join("Local")
    }

    fn socket_path(&self) -> PathBuf {
        self.local_app_data().join("pi").join("server.sock")
    }

    async fn start_daemon(&self) -> (Daemon, Client) {
        self.start_with_runner(None).await
    }

    async fn start_with_runner(&self, runner: Option<(&Path, &str)>) -> (Daemon, Client) {
        let log = self.path("daemon.log");
        let home = self.home();
        let tmp = self.path("tmp");
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
        if let Some((program, args)) = runner {
            command
                .env("PI_PYRUN_RUNNER_COMMAND", program)
                .env("PI_PYRUN_RUNNER_ARGS", args);
        }
        let process = command
            .arg("server")
            .current_dir(self.path("work"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("APPDATA", self.roaming_app_data())
            .env("LOCALAPPDATA", self.local_app_data())
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .env("TMPDIR", &tmp)
            .env(pi_coding_agent::config::env_agent_dir(), self.path("agent"))
            .env(pi_coding_agent::config::env_state_dir(), self.path("state"))
            .env(pi_coding_agent::config::env_session_dir(), self.path("sessions"))
            .env("PI_KB_DIR", self.path("kb"))
            .env("PI_SERVER_HOST_ID", self.host)
            .env("PI_OFFLINE", "1")
            .env("PI_TELEMETRY", "0")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).expect("create daemon log"))
            .kill_on_drop(true)
            .spawn()
            .expect("spawn private daemon");
        let mut daemon = Daemon {
            process,
            log,
            host: self.host,
        };
        let socket = self.socket_path();
        let client = tokio::time::timeout(TIMEOUT, async {
            loop {
                if let Some(status) = daemon.process.try_wait().expect("poll daemon") {
                    panic!("{} daemon exited ({status}) before listening", self.host);
                }
                if let Ok(stream) = LocalStream::connect(&socket).await {
                    break Client::new(stream);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{} daemon never listened on {}", self.host, socket.display()));
        (daemon, client)
    }

    async fn check_stdio_connector(&self) {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(["server", "--stdio"])
            .current_dir(self.path("work"))
            .env("LOCALAPPDATA", self.local_app_data())
            .env(pi_coding_agent::config::env_agent_dir(), self.path("agent"))
            .env(pi_coding_agent::config::env_state_dir(), self.path("state"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        tokio::time::timeout(TIMEOUT, async {
            let mut input = child.stdin.take().unwrap();
            let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
            input
                .write_all(b"{\"id\":\"stdio\",\"type\":\"hello\",\"version\":1}\n")
                .await
                .unwrap();
            let line = output.next_line().await.unwrap().expect("stdio response");
            let response: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(response["id"], "stdio");
            assert_eq!(response["data"]["hostId"], self.host, "{response}");
            drop(input);
            assert!(child.wait().await.unwrap().success());
        })
        .await
        .expect("stdio handshake and EOF");
    }

    /// Whether any file the daemon and its workers keep under `relative` mentions `mark`.
    fn stored_text_mentions(&self, relative: &str, mark: &str) -> bool {
        let mut pending = vec![self.path(relative)];
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(&directory).expect("read machine state") {
                let path = entry.expect("machine state entry").path();
                if path.is_dir() {
                    pending.push(path);
                } else if std::fs::read(&path).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(mark)) {
                    return true;
                }
            }
        }
        false
    }
}

struct Daemon {
    process: Child,
    log: PathBuf,
    host: &'static str,
}

impl Daemon {
    async fn stop(&mut self) {
        // Windows has no SIGTERM for a console-less child; closing the daemon closes its workers' pipes.
        tokio::time::timeout(TIMEOUT, self.process.kill())
            .await
            .unwrap_or_else(|_| panic!("{} daemon did not exit", self.host))
            .expect("kill private daemon");
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = std::fs::read_to_string(&self.log).unwrap_or_else(|error| format!("<unreadable: {error}>"));
            eprintln!("--- {} daemon log ---\n{log}", self.host);
        }
    }
}

/// One control connection to a daemon's local pipe.
struct Client {
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    next_id: u64,
}

impl Client {
    fn new(stream: LocalStream) -> Self {
        let (reader, writer) = stream.into_split();
        Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 0,
        }
    }

    async fn request(&mut self, command: &str, fields: Value) -> Value {
        self.next_id += 1;
        let id = format!("fixture-{}", self.next_id);
        let mut frame = fields.as_object().expect("request fields").clone();
        frame.insert("id".into(), json!(id));
        frame.insert("type".into(), json!(command));
        self.writer
            .write_all(format!("{}\n", Value::Object(frame)).as_bytes())
            .await
            .expect("write request");
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let mut line = String::new();
                let read = self.reader.read_line(&mut line).await.expect("read daemon frame");
                assert_ne!(read, 0, "daemon closed during {command}");
                let frame: Value = serde_json::from_str(&line).expect("daemon frame is JSON");
                if frame["type"] == "response" && frame["id"] == id {
                    return frame;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("daemon timed out during {command}"))
    }

    async fn checked(&mut self, command: &str, fields: Value) -> Value {
        let frame = self.request(command, fields).await;
        assert_eq!(frame["success"], true, "{command}: {frame}");
        frame["data"].clone()
    }
}

async fn wait_online(hub: &mut Client, host: &str) {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let data = hub.checked("list_machines", json!({})).await;
            let machines = data["machines"].as_array().expect("machine list");
            if machines
                .iter()
                .any(|machine| machine["hostId"] == host && machine["status"] == "online")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{host} never came online on the hub"));
}

/// The next model request, failing at once if either daemon exits first.
async fn next_request(model: &mut Model, hub: &mut Daemon, spoke: &mut Daemon) -> ModelRequest {
    tokio::select! {
        request = model.next() => request,
        status = hub.process.wait() => panic!("hub daemon exited: {status:?}"),
        status = spoke.process.wait() => panic!("spoke daemon exited: {status:?}"),
    }
}

fn is_parent(request: &ModelRequest) -> bool {
    request.body.to_string().contains(PARENT_MARK)
}

async fn prompt_session(mut client: Client, machine: &Machine) -> (Value, tokio::task::JoinHandle<(Client, Value)>) {
    let started = client
        .checked("start_session", json!({"cwd":machine.path("work"),"toolSession":false}))
        .await;
    let id = &started["session"]["sessionId"];
    let attached = client
        .checked("attach_session", json!({"sessionId":id,"mode":"control"}))
        .await;
    let parent = json!({"sessionId":id,"runtimeInstanceId":attached["runtimeInstanceId"]});
    let fields = json!({
        "sessionId":id,"runtimeInstanceId":parent["runtimeInstanceId"],
        "command":{"type":"prompt","message":format!("{PARENT_MARK} delegate")}
    });
    let prompt = tokio::spawn(async move {
        let reply = client.request("session_rpc", fields).await;
        (client, reply)
    });
    (parent, prompt)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persisted_worker_returns_foreground_tool_outputs() {
    let mut model = Model::new().await;
    let machine = Machine::new(HUB, model.endpoint, None);
    // Exercise Pi's JSONL adapter without a system Python install. Only a specific request succeeds.
    let runner =
        PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let script = r#"$request = [Console]::ReadLine() | ConvertFrom-Json
if ($request.code -ne '21 * 2') { exit 1 }
[Console]::WriteLine('{"type":"completed","value":"pyrun-output-42"}')"#;
    let args = json!(["-NoProfile", "-NonInteractive", "-Command", script]).to_string();
    let (mut daemon, client) = machine.start_with_runner(Some((&runner, &args))).await;
    let (parent, prompt) = prompt_session(client, &machine).await;
    let initial = model.next().await;
    initial.respond(None, "pyrun_eval", json!({"code":"21 * 2"})).await;
    let after_pyrun = model.next().await;
    let pyrun = after_pyrun.body["messages"].as_array().unwrap().last().unwrap().clone();
    after_pyrun
        .respond(None, "bash", json!({"command":"printf 'bash-output-%s' $((6 * 7))"}))
        .await;
    let after_bash = model.next().await;
    let bash = after_bash.body["messages"].as_array().unwrap().last().unwrap().clone();
    after_bash
        .respond(Some("Finished"), "end_turn", json!({"reason":"done"}))
        .await;
    let (mut client, reply) = tokio::time::timeout(TIMEOUT, prompt).await.unwrap().unwrap();
    assert_eq!(reply["success"], true, "{reply}");
    client.checked("stop_session", parent).await;
    daemon.stop().await;
    model.finish().await.unwrap();
    windows_cleanup::remove_profile(machine.root).await;
    assert_eq!(pyrun["role"], "tool", "{pyrun}");
    assert_eq!(bash["role"], "tool", "{bash}");
    assert!(
        pyrun.to_string().contains("pyrun-output-42") && bash.to_string().contains("bash-output-42"),
        "pyrun: {pyrun}; bash: {bash}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hub_parent_spawns_a_child_on_a_windows_spoke_and_receives_its_reply() {
    let mut model = Model::new().await;
    let hub_machine = Machine::new(HUB, model.endpoint, None);
    let spoke_machine = Machine::new(SPOKE, model.endpoint, Some(&hub_machine));
    let (mut hub, mut hub_client) = hub_machine.start_daemon().await;
    hub_machine.check_stdio_connector().await;
    let (mut spoke, spoke_client) = spoke_machine.start_daemon().await;
    wait_online(&mut hub_client, SPOKE).await;

    let (parent, prompt) = prompt_session(hub_client, &hub_machine).await;

    let spawn = json!({"prompt":format!("{CHILD_MARK} work"),"host":SPOKE,"cwd":spoke_machine.path("work")});
    let first = next_request(&mut model, &mut hub, &mut spoke).await;
    assert!(is_parent(&first), "the parent asks first: {}", first.body);
    first.respond(None, "spawn_agent", spawn).await;

    let one = next_request(&mut model, &mut hub, &mut spoke).await;
    let two = next_request(&mut model, &mut hub, &mut spoke).await;
    let (after_spawn, child) = match (is_parent(&one), is_parent(&two)) {
        (true, false) => (one, two),
        (false, true) => (two, one),
        _ => panic!("expected one parent and one child request: {}, {}", one.body, two.body),
    };
    assert!(
        child.body.to_string().contains(CHILD_MARK),
        "the child runs the spawned prompt: {}",
        child.body
    );
    after_spawn
        .respond(Some("The child is working."), "end_turn", json!({"reason":"waiting"}))
        .await;
    child
        .respond(None, "write", json!({"path":"child-note.txt","content":NOTE}))
        .await;

    let child_done = next_request(&mut model, &mut hub, &mut spoke).await;
    assert!(
        !is_parent(&child_done),
        "the child continues after its write: {}",
        child_done.body
    );
    let write_result = child_done.body["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(write_result["role"], "tool");
    assert!(
        write_result["content"].to_string().contains("child-note.txt"),
        "{write_result}"
    );
    assert_eq!(
        std::fs::read_to_string(spoke_machine.path("work/child-note.txt")).expect("the child wrote its note"),
        NOTE
    );
    assert!(
        !hub_machine.path("work/child-note.txt").exists(),
        "the note is in the spoke's cwd"
    );
    child_done
        .respond(Some(CHILD_REPLY), "end_turn", json!({"reason":"done"}))
        .await;

    let woken = next_request(&mut model, &mut hub, &mut spoke).await;
    assert!(is_parent(&woken), "only the parent asks again: {}", woken.body);
    assert!(
        woken.body["messages"].to_string().contains(CHILD_REPLY),
        "the parent receives the child's reply: {}",
        woken.body["messages"]
    );
    woken
        .respond(Some("The child finished."), "end_turn", json!({"reason":"done"}))
        .await;

    let (mut hub_client, reply) = tokio::time::timeout(TIMEOUT, prompt)
        .await
        .expect("parent prompt did not finish")
        .expect("prompt task");
    assert_eq!(reply["success"], true, "{reply}");
    assert!(
        spoke_machine.stored_text_mentions("sessions", CHILD_MARK)
            || spoke_machine.stored_text_mentions("state", CHILD_MARK),
        "the spoke stores the child session"
    );
    let stopped = hub_client.checked("stop_session", parent).await;
    assert_eq!(stopped["session"]["status"], "ended", "{stopped}");

    drop((hub_client, spoke_client));
    spoke.stop().await;
    hub.stop().await;
    model.finish().await.expect("model listener");
    windows_cleanup::remove_profile(spoke_machine.root).await;
    windows_cleanup::remove_profile(hub_machine.root).await;
}
