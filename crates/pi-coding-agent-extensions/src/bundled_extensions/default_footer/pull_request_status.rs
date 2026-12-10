use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use pi_ai::request::BoxFuture;
use pi_js_compat::js_json::{JsString, encode_node_utf8, parse_lossless};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use super::pull_request::{PullRequest, parse_pull_request};

const REFRESH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const GITHUB_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const OUTPUT_CHUNK_BYTES: usize = 8 * 1024;

pub(super) trait PullRequestReader: Send + Sync {
    fn read(&self, cwd: JsString, branch: JsString) -> BoxFuture<'static, Result<Option<PullRequest>, String>>;
}

pub(super) struct GithubCliPullRequestReader {
    program: OsString,
    timeout: Duration,
    max_output_bytes: usize,
}

impl Default for GithubCliPullRequestReader {
    fn default() -> Self {
        Self {
            program: OsString::from("github"),
            timeout: GITHUB_TIMEOUT,
            max_output_bytes: MAX_OUTPUT_BYTES,
        }
    }
}

impl GithubCliPullRequestReader {
    #[cfg(test)]
    fn with_limits(program: OsString, timeout: Duration, max_output_bytes: usize) -> Self {
        Self {
            program,
            timeout,
            max_output_bytes,
        }
    }
}

impl PullRequestReader for GithubCliPullRequestReader {
    fn read(&self, cwd: JsString, branch: JsString) -> BoxFuture<'static, Result<Option<PullRequest>, String>> {
        let program = self.program.clone();
        let timeout = self.timeout;
        let max_output_bytes = self.max_output_bytes;
        Box::pin(async move {
            let cwd = PathBuf::from(encode_node_utf8(&cwd));
            let branch = encode_node_utf8(&branch);
            let output = run_github_cli(&program, &cwd, &branch, timeout, max_output_bytes).await?;
            let value =
                parse_lossless(&output).map_err(|error| format!("github pr branch returned invalid JSON: {error}"))?;
            Ok(parse_pull_request(&value))
        })
    }
}

