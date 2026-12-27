use super::*;
#[cfg(unix)]
use std::os::unix::fs::symlink as symlink_file;
#[cfg(windows)]
use std::os::windows::fs::symlink_file;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
};

#[derive(serde::Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Config {
    #[serde(rename = "museBin")]
    pub bin: PathBuf,
    #[serde(skip)]
    pub home: PathBuf,
    pub max_sessions: usize,
    pub idle_minutes: u32,
    #[cfg(test)]
    #[serde(skip)]
    pub endpoint: Option<String>,
}
impl Default for Config {
    fn default() -> Self {
        let home = std::env::home_dir().unwrap_or_default();
        Self {
            bin: home.join(".local/bin/muse"),
            home,
            max_sessions: 4,
            idle_minutes: 30,
            #[cfg(test)]
            endpoint: None,
        }
    }
}
impl Config {
    pub fn load(agent_dir: &Path) -> Result<Self> {
        let path = agent_dir.join("muse.json");
        let cfg: Self = if path.try_exists()? {
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            Self::default()
        };
        if !cfg.bin.is_absolute() || cfg.max_sessions == 0 || cfg.idle_minutes == 0 {
            return Err("muse.json requires an absolute museBin and positive maxSessions and idleMinutes".into());
        }
        Ok(cfg)
    }
    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.bin);
        cmd.env_remove("META_API_KEY")
            .env_remove("MUSE_CONTRIBUTOR_MODE")
            .env("MUSE_NO_AUTO_UPDATE", "1")
            .env("HOME", &self.home)
            .kill_on_drop(true);
        #[cfg(test)]
        if self.endpoint.is_some() {
            cmd.env("TBH_CREDENTIAL_BACKEND", "file")
                .env("TBH_DISABLE_TELEMETRY", "1");
        }
        cmd
    }
}

