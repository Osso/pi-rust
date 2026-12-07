//! Project root lookup through `git rev-parse` with bounded output capture, a timeout and child cleanup.

use super::*;

#[derive(Debug)]
pub(super) struct RootQueryError {
    pub(super) message: String,
    pub(super) cause: Option<String>,
}

impl RootQueryError {
    pub(super) fn new(message: String) -> Self {
        Self { message, cause: None }
    }
}

pub(super) struct GitOutput {
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

pub(super) fn query_project_root(cwd: &JsString) -> Result<PathBuf, RootQueryError> {
    let cwd_path = PathBuf::from(cwd.to_utf8().map_err(|_| {
        RootQueryError::new(format!(
            "Cannot discover Git project root at {}",
            encode_node_string(cwd)
        ))
    })?);
    let output = run_git_rev_parse(&cwd_path).map_err(|cause| RootQueryError {
        message: format!("Cannot discover Git project root at {}", encode_node_string(cwd)),
        cause: Some(cause),
    })?;
    project_root_from_git_output(cwd, cwd_path, &output)
}

fn project_root_from_git_output(
    cwd: &JsString,
    cwd_path: PathBuf,
    output: &GitOutput,
) -> Result<PathBuf, RootQueryError> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() {
        let root = stdout.trim();
        return Ok(if root.is_empty() { cwd_path } else { PathBuf::from(root) });
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("not a git repository") {
        return Ok(cwd_path);
    }
    let reason = git_failure_reason(&output.status, stderr.trim());
    Err(RootQueryError::new(format!(
        "Cannot discover Git project root at {}: {reason}",
        encode_node_string(cwd)
    )))
}

fn git_failure_reason(status: &std::process::ExitStatus, stderr: &str) -> String {
    if !stderr.is_empty() {
        return stderr.to_owned();
    }
    match status.code() {
        Some(status) => format!("git exited with status {status}"),
        None => "git exited with status null".to_owned(),
    }
}

fn run_git_rev_parse(cwd: &Path) -> Result<GitOutput, String> {
    let program = find_git_program(cwd).ok_or_else(|| "spawn git ENOENT".to_owned())?;
    run_git_program(cwd, &program)
}

pub(super) fn run_git_program(cwd: &Path, program: &Path) -> Result<GitOutput, String> {
    let child = spawn_git_child(cwd, program)?;
    read_git_output(child)
}

fn spawn_git_child(cwd: &Path, program: &Path) -> Result<Child, String> {
    Command::new(program)
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(cwd)
        .env_clear()
        .envs(pi_js_compat::process_env::vars())
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("spawn git {error}"))
}

fn read_git_output(mut child: Child) -> Result<GitOutput, String> {
    let overflow = Arc::new(AtomicBool::new(false));
    let stdout = child.stdout.take().ok_or_else(|| "git stdout unavailable".to_owned())?;
    let stderr = child.stderr.take().ok_or_else(|| "git stderr unavailable".to_owned())?;
    let stdout = capture_stream(stdout, overflow.clone());
    let stderr = capture_stream(stderr, overflow.clone());
    let status = wait_for_git(&mut child, &overflow)?;
    let stdout = join_git_output(stdout, "stdout")?;
    let stderr = join_git_output(stderr, "stderr")?;
    if overflow.load(Ordering::Relaxed) {
        return Err("spawnSync git ENOBUFS".to_owned());
    }
    Ok(GitOutput { status, stdout, stderr })
}

fn join_git_output(
    reader: thread::JoinHandle<Result<Vec<u8>, std::io::Error>>,
    stream: &str,
) -> Result<Vec<u8>, String> {
    reader
        .join()
        .map_err(|_| format!("git {stream} reader failed"))?
        .map_err(|error| format!("git {stream}: {error}"))
}

fn find_git_program(cwd: &Path) -> Option<PathBuf> {
    let path = pi_js_compat::process_env::get("PATH").unwrap_or_else(|| "/usr/bin:/bin".to_owned());
    let file_names = git_file_names();
    for directory in std::env::split_paths(std::ffi::OsStr::new(&path)) {
        let directory = if directory.as_os_str().is_empty() {
            cwd.to_owned()
        } else if directory.is_absolute() {
            directory
        } else {
            cwd.join(directory)
        };
        for name in &file_names {
            let candidate = directory.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn git_file_names() -> [&'static str; 2] {
    ["git.exe", "git"]
}

#[cfg(not(windows))]
fn git_file_names() -> [&'static str; 1] {
    ["git"]
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(super) fn capture_stream<R: Read + Send + 'static>(
    mut stream: R,
    overflow: Arc<AtomicBool>,
) -> thread::JoinHandle<Result<Vec<u8>, std::io::Error>> {
    thread::spawn(move || {
        let mut output = Vec::new();
        let mut buffer = [0_u8; GIT_READ_BUFFER_SIZE];
        loop {
            let count = stream.read(&mut buffer)?;
            if count == 0 {
                return Ok(output);
            }
            let remaining = GIT_MAX_BUFFER.saturating_sub(output.len());
            output.extend_from_slice(&buffer[..count.min(remaining)]);
            if count > remaining {
                overflow.store(true, Ordering::Relaxed);
            }
        }
    })
}

fn kill_and_reap_git(child: &mut Child) -> Result<(), String> {
    if let Err(kill_error) = child.kill() {
        return match child.try_wait() {
            Ok(Some(_)) => Ok(()),
            Ok(None) => Err(format!("failed to terminate Git process: {kill_error}")),
            Err(wait_error) => Err(format!(
                "failed to terminate Git process: {kill_error}; status check failed: {wait_error}"
            )),
        };
    }
    child
        .wait()
        .map(|_| ())
        .map_err(|error| format!("failed to reap Git process: {error}"))
}

fn append_cleanup_error(reason: &str, cleanup: Result<(), String>) -> String {
    match cleanup {
        Ok(()) => reason.to_owned(),
        Err(error) => format!("{reason}; {error}"),
    }
}

fn wait_for_git(child: &mut Child, overflow: &AtomicBool) -> Result<std::process::ExitStatus, String> {
    let deadline = StdInstant::now() + GIT_TIMEOUT;
    loop {
        if overflow.load(Ordering::Relaxed) {
            let cleanup = kill_and_reap_git(child);
            return Err(append_cleanup_error("spawnSync git ENOBUFS", cleanup));
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if StdInstant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                let cleanup = kill_and_reap_git(child);
                return Err(append_cleanup_error("spawnSync git ETIMEDOUT", cleanup));
            }
            Err(error) => {
                let reason = format!("spawnSync git {error}");
                let cleanup = kill_and_reap_git(child);
                return Err(append_cleanup_error(&reason, cleanup));
            }
        }
    }
}
