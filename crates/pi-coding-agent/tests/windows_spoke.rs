#![cfg(windows)]

//! A native Windows `pi server` spoke links to a hub through its stdio `server.hubCommand`,
//! answers commands the hub routes to it, and runs a tool worker that writes and reads files.
//!
//! The test is the hub. The hub command is a private PowerShell connector that pipes its stdio
//! to a loopback socket this test listens on. A libtest helper would print its banner on the
//! link's stdout, which the spoke rejects as an invalid frame.

#[path = "support/windows_cleanup.rs"]
mod windows_cleanup;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::TcpListener;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::process::{Child, Command};

const TIMEOUT: Duration = Duration::from_secs(60);
const SPOKE: &str = "windows-spoke";
const HUB: &str = "fake-hub";
const CLIENT: &str = "operator";

fn path_text(path: &Path) -> String {
    path.to_str().expect("fixture path is UTF-8").to_owned()
}

fn read_log(log: &Path) -> String {
    std::fs::read_to_string(log).unwrap_or_else(|error| format!("<daemon log unreadable: {error}>"))
}

/// `powershell.exe` argv that connects stdin and stdout to `127.0.0.1:<port>` until either side closes.
fn hub_connector_argv(port: u16) -> Vec<String> {
    let system_root = std::env::var_os("SystemRoot").expect("SystemRoot is set on Windows");
    let powershell = PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    assert!(powershell.is_file(), "{} is missing", powershell.display());
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n\
         $client = New-Object System.Net.Sockets.TcpClient('127.0.0.1', {port})\n\
         $socket = $client.GetStream()\n\
         $up = [Console]::OpenStandardInput().CopyToAsync($socket)\n\
         $down = $socket.CopyToAsync([Console]::OpenStandardOutput())\n\
         [void][System.Threading.Tasks.Task]::WaitAny([System.Threading.Tasks.Task[]]@($up, $down))\n\
         $client.Close()\n"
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
struct Spoke {
    root: tempfile::TempDir,
}

impl Spoke {
    fn new(hub_port: u16) -> Self {
        let root = tempfile::tempdir().expect("private spoke root");
        for directory in [
            "agent",
            "state",
            "sessions",
            "run",
            "tmp",
            "kb",
            "work",
            "home/.config",
            "home/AppData/Roaming",
            "home/AppData/Local",
        ] {
            std::fs::create_dir_all(root.path().join(directory)).expect("create fixture directory");
        }
        let spoke = Self { root };
        spoke.write_agent_files(hub_port);
        spoke
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    fn write_agent_files(&self, hub_port: u16) {
        let settings = json!({
            "server":{"hub":HUB,"hubCommand":hub_connector_argv(hub_port)},
            "defaultProvider":"fixture","defaultModel":"fixture-model","defaultThinkingLevel":"off",
            "approvalPreset":"auto-approve","approvalPolicy":"auto-approve","sandboxProfile":"full-access",
            "disabledExtensions":["claude-memory-enrich","claude-memory-session-end"],
            "quietStartup":true,"autoCompaction":false
        });
        // A tool session never prompts, so nothing listens on the model port.
        let models = json!({"providers":{"fixture":{
            "baseUrl":"http://127.0.0.1:9/v1","api":"openai-completions","apiKey":"fixture-only",
            "models":[{"id":"fixture-model","name":"Fixture","reasoning":false,"input":["text"],"contextWindow":64000,"maxTokens":4096,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}}]
        }}});
        std::fs::write(self.path("agent/settings.json"), settings.to_string()).expect("write settings");
        std::fs::write(self.path("agent/models.json"), models.to_string()).expect("write models");
        std::fs::write(self.path("agent/auth.json"), "{}").expect("write auth");
    }

    fn start_daemon(&self) -> Child {
        let log = std::fs::File::create(self.path("daemon.log")).expect("create daemon log");
        let home = self.path("home");
        let tmp = self.path("tmp");
        Command::new(env!("CARGO_BIN_EXE_pi"))
            .arg("server")
            .current_dir(self.path("work"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("APPDATA", home.join("AppData/Roaming"))
            .env("LOCALAPPDATA", home.join("AppData/Local"))
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .env("TEMP", &tmp)
            .env("TMP", &tmp)
            .env("TMPDIR", &tmp)
            .env(pi_coding_agent::config::env_agent_dir(), self.path("agent"))
            .env(pi_coding_agent::config::env_state_dir(), self.path("state"))
            .env(pi_coding_agent::config::env_session_dir(), self.path("sessions"))
            .env("PI_KB_DIR", self.path("kb"))
            .env("PI_SERVER_HOST_ID", SPOKE)
            .env("PI_OFFLINE", "1")
            .env("PI_TELEMETRY", "0")
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .expect("spawn spoke daemon")
    }
}

/// The hub end of one spoke link: JSONL frames over the connector's socket.
struct HubLink {
    lines: Lines<BufReader<OwnedReadHalf>>,
    write: OwnedWriteHalf,
    log: PathBuf,
}

impl HubLink {
    async fn send(&mut self, frame: Value) {
        self.write
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .expect("write frame to spoke");
    }

    async fn next_frame(&mut self) -> Value {
        let line = tokio::time::timeout(TIMEOUT, self.lines.next_line())
            .await
            .unwrap_or_else(|_| panic!("spoke sent nothing: {}", read_log(&self.log)))
            .expect("read spoke frame")
            .unwrap_or_else(|| panic!("spoke closed the link: {}", read_log(&self.log)));
        serde_json::from_str(&line).unwrap_or_else(|error| panic!("spoke frame {line:?} is not JSON: {error}"))
    }

    /// Routes `command` to the spoke as the hub's operator client and returns its response data.
    async fn request(&mut self, id: &str, command: &str, fields: Value) -> Value {
        let mut frame = fields.as_object().expect("request fields").clone();
        frame.insert("id".into(), json!(id));
        frame.insert("type".into(), json!(command));
        frame.insert("client".into(), json!(CLIENT));
        self.send(Value::Object(frame)).await;
        loop {
            let frame = self.next_frame().await;
            if frame["type"] == "response" && frame["id"] == id {
                assert_eq!(frame["client"], CLIENT, "{frame}");
                assert_eq!(frame["command"], command, "{frame}");
                assert_eq!(frame["success"], true, "{command}: {frame}");
                return frame["data"].clone();
            }
        }
    }

    async fn call_tool(&mut self, id: &str, session: &Value, tool: &str, params: Value) -> Value {
        let fields = json!({
            "sessionId":session["sessionId"],"runtimeInstanceId":session["runtimeInstanceId"],
            "command":{"type":"call_tool","id":id,"toolName":tool,"params":params}
        });
        let response = self.request(id, "session_rpc", fields).await["response"].clone();
        assert_eq!(response["success"], true, "{tool}: {response}");
        response["data"]["result"].clone()
    }
}

/// Accepts the connector the spoke daemon runs, failing at once if the daemon exits first.
async fn accept_link(listener: &TcpListener, daemon: &mut Child, log: &Path) -> HubLink {
    let accepted = tokio::time::timeout(TIMEOUT, async {
        tokio::select! {
            accepted = listener.accept() => accepted.expect("accept hub connector").0,
            status = daemon.wait() => panic!("spoke daemon exited ({status:?}) before linking: {}", read_log(log)),
        }
    })
    .await
    .unwrap_or_else(|_| panic!("spoke never ran its hub connector: {}", read_log(log)));
    let (read, write) = accepted.into_split();
    HubLink {
        lines: BufReader::new(read).lines(),
        write,
        log: log.to_owned(),
    }
}

async fn stop_daemon(mut daemon: Child, log: &Path) {
    // Windows has no SIGTERM for a console-less child; the worker already stopped through the link.
    tokio::time::timeout(TIMEOUT, daemon.kill())
        .await
        .unwrap_or_else(|_| panic!("spoke daemon did not exit: {}", read_log(log)))
        .expect("kill spoke daemon");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn windows_spoke_links_to_the_hub_and_runs_a_routed_tool_worker() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("loopback hub listener");
    let spoke = Spoke::new(listener.local_addr().expect("hub listener address").port());
    let log = spoke.path("daemon.log");
    let home = path_text(&spoke.path("home"));
    let work = path_text(&spoke.path("work"));
    let mut daemon = spoke.start_daemon();
    let mut hub = accept_link(&listener, &mut daemon, &log).await;

    let hello = hub.next_frame().await;
    assert_eq!(hello["type"], "link_hello", "{hello}");
    assert_eq!(hello["version"], 1, "{hello}");
    assert_eq!(hello["hostId"], SPOKE, "{hello}");
    assert_eq!(hello["home"], home.as_str(), "{hello}");
    assert!(
        hello["serverInstanceId"].as_str().is_some_and(|id| !id.is_empty()),
        "{hello}"
    );
    hub.send(json!({"type":"link_hello_ack","version":1,"hostId":HUB}))
        .await;

    let routed = hub.request("hello", "hello", json!({"version":1})).await;
    assert_eq!(routed["hostId"], SPOKE, "{routed}");
    assert_eq!(routed["home"], home.as_str(), "{routed}");
    assert_eq!(routed["serverInstanceId"], hello["serverInstanceId"], "{routed}");

    let started = hub
        .request("start", "start_session", json!({"cwd":work,"toolSession":true}))
        .await;
    let session_id = started["session"]["sessionId"].clone();
    assert!(session_id.as_str().is_some_and(|id| !id.is_empty()), "{started}");
    let attached = hub
        .request(
            "attach",
            "attach_session",
            json!({"sessionId":session_id,"mode":"control"}),
        )
        .await;
    assert_eq!(attached["session"]["sessionId"], session_id, "{attached}");
    let session = json!({"sessionId":session_id,"runtimeInstanceId":attached["runtimeInstanceId"]});

    let content = "written by the Windows spoke\n";
    let written = hub
        .call_tool("write", &session, "write", json!({"path":"note.txt","content":content}))
        .await;
    assert_ne!(written["isError"], true, "{written}");
    assert_eq!(
        std::fs::read_to_string(spoke.path("work/note.txt")).expect("tool wrote into the session cwd"),
        content
    );
    let read = hub
        .call_tool("read", &session, "read", json!({"path":"note.txt"}))
        .await;
    assert_eq!(read["content"][0]["text"], content, "{read}");

    let stopped = hub.request("stop", "stop_session", session.clone()).await;
    assert_eq!(stopped["session"]["status"], "ended", "{stopped}");

    stop_daemon(daemon, &log).await;
    drop(hub);
    drop(listener);
    windows_cleanup::remove_profile(spoke.root).await;
}