struct CapturedOutput {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn run_github_cli(
    program: &OsString,
    cwd: &std::path::Path,
    branch: &str,
    timeout: Duration,
    max_output_bytes: usize,
) -> Result<String, String> {
    let (mut child, stdout, stderr) = spawn_github_pr_branch(program, cwd, branch)?;
    let overflowed = Arc::new(AtomicBool::new(false));
    let overflow = Arc::new(Notify::new());
    let stdout_task = tokio::spawn(capture_stream(
        stdout,
        max_output_bytes,
        Arc::clone(&overflowed),
        Arc::clone(&overflow),
    ));
    let stderr_task = tokio::spawn(capture_stream(
        stderr,
        max_output_bytes,
        Arc::clone(&overflowed),
        Arc::clone(&overflow),
    ));
    let status = match wait_for_github_child(&mut child, timeout, &overflow).await {
        Ok(status) => status,
        Err(reason) => {
            let cleanup = cancel_capture_tasks(stdout_task, stderr_task).await;
            return Err(crate::bundled_extensions::append_cleanup_error(&reason, cleanup));
        }
    };
    let output = join_capture_tasks(stdout_task, stderr_task).await?;
    if overflowed.load(Ordering::Acquire) {
        return Err(format!("github pr branch output exceeded {max_output_bytes} bytes"));
    }
    github_cli_stdout(status, output)
}

/// Spawns `github pr branch` and takes its piped stdout and stderr.
fn spawn_github_pr_branch(
    program: &OsString,
    cwd: &std::path::Path,
    branch: &str,
) -> Result<(Child, tokio::process::ChildStdout, tokio::process::ChildStderr), String> {
    let mut child = tokio::process::Command::from(pi_js_compat::node_child_process::node_command(program))
        .arg("pr")
        .arg("branch")
        .arg(branch)
        .arg("--json")
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| format!("failed to start github pr branch: {error}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "github stdout was not piped".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "github stderr was not piped".to_owned())?;
    Ok((child, stdout, stderr))
}

/// The UTF-8 stdout of a successful run; a failed run reports its stderr.
fn github_cli_stdout(status: std::process::ExitStatus, output: CapturedOutput) -> Result<String, String> {
    if !status.success() {
        let stderr = String::from_utf8(output.stderr)
            .map_err(|error| format!("github pr branch stderr was not UTF-8: {error}"))?;
        return Err(format!("github pr branch exited with status {status}: {stderr}"));
    }
    drop(output.stderr);
    String::from_utf8(output.stdout).map_err(|error| format!("github pr branch output was not UTF-8: {error}"))
}

async fn wait_for_github_child(
    child: &mut Child,
    timeout: Duration,
    overflow: &Notify,
) -> Result<std::process::ExitStatus, String> {
    let output_wait = overflow.notified();
    tokio::pin!(output_wait);
    let wait = tokio::select! {
        result = tokio::time::timeout(timeout, child.wait()) => match result {
            Ok(Ok(status)) => Ok(status),
            Ok(Err(error)) => Err(format!("failed to wait for github pr branch: {error}")),
            Err(_) => Err(format!("github pr branch timed out after {} ms", timeout.as_millis())),
        },
        _ = &mut output_wait => Err("github pr branch output exceeded its size limit".to_owned()),
    };
    if let Err(reason) = wait {
        if let Err(error) = child.kill().await {
            return Err(format!("{reason}; failed to stop github pr branch: {error}"));
        }
        return Err(reason);
    }
    wait
}

async fn capture_stream<R>(
    mut reader: R,
    max_output_bytes: usize,
    overflowed: Arc<AtomicBool>,
    overflow: Arc<Notify>,
) -> Result<Vec<u8>, std::io::Error>
where
    R: AsyncRead + Unpin,
{
    let mut output = Vec::with_capacity(max_output_bytes.min(OUTPUT_CHUNK_BYTES));
    let mut chunk = [0; OUTPUT_CHUNK_BYTES];
    loop {
        let length = reader.read(&mut chunk).await?;
        if length == 0 {
            return Ok(output);
        }
        let remaining = max_output_bytes.saturating_sub(output.len());
        output.extend_from_slice(&chunk[..length.min(remaining)]);
        if length > remaining && !overflowed.swap(true, Ordering::AcqRel) {
            overflow.notify_one();
        }
    }
}

async fn cancel_capture_tasks(
    stdout_task: JoinHandle<Result<Vec<u8>, std::io::Error>>,
    stderr_task: JoinHandle<Result<Vec<u8>, std::io::Error>>,
) -> Result<(), String> {
    stdout_task.abort();
    stderr_task.abort();
    let (stdout, stderr) = tokio::join!(stdout_task, stderr_task);
    verify_cancelled_capture(stdout, "stdout")?;
    verify_cancelled_capture(stderr, "stderr")
}

fn verify_cancelled_capture(
    result: Result<Result<Vec<u8>, std::io::Error>, tokio::task::JoinError>,
    stream: &str,
) -> Result<(), String> {
    match result {
        Err(error) if error.is_cancelled() => Ok(()),
        Err(error) => Err(format!("github {stream} reader task failed during cleanup: {error}")),
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(format!("failed to read github {stream} during cleanup: {error}")),
    }
}

async fn join_capture_tasks(
    stdout_task: JoinHandle<Result<Vec<u8>, std::io::Error>>,
    stderr_task: JoinHandle<Result<Vec<u8>, std::io::Error>>,
) -> Result<CapturedOutput, String> {
    let stdout = join_capture_task(stdout_task, "stdout");
    let stderr = join_capture_task(stderr_task, "stderr");
    let (stdout, stderr) = tokio::join!(stdout, stderr);
    Ok(CapturedOutput {
        stdout: stdout?,
        stderr: stderr?,
    })
}

async fn join_capture_task(task: JoinHandle<Result<Vec<u8>, std::io::Error>>, stream: &str) -> Result<Vec<u8>, String> {
    task.await
        .map_err(|error| format!("github {stream} reader task failed: {error}"))?
        .map_err(|error| format!("failed to read github {stream}: {error}"))
}

struct PullRequestStatusState {
    branch: Option<JsString>,
    pull_request: Option<PullRequest>,
    reading: bool,
    disposed: bool,
}

pub(super) struct PullRequestStatus {
    cwd: JsString,
    get_branch: Arc<dyn Fn() -> Option<JsString> + Send + Sync>,
    on_change: Arc<dyn Fn() + Send + Sync>,
    reader: Arc<dyn PullRequestReader>,
    state: Mutex<PullRequestStatusState>,
    refresh_requested: Arc<Notify>,
    timer: Mutex<Option<JoinHandle<()>>>,
}

impl PullRequestStatus {
    pub(super) fn new(
        cwd: JsString,
        get_branch: Arc<dyn Fn() -> Option<JsString> + Send + Sync>,
        on_change: Arc<dyn Fn() + Send + Sync>,
        reader: Arc<dyn PullRequestReader>,
    ) -> Self {
        Self {
            cwd,
            get_branch,
            on_change,
            reader,
            state: Mutex::new(PullRequestStatusState {
                branch: None,
                pull_request: None,
                reading: false,
                disposed: false,
            }),
            refresh_requested: Arc::new(Notify::new()),
            timer: Mutex::new(None),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, PullRequestStatusState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn get(&self) -> Option<PullRequest> {
        self.lock_state().pull_request.clone()
    }

    pub(super) fn start(self: &Arc<Self>) {
        let mut timer = self.timer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if timer.is_some() || self.lock_state().disposed {
            return;
        }
        let status = Arc::clone(self);
        *timer = Some(tokio::spawn(async move { status.run_refresh_loop().await }));
    }

    pub(super) fn branch_changed(&self) {
        self.observe_branch(current_pull_request_branch((self.get_branch)()));
        // A change during a read does not queue another read;
        // the finishing read retries if the branch still differs.
        if !self.lock_state().reading {
            self.refresh_requested.notify_one();
        }
    }

    pub(super) fn dispose(&self) {
        self.lock_state().disposed = true;
        self.refresh_requested.notify_one();
        if let Some(timer) = self
            .timer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            timer.abort();
        }
    }

    async fn run_refresh_loop(self: Arc<Self>) {
        loop {
            self.refresh().await;
            if self.lock_state().disposed {
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(REFRESH_INTERVAL) => {},
                _ = self.refresh_requested.notified() => {},
            }
        }
    }

    async fn refresh(&self) {
        let branch = current_pull_request_branch((self.get_branch)());
        self.observe_branch(branch.clone());
        let Some(branch) = branch else {
            return;
        };
        {
            let mut state = self.lock_state();
            if state.disposed || state.reading {
                return;
            }
            state.reading = true;
        }

        let result = self.reader.read(self.cwd.clone(), branch.clone()).await;
        let current_branch = current_pull_request_branch((self.get_branch)());
        let (changed, retry) = {
            let mut state = self.lock_state();
            state.reading = false;
            if state.disposed {
                return;
            }
            if state.branch != current_branch || current_branch.as_ref() != Some(&branch) {
                state.branch = current_branch;
                let changed = state.pull_request.take().is_some();
                (changed, true)
            } else if let Ok(pull_request) = result {
                let changed = state.pull_request != pull_request;
                state.pull_request = pull_request;
                (changed, false)
            } else {
                (false, false)
            }
        };
        if changed {
            (self.on_change)();
        }
        if retry {
            self.refresh_requested.notify_one();
        }
    }

    fn observe_branch(&self, branch: Option<JsString>) {
        let changed = {
            let mut state = self.lock_state();
            if state.branch == branch {
                return;
            }
            state.branch = branch;
            state.pull_request.take().is_some()
        };
        if changed {
            (self.on_change)();
        }
    }
}

impl Drop for PullRequestStatus {
    fn drop(&mut self) {
        if let Some(timer) = self
            .timer
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            timer.abort();
        }
    }
}

fn current_pull_request_branch(branch: Option<JsString>) -> Option<JsString> {
    branch.filter(|branch| branch.to_utf8().is_ok_and(|branch| branch != "detached"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::oneshot;

    use crate::bundled_extensions::default_footer::pull_request::{PullRequestChecks, PullRequestState};

    #[derive(Default)]
    struct SequenceReader {
        responses: Mutex<VecDeque<Result<Option<PullRequest>, String>>>,
        branches: Mutex<Vec<JsString>>,
    }

    impl SequenceReader {
        fn with_responses(responses: impl IntoIterator<Item = Result<Option<PullRequest>, String>>) -> Self {
            Self {
                responses: Mutex::new(responses.into_iter().collect()),
                branches: Mutex::new(Vec::new()),
            }
        }

        fn branches(&self) -> Vec<JsString> {
            self.branches.lock().unwrap().clone()
        }
    }

    impl PullRequestReader for SequenceReader {
        fn read(&self, _cwd: JsString, branch: JsString) -> BoxFuture<'static, Result<Option<PullRequest>, String>> {
            self.branches.lock().unwrap().push(branch);
            let response = self.responses.lock().unwrap().pop_front().unwrap_or(Ok(None));
            Box::pin(async move { response })
        }
    }

    type PendingPullRequestRead = oneshot::Receiver<Result<Option<PullRequest>, String>>;

    struct PendingReader {
        calls: AtomicUsize,
        pending: Mutex<Option<PendingPullRequestRead>>,
        branches: Mutex<Vec<JsString>>,
    }

    impl PullRequestReader for PendingReader {
        fn read(&self, _cwd: JsString, branch: JsString) -> BoxFuture<'static, Result<Option<PullRequest>, String>> {
            self.branches.lock().unwrap().push(branch);
            match self.calls.fetch_add(1, Ordering::SeqCst) {
                0 => Box::pin(async { Ok(Some(open_pull_request())) }),
                1 => {
                    let receiver = self.pending.lock().unwrap().take().expect("pending response");
                    Box::pin(async move { receiver.await.expect("sender remains active") })
                }
                _ => Box::pin(async { Ok(None) }),
            }
        }
    }

    fn open_pull_request() -> PullRequest {
        PullRequest {
            number: 41_208,
            url: "https://github.com/earendil-works/pi/pull/41208".into(),
            state: PullRequestState::Open,
            checks: PullRequestChecks {
                passed: 4,
                running: 1,
                failed: 0,
            },
        }
    }

    fn status(
        branch: &Arc<Mutex<Option<JsString>>>,
        reader: Arc<dyn PullRequestReader>,
        on_change: &Arc<AtomicUsize>,
    ) -> Arc<PullRequestStatus> {
        let branch_reader = Arc::clone(branch);
        let change_counter = Arc::clone(on_change);
        Arc::new(PullRequestStatus::new(
            "/repo".into(),
            Arc::new(move || branch_reader.lock().unwrap().clone()),
            Arc::new(move || {
                change_counter.fetch_add(1, Ordering::SeqCst);
            }),
            reader,
        ))
    }

    async fn wait_for_calls(reader: &SequenceReader, expected: usize) {
        for _ in 0..20 {
            if reader.branches().len() >= expected {
                return;
            }
            tokio::task::yield_now().await;
        }
        assert!(reader.branches().len() >= expected);
    }

    #[tokio::test(start_paused = true)]
    async fn polls_every_five_minutes_and_notifies_only_when_displayed_data_changes() {
        let reader = Arc::new(SequenceReader::with_responses([
            Ok(Some(open_pull_request())),
            Ok(Some(open_pull_request())),
            Ok(Some(PullRequest {
                checks: PullRequestChecks {
                    passed: 0,
                    running: 0,
                    failed: 2,
                },
                ..open_pull_request()
            })),
            Ok(None),
        ]));
        let branch = Arc::new(Mutex::new(Some("main".into())));
        let changes = Arc::new(AtomicUsize::new(0));
        let status = status(&branch, reader.clone(), &changes);
        status.start();
        wait_for_calls(&reader, 1).await;
        assert_eq!(status.get(), Some(open_pull_request()));
        assert_eq!(changes.load(Ordering::SeqCst), 1);

        tokio::time::advance(REFRESH_INTERVAL - Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert_eq!(reader.branches().len(), 1);
        tokio::time::advance(Duration::from_millis(1)).await;
        wait_for_calls(&reader, 2).await;
        assert_eq!(changes.load(Ordering::SeqCst), 1);

        tokio::time::advance(REFRESH_INTERVAL).await;
        wait_for_calls(&reader, 3).await;
        assert_eq!(status.get().map(|pull_request| pull_request.checks.failed), Some(2));
        assert_eq!(changes.load(Ordering::SeqCst), 2);

        tokio::time::advance(REFRESH_INTERVAL).await;
        wait_for_calls(&reader, 4).await;
        assert_eq!(status.get(), None);
        assert_eq!(changes.load(Ordering::SeqCst), 3);
        status.dispose();
        tokio::time::advance(REFRESH_INTERVAL).await;
        tokio::task::yield_now().await;
        assert_eq!(reader.branches().len(), 4);
    }

    #[tokio::test]
    async fn keeps_last_display_on_reader_failure_and_skips_missing_branches() {
        let reader = Arc::new(SequenceReader::with_responses([
            Ok(Some(open_pull_request())),
            Err("github unavailable".to_owned()),
        ]));
        let branch = Arc::new(Mutex::new(Some("main".into())));
        let changes = Arc::new(AtomicUsize::new(0));
        let status = status(&branch, reader.clone(), &changes);

        status.refresh().await;
        status.refresh().await;
        assert_eq!(status.get(), Some(open_pull_request()));
        assert_eq!(changes.load(Ordering::SeqCst), 1);

        *branch.lock().unwrap() = None;
        status.branch_changed();
        assert_eq!(status.get(), None);
        assert_eq!(reader.branches().len(), 2);
        status.dispose();
    }

    #[tokio::test]
    async fn clears_old_branch_and_drops_a_read_that_finishes_after_branch_change() {
        let (sender, receiver) = oneshot::channel();
        let reader = Arc::new(PendingReader {
            calls: AtomicUsize::new(0),
            pending: Mutex::new(Some(receiver)),
            branches: Mutex::new(Vec::new()),
        });
        let branch = Arc::new(Mutex::new(Some("feature-a".into())));
        let changes = Arc::new(AtomicUsize::new(0));
        let status = status(&branch, reader.clone(), &changes);
        status.refresh().await;
        assert_eq!(status.get(), Some(open_pull_request()));

        let pending_status = Arc::clone(&status);
        let pending_read = tokio::spawn(async move { pending_status.refresh().await });
        for _ in 0..20 {
            if reader.calls.load(Ordering::SeqCst) == 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
        *branch.lock().unwrap() = Some("feature-b".into());
        status.branch_changed();
        assert_eq!(status.get(), None);
        sender.send(Ok(Some(open_pull_request()))).expect("read is pending");
        pending_read.await.expect("refresh task");
        status.refresh().await;
        assert_eq!(status.get(), None);
        assert_eq!(
            reader.branches.lock().unwrap().as_slice(),
            ["feature-a", "feature-a", "feature-b"]
        );
        assert_eq!(changes.load(Ordering::SeqCst), 2);
        status.dispose();
    }

    #[tokio::test(start_paused = true)]
    async fn returning_to_the_read_branch_during_a_read_does_not_queue_another_read() {
        let (sender, receiver) = oneshot::channel();
        let reader = Arc::new(PendingReader {
            calls: AtomicUsize::new(1),
            pending: Mutex::new(Some(receiver)),
            branches: Mutex::new(Vec::new()),
        });
        let branch = Arc::new(Mutex::new(Some("feature-a".into())));
        let status = status(&branch, reader.clone(), &Arc::new(AtomicUsize::new(0)));
        status.start();
        for _ in 0..20 {
            if reader.calls.load(Ordering::SeqCst) == 2 {
                break;
            }
            tokio::task::yield_now().await;
        }
        *branch.lock().unwrap() = Some("feature-b".into());
        status.branch_changed();
        *branch.lock().unwrap() = Some("feature-a".into());
        status.branch_changed();
        sender.send(Ok(Some(open_pull_request()))).expect("read is pending");
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }

        assert_eq!(status.get(), Some(open_pull_request()));
        assert_eq!(reader.branches.lock().unwrap().as_slice(), ["feature-a"]);
        tokio::time::advance(REFRESH_INTERVAL).await;
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert_eq!(reader.branches.lock().unwrap().len(), 2);
        status.dispose();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn github_reader_uses_the_session_directory_and_exact_arguments() {
        let directory = tempfile::tempdir().expect("temporary GitHub executable");
        let repository = tempfile::tempdir().expect("temporary repository");
        let arguments = directory.path().join("arguments");
        let response = r#"{"number":41208,"url":"https://github.com/earendil-works/pi/pull/41208","state":"open","checks":{"passed":4,"running":1,"failed":0}}"#;
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$PWD $*\" > '{}'\nprintf '%s\\n' '{}'\n",
            arguments.display(),
            response
        );
        let executable = directory.path().join("github");
        crate::executable_script::write_executable_script(&executable, &script);
        let reader =
            GithubCliPullRequestReader::with_limits(executable.into_os_string(), GITHUB_TIMEOUT, MAX_OUTPUT_BYTES);

        let pull_request = reader
            .read(
                repository.path().to_str().expect("UTF-8 repository path").into(),
                "feature/x".into(),
            )
            .await
            .expect("read fake GitHub response");

        assert_eq!(pull_request, Some(open_pull_request()));
        assert_eq!(
            std::fs::read_to_string(arguments)
                .expect("read recorded arguments")
                .trim(),
            format!("{} pr branch feature/x --json", repository.path().display())
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn github_reader_stops_commands_on_timeout_and_output_limit() {
        let directory = tempfile::tempdir().expect("temporary GitHub executable");
        let executable = directory.path().join("github");
        let cwd = directory.path().to_str().expect("UTF-8 repository path");
        for (body, timeout, max_output) in [
            ("while :; do :; done\n", Duration::from_millis(25), MAX_OUTPUT_BYTES),
            ("printf '123456789\\n'\n", GITHUB_TIMEOUT, 8),
        ] {
            crate::executable_script::write_executable_script(&executable, &format!("#!/bin/sh\n{body}"));
            let reader =
                GithubCliPullRequestReader::with_limits(executable.clone().into_os_string(), timeout, max_output);
            let result = reader.read(cwd.into(), "main".into()).await;
            assert!(result.is_err());
        }
    }
}
