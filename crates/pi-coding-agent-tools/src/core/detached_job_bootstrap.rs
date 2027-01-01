//! Gated detached payload bootstrap (`core/detached-job-bootstrap.ts`).
//!
//! Node uses `spawn(..., { detached: true })` plus a pipe on fd 3. `unsafe_code`
//! is forbidden, so the same process shape comes from `setsid(1)` and a shell
//! redirect: stdin is the gate pipe, fd 3 is a copy of it, and the payload's
//! stdin is `/dev/null` — identical descriptors, identical pid, new session.
//!
//! Windows does not implement the pre-execution gate. Refuse launch rather than run a
//! payload before its identity is persisted for dead-runtime recovery.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::process::{Child, Command, ExitStatus, Stdio};

use crate::core::runtime_process::{PayloadProcessIdentity, read_payload_process_identity};
use crate::utils::paths::node_dirname;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

/// `exec 3<&0 </dev/null` reproduces the source's fd-3 gate on stdin.
#[cfg(unix)]
const PAYLOAD_GATE_SCRIPT: &str = r#"exec 3<&0 </dev/null; IFS= read -r _ <&3 || exit 125; exec "$@""#;

#[derive(Debug)]
pub enum DetachedPayloadError {
    Io(io::Error),
    IdentityNotPersisted,
    AlreadyReleased,
    SplitOutput,
    SpawnFailed(JsString),
    UnsupportedPlatform,
}

impl DetachedPayloadError {
    pub fn message(&self) -> JsString {
        match self {
            Self::Io(source) => crate::core::tools::node_fs::operation_error_message(source),
            Self::IdentityNotPersisted => "Detached payload identity must be persisted before release".into(),
            Self::AlreadyReleased => "Detached payload gate was already released".into(),
            Self::SplitOutput => "Split detached payload output is not implemented".into(),
            Self::SpawnFailed(command) => js_format!("Could not start detached payload: {}", command),
            Self::UnsupportedPlatform => {
                "Detached payloads are not supported on Windows: the payload cannot be held until its identity is persisted"
                    .into()
            }
        }
    }
}

/// Fails on platforms where [`spawn_gated_detached_payload`] cannot gate a payload.
pub fn require_gated_payload_support() -> Result<(), DetachedPayloadError> {
    if cfg!(windows) {
        return Err(DetachedPayloadError::UnsupportedPlatform);
    }
    Ok(())
}

/// Owner-only file on Unix; Windows files inherit the parent directory's ACL.
pub(crate) fn private_file_options() -> OpenOptions {
    let options = OpenOptions::new();
    #[cfg(unix)]
    let mut options = options;
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}
impl std::fmt::Display for DetachedPayloadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message()))
    }
}

impl std::error::Error for DetachedPayloadError {}

impl From<io::Error> for DetachedPayloadError {
    fn from(source: io::Error) -> Self {
        Self::Io(source)
    }
}

pub struct GatedDetachedPayloadInput<'a> {
    pub args: &'a [JsString],
    pub command: &'a JsString,
    pub cwd: &'a JsString,
    /// `None` inherits the parent environment.
    pub env: Option<&'a [(JsString, JsString)]>,
    pub identity_path: &'a JsString,
    pub stderr_path: &'a JsString,
    pub stdout_path: &'a JsString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatedDetachedPayloadExit {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
}

#[derive(Debug)]
pub struct GatedDetachedPayload {
    child: Child,
    pid: u32,
    identity_path: JsString,
    gate: Option<std::process::ChildStdin>,
    identity_persisted: bool,
    released: bool,
}

/// Replaces the inherited environment with the explicit one, or with the current process env.
fn set_payload_env(command: &mut Command, env: Option<&[(JsString, JsString)]>) {
    command.env_clear();
    match env {
        Some(environment) => command.envs(
            environment
                .iter()
                .map(|(name, value)| (encode_node_utf8(name), encode_node_utf8(value))),
        ),
        None => command.envs(pi_js_compat::process_env::vars()),
    };
}

pub fn spawn_gated_detached_payload(
    input: &GatedDetachedPayloadInput<'_>,
) -> Result<GatedDetachedPayload, DetachedPayloadError> {
    let mut command = gated_payload_command(input)?;
    let output = open_shared_output_file(input.stdout_path, input.stderr_path)?;
    command
        .current_dir(encode_node_utf8(input.cwd))
        .stdin(Stdio::piped())
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::from(output));
    set_payload_env(&mut command, input.env);
    let mut child = command
        .spawn()
        .map_err(|_| DetachedPayloadError::SpawnFailed(input.command.to_owned()))?;
    let pid = child.id();
    let gate = child.stdin.take().expect("the gate pipe is always piped");
    Ok(GatedDetachedPayload {
        child,
        pid,
        identity_path: input.identity_path.clone(),
        gate: Some(gate),
        identity_persisted: false,
        released: false,
    })
}