async fn skills(cmd: &mut Command) -> Result<Value> {
    let output = cmd.args(["skills", "list", "--json"]).output().await?;
    if !output.status.success() {
        return Err(format!("muse skills: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    let list: Value = serde_json::from_slice(&output.stdout)?;
    let mut activation = json!({});
    for row in list["skills"].as_array().ok_or("missing Muse skills")? {
        let scope = row["scope"].as_str().ok_or("missing skill scope")?;
        let path = row["path"].as_str().ok_or("missing skill path")?;
        activation[scope][path] = json!("off");
    }
    Ok(activation)
}

fn settings(context: &Context, activation: Value, server: Option<&mcp::Server>) -> Value {
    let names = context
        .tools
        .iter()
        .flatten()
        .map(|tool| format!("mcp__pi__{}", tool.name))
        .collect::<Vec<_>>();
    let prompt = context
        .system_prompt
        .as_ref()
        .map(|s| s.to_utf8_lossy())
        .unwrap_or_default();
    let mut settings = json!({"schema_version":1,
        "run":{
            "system_prompt":prompt,"toolset":names,"workflow_trigger_mode":"off",
            "context_usage_message_enabled":false,
            "context_slimming":{"meta_context_note_enabled":false,"session_identity_enabled":false}
        },
        "skills":{"activation":activation},"context":{"foreign_personal_rules":false,"foreign_personal_skills":false},
        "context_compaction":{"soft_threshold":0.99,"hard_threshold":0.995}});
    for reminder in [
        "goal-reminder",
        "verify-reminder",
        "skill-reminder",
        "todo-reminder",
        "memory",
        "scope-reminder",
    ] {
        settings["runtime_capabilities"][format!("plugin:tbh-reminders:reminder:{reminder}")] =
            json!({"enabled":false});
    }
    if let Some(server) = server {
        settings["mcp_servers"] = json!({"pi":{
            "transport":"streamable_http", "url":format!("http://{}/mcp",server.addr),
            "headers":{"Authorization":"${PI_MUSE_MCP_AUTH}"}, "mode":"required",
            "tool_timeout_sec":604800, "startup_timeout_sec":30
        }});
    }
    settings
}

pub(super) struct Host {
    _child: Child,
    _config: tempfile::TempDir,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
    id: u64,
    pub server: Option<mcp::Server>,
}
impl Host {
    pub async fn spawn(cfg: &Config, cwd: &Path, context: &Context) -> Result<Self> {
        let xdg = tempfile::tempdir()?;
        let dir = xdg.path().join("muse");
        fs::create_dir(&dir)?;
        symlink_file(cfg.home.join(".config/muse/auth.json"), dir.join("auth.json"))?;
        let mut cmd = cfg.command();
        cmd.current_dir(cwd).env("XDG_CONFIG_HOME", xdg.path());
        let server = match &context.tools {
            Some(tools) if !tools.is_empty() => Some(mcp::Server::bind(tools.clone()).await?),
            _ => None,
        };
        let activation = skills(cfg.command().current_dir(cwd).env("XDG_CONFIG_HOME", xdg.path())).await?;
        let config = settings(context, activation, server.as_ref());
        #[cfg(test)]
        let config = {
            let mut config = config;
            if let Some(url) = &cfg.endpoint {
                config["endpoint_transport"] = json!({"base_url":url,"auth":"bearer"});
            }
            config
        };
        fs::write(dir.join("settings.json"), serde_json::to_vec(&config)?)?;
        if let Some(server) = &server {
            cmd.env("PI_MUSE_MCP_AUTH", format!("Bearer {}", server.token));
        }
        Self::initialize(cmd, xdg, server).await
    }
    async fn initialize(mut cmd: Command, xdg: tempfile::TempDir, server: Option<mcp::Server>) -> Result<Self> {
        let mut child = cmd
            .args([
                "serve",
                "--contributor-mode",
                "off",
                "--disable-request-user-input",
                "--trust-workspace",
                // The empty preset drops Muse's memory snapshot and workflow choice context.
                "--preset",
                "empty",
                "--no-session-log",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().ok_or("missing Muse stdin")?;
        let output = BufReader::new(child.stdout.take().ok_or("missing Muse stdout")?).lines();
        let mut host = Self {
            _child: child,
            _config: xdg,
            input,
            output,
            id: 0,
            server,
        };
        host.command("initialize", json!({"clientInfo":{"name":"pi_muse","version":"1.0"}}))
            .await?;
        host.write(json!({"jsonrpc":"2.0","method":"initialized"})).await?;
        Ok(host)
    }
    async fn write(&mut self, msg: Value) -> Result<()> {
        self.input.write_all(format!("{msg}\n").as_bytes()).await?;
        Ok(())
    }
    pub async fn command(&mut self, method: &str, mut params: Value) -> Result<Value> {
        if matches!(method, "session/start" | "turn/start") {
            params["commandId"] = json!(pi_agent_core::harness::session::uuid::uuidv7());
        }
        self.id += 1;
        self.write(json!({"jsonrpc":"2.0","method":method,"id":self.id,"params":params}))
            .await?;
        loop {
            let msg = Self::read(&mut self.output).await?;
            if msg["id"] == self.id {
                if let Some(err) = msg.get("error") {
                    return Err(format!("Muse {method}: {err}").into());
                }
                return Ok(msg["result"].clone());
            }
        }
    }
    async fn read(output: &mut Lines<BufReader<ChildStdout>>) -> Result<Value> {
        let line = output.next_line().await?.ok_or("Muse serve closed stdout")?;
        Ok(serde_json::from_str(&line)?)
    }
    pub async fn next(&mut self) -> Result<Event> {
        let Some(server) = &mut self.server else {
            return Ok(Event::Message(Self::read(&mut self.output).await?));
        };
        tokio::select! {
            biased;
            msg=Self::read(&mut self.output)=>Ok(Event::Message(msg?)),
            call=server.recv()=>Ok(Event::Call(Box::new(call?))),
        }
    }
}
pub(super) enum Event {
    Message(Value),
    Call(Box<mcp::Call>),
}