/// The detached gate shell that runs the payload once the gate pipe delivers a line.
#[cfg(unix)]
fn gated_payload_command(input: &GatedDetachedPayloadInput<'_>) -> Result<Command, DetachedPayloadError> {
    let mut command = Command::new("/bin/sh");
    pi_js_compat::node_child_process::set_node_detached(&mut command);
    command
        .arg("-c")
        .arg(PAYLOAD_GATE_SCRIPT)
        .arg("pi-detached-gate")
        .arg(encode_node_utf8(input.command))
        .args(input.args.iter().map(encode_node_utf8));
    Ok(command)
}

#[cfg(windows)]
fn gated_payload_command(_input: &GatedDetachedPayloadInput<'_>) -> Result<Command, DetachedPayloadError> {
    Err(DetachedPayloadError::UnsupportedPlatform)
}

impl GatedDetachedPayload {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn persist_identity(&mut self) -> Result<(), DetachedPayloadError> {
        persist_payload_identity(&self.identity_path, self.pid)?;
        self.identity_persisted = true;
        Ok(())
    }

    pub fn release(&mut self) -> Result<(), DetachedPayloadError> {
        if !self.identity_persisted {
            return Err(DetachedPayloadError::IdentityNotPersisted);
        }
        if self.released {
            return Err(DetachedPayloadError::AlreadyReleased);
        }
        self.released = true;
        if let Some(mut gate) = self.gate.take() {
            gate.write_all(b"run\n")?;
        }
        Ok(())
    }

    pub async fn wait_for_exit(self) -> io::Result<GatedDetachedPayloadExit> {
        let child = self.child;
        let status = tokio::task::spawn_blocking(move || {
            let mut child = child;
            child.wait()
        })
        .await
        .map_err(io::Error::other)??;
        Ok(exit_of(status))
    }
}

fn exit_of(status: ExitStatus) -> GatedDetachedPayloadExit {
    GatedDetachedPayloadExit {
        exit_code: status.code(),
        signal: exit_signal(&status),
    }
}

#[cfg(unix)]
fn exit_signal(status: &ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(status)
}

/// Windows processes end with an exit code, never a signal.
#[cfg(windows)]
fn exit_signal(_status: &ExitStatus) -> Option<i32> {
    None
}

fn open_shared_output_file(stdout_path: &JsString, stderr_path: &JsString) -> Result<File, DetachedPayloadError> {
    if stdout_path != stderr_path {
        return Err(DetachedPayloadError::SplitOutput);
    }
    private_file_options()
        .create_new(true)
        .append(true)
        .open(encode_node_utf8(stdout_path))
        .map_err(|error| node_filesystem_error(&error, "open", stdout_path))
}

/// Records `pid` and its process group so dead-runtime recovery can stop an orphaned payload.
pub fn persist_payload_identity(path: &JsString, pid: u32) -> Result<(), DetachedPayloadError> {
    let identity = read_payload_process_identity(pid)
        .map_err(|source| io::Error::other(crate::core::extensions::types::HandlerError::new(source.message)))?;
    write_identity_file(path, &identity)?;
    #[cfg(target_os = "linux")]
    if let Err(error) = prefer_payload_for_oom(pid) {
        eprintln!("Could not set the memory kill preference for tool process {pid}: {error}");
    }
    Ok(())
}

/// Prefer the tool over its result collector and session worker under memory pressure.
#[cfg(target_os = "linux")]
fn prefer_payload_for_oom(pid: u32) -> io::Result<()> {
    const TOOL_SCORE: i32 = 500;
    let path = format!("/proc/{pid}/oom_score_adj");
    let current = std::fs::read_to_string(&path)?;
    let score = current.trim().parse::<i32>().map_err(io::Error::other)?;
    if score < TOOL_SCORE {
        std::fs::write(path, TOOL_SCORE.to_string())?;
    }
    Ok(())
}

fn write_identity_file(path: &JsString, identity: &PayloadProcessIdentity) -> Result<(), DetachedPayloadError> {
    let temporary_path = js_format!("{}.tmp", path);
    let mut file = private_file_options()
        .create(true)
        .write(true)
        .truncate(true)
        .open(encode_node_utf8(&temporary_path))
        .map_err(|error| node_filesystem_error(&error, "open", &temporary_path))?;
    file.write_all(format!("{}\n", serde_json::to_string(identity)?).as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(encode_node_utf8(&temporary_path), encode_node_utf8(path))?;
    let directory = node_dirname(path);
    File::open(encode_node_utf8(&directory))?.sync_all()?;
    Ok(())
}

fn node_filesystem_error(error: &io::Error, syscall: &str, path: &JsString) -> DetachedPayloadError {
    let message = pi_js_compat::node_fs::node_fs_error(error, syscall, path);
    DetachedPayloadError::Io(io::Error::other(crate::core::extensions::types::HandlerError::new(
        message,
    )))
}

impl From<serde_json::Error> for DetachedPayloadError {
    fn from(source: serde_json::Error) -> Self {
        Self::Io(io::Error::other(source))
    }
}
