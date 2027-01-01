//! Process harness for the print/RPC mode wire tests.
//!
//! Spawns `pi-mode-harness` (a real `AgentSessionRuntime` over the faux
//! provider) over stdin/stdout, collects output lines in wire order, and
//! normalizes only ids, timestamps, durations and temp paths. Tests compare
//! the normalized lines with golden files under `tests/fixtures/modes/`.

use pi_js_compat::js_json::JsValueParts;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const LINE_TIMEOUT: Duration = Duration::from_secs(60);

/// Temporary root for golden-file tests. Paths under it reach the system prompt, so
/// its length changes the faux token estimates; a fixed-length `/tmp` path keeps the
/// goldens independent of the host `TMPDIR`.
pub fn golden_temp_root() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("pi-golden-")
        .tempdir_in("/tmp")
        .expect("golden temp root")
}

pub struct ModeHarness {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    lines: Receiver<Option<String>>,
    stderr: Arc<Mutex<String>>,
    pub collected: Vec<String>,
}

impl ModeHarness {
    pub fn spawn_rust(env: &[(&str, String)], cwd: &Path) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi-mode-harness"));
        command
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        for (name, value) in env {
            command.env(name, value);
        }
        Self::spawn(command)
    }

    pub fn spawn(mut command: Command) -> Self {
        let paused = command
            .get_envs()
            .any(|(name, value)| name == "PI_HARNESS_PAUSE_STDOUT" && value == Some(std::ffi::OsStr::new("1")));
        let gate = paused.then(|| {
            command
                .get_envs()
                .find(|(name, _)| *name == "PI_HARNESS_RPC_ROOT")
                .and_then(|(_, value)| value)
                .map(PathBuf::from)
                .expect("paused stdout requires fixture root")
                .join("rpc-stdout-release")
        });
        let mut child = command.spawn().expect("mode harness must start");
        let stdin = child.stdin.take().expect("stdin must be piped");
        let stdout = child.stdout.take().expect("stdout must be piped");
        let mut stderr = child.stderr.take().expect("stderr must be piped");
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            if let Some(gate) = gate {
                let deadline = Instant::now() + LINE_TIMEOUT;
                while !gate.exists() {
                    assert!(Instant::now() < deadline, "stdout gate must be released");
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else {
                    break;
                };
                if sender.send(Some(line)).is_err() {
                    break;
                }
            }
            let _ = sender.send(None);
        });
        let collected_stderr = Arc::new(Mutex::new(String::new()));
        let stderr_sink = Arc::clone(&collected_stderr);
        std::thread::spawn(move || {
            let mut buffer = String::new();
            let _ = std::io::Read::read_to_string(&mut stderr, &mut buffer);
            *stderr_sink.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = buffer;
        });
        Self {
            child: Some(child),
            stdin: Some(stdin),
            lines,
            stderr: collected_stderr,
            collected: Vec::new(),
        }
    }

    pub fn close_stdin(&mut self) {
        drop(self.stdin.take());
    }

    pub fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin must stay open");
        stdin.write_all(line.as_bytes()).expect("command write");
        stdin.write_all(b"\n").expect("command newline");
        stdin.flush().expect("command flush");
    }

    /// Collects lines until `predicate` matches, returning the matched line.
    pub fn wait_for(&mut self, predicate: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + LINE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(remaining) {
                Ok(Some(line)) => {
                    let matched = predicate(&line);
                    self.collected.push(line.clone());
                    if matched {
                        return line;
                    }
                }
                Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                    panic!("harness exited before the expected line; stderr: {}", self.stderr());
                }
                Err(RecvTimeoutError::Timeout) => {
                    panic!(
                        "timed out waiting for a line; last lines: {:?}; stderr: {}",
                        &self.collected[self.collected.len().saturating_sub(5)..],
                        self.stderr()
                    );
                }
            }
        }
    }

    pub fn wait_for_id(&mut self, id: &str) -> String {
        let needle = format!("\"id\":\"{id}\"");
        self.wait_for(|line| line.contains(&needle))
    }

    /// Closes stdin and collects the remaining output until the process exits.
    pub fn finish(mut self) -> (Vec<String>, i32, String) {
        drop(self.stdin.take());
        while let Ok(Some(line)) = self.lines.recv_timeout(LINE_TIMEOUT) {
            self.collected.push(line);
        }
        let mut child = self.child.take().expect("harness child must be present");
        let status = child.wait().expect("harness must exit");
        std::thread::sleep(Duration::from_millis(50));
        let stderr = self.stderr();
        (std::mem::take(&mut self.collected), status.code().unwrap_or(-1), stderr)
    }

    /// Require a signal-triggered exit without letting a broken shutdown hang the test.
    pub fn finish_with_exit_deadline(mut self, timeout: Duration) -> (Vec<String>, i32, String) {
        let deadline = Instant::now() + timeout;
        loop {
            if self
                .child
                .as_mut()
                .unwrap()
                .try_wait()
                .expect("harness status")
                .is_some()
            {
                return self.finish();
            }
            assert!(Instant::now() < deadline, "mode must exit before the signal deadline");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Signal the mode process; require it to be in our private group.
    pub fn signal_actual_process(&self, pid: u32, signal: rustix::process::Signal) {
        let pid = rustix::process::Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
        let group = rustix::process::Pid::from_raw(self.child.as_ref().unwrap().id() as i32).unwrap();
        assert_eq!(
            rustix::process::getpgid(Some(pid)).unwrap(),
            group,
            "mode PID must belong to its private harness group"
        );
        rustix::process::kill_process(pid, signal).unwrap();
    }

    pub fn is_running(&mut self) -> bool {
        self.child
            .as_mut()
            .expect("harness process")
            .try_wait()
            .expect("process status")
            .is_none()
    }

    pub fn stderr(&self) -> String {
        self.stderr
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Drop for ModeHarness {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            kill_harness_process_group(&mut child);
            let _ = child.wait();
        }
    }
}

fn kill_harness_process_group(child: &mut Child) {
    use rustix::process::{Pid, Signal, kill_process_group};

    if let Some(pid) = Pid::from_raw(child.id() as i32) {
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let _ = child.kill();
}

/// Substitutions for run-dependent values: ids, timestamps, durations, temp paths.
#[derive(Clone, Default)]
pub struct Normalizer {
    replacements: Vec<(String, &'static str)>,
}

impl Normalizer {
    pub fn path(mut self, path: &str, placeholder: &'static str) -> Self {
        self.replacements.push((path.to_owned(), placeholder));
        self
    }

    pub fn normalize(&self, line: &str) -> String {
        let mut line = line.to_owned();
        for (path, placeholder) in &self.replacements {
            line = line.replace(path, placeholder);
        }
        line = replace_timestamps(&line);
        line = replace_prompt_inputs(&line);
        line = replace_entry_ids(&line);
        line = replace_uuids(&line);
        line = replace_session_file(&line);
        line = replace_export_path(&line);
        line
    }
}

// The session date and temporary checkout path also affect the provider prefix hash.
fn replace_prompt_inputs(line: &str) -> String {
    static DATE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"("childAgent":(?:true|false),"date":")\d{4}-\d{2}-\d{2}""#).expect("prompt date regex")
    });
    static PREFIX: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#""requestPrefixHash":"[0-9a-f]{64}""#).expect("request prefix regex"));
    let line = DATE.replace_all(line, r#"${1}<date>""#);
    static PROMPT_DATE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"Current date: \d{4}-\d{2}-\d{2}").expect("prompt text date regex"));
    let line = PROMPT_DATE.replace_all(&line, "Current date: <date>");
    PREFIX
        .replace_all(&line, r#""requestPrefixHash":"<hash>""#)
        .into_owned()
}

fn replace_timestamps(line: &str) -> String {
    static TIMESTAMP_FIELD: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#""timestamp":("[^"]*"|-?\d+(?:\.\d+)?)"#).expect("timestamp regex"));
    static DURATION_FIELD: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#""(startedAt|finishedAt|durationMs)":-?\d+(?:\.\d+)?"#).expect("duration regex")
    });
    // The time of a user message that a compaction carries, in its text and in its details.
    static USER_MESSAGE_TIME: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(\\n\[|"time":")\d{4}-\d{2}-\d{2}T[\d:.]+Z(\]|")"#).expect("user message time regex")
    });
    let line = TIMESTAMP_FIELD
        .replace_all(line, r#""timestamp":"<timestamp>""#)
        .into_owned();
    let line = DURATION_FIELD.replace_all(&line, r#""$1":<duration>"#);
    let line = USER_MESSAGE_TIME.replace_all(&line, "$1<time>$2");
    if line.starts_with(r#"{"type":"queue_update","#) {
        return normalize_queue_times(&line);
    }
    normalize_tool_start_times(&line)
}

fn normalize_queue_times(line: &str) -> String {
    use pi_js_compat::js_json::{JsValue, parse_lossless, stringify_lossless};
    let mut event = parse_lossless(line).expect("queue update");
    for key in ["steeringSentAtMs", "followUpSentAtMs"] {
        for value in event[key].as_array_mut().expect("queue times") {
            if matches!(value, JsValue::Number(_)) {
                *value = JsValue::Number(0.0);
            }
        }
    }
    stringify_lossless(&event)
}

fn normalize_tool_start_times(line: &str) -> String {
    use pi_js_compat::js_json::{JsValue, parse_lossless, stringify_lossless};

    let Some((prefix, tail)) = line.rsplit_once(",\"toolCallStarts\":") else {
        return line.to_owned();
    };
    let Some(starts) = tail.strip_suffix("}}") else {
        return line.to_owned();
    };
    let Ok(JsValueParts::Object(mut starts)) = parse_lossless(starts).map(JsValue::into_parts) else {
        return line.to_owned();
    };
    for value in starts.values_mut().filter(|value| matches!(value, JsValue::Number(_))) {
        *value = JsValue::Number(0.0);
    }
    let starts = stringify_lossless(&JsValue::Object(starts));
    format!("{prefix},\"toolCallStarts\":{starts}}}}}")
}

fn replace_uuids(line: &str) -> String {
    static UUID: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").expect("uuid regex")
    });
    UUID.replace_all(line, "<uuid>").into_owned()
}

fn replace_session_file(line: &str) -> String {
    static SESSION_FILE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#""sessionFile":"[^"]*""#).expect("session file regex"));
    SESSION_FILE
        .replace_all(line, r#""sessionFile":"<sessionFile>""#)
        .into_owned()
}

fn replace_export_path(line: &str) -> String {
    static PATH: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r#""path":"[^"]*\.html""#).expect("export path regex"));
    PATH.replace_all(line, r#""path":"<htmlPath>""#).into_owned()
}

fn replace_entry_ids(line: &str) -> String {
    const ENTRY_ID: &str = r"[0-9a-f]{8}(?:-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12})?";
    static ENTRY: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(&format!(r#""id":"{ENTRY_ID}","parentId":"#)).expect("entry id regex"));
    static REFERENCE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(&format!(r#""(parentId|leafId|entryId|firstKeptEntryId)":"{ENTRY_ID}""#))
            .expect("entry reference regex")
    });
    static MISSING_ENTRY: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(&format!(r#""error":"Entry {ENTRY_ID} not found""#)).expect("missing entry regex")
    });
    let line = ENTRY.replace_all(line, r#""id":"<entryId>","parentId":"#);
    let line = REFERENCE.replace_all(&line, r#""$1":"<entryId>""#);
    MISSING_ENTRY
        .replace_all(&line, r#""error":"Entry <entryId> not found""#)
        .into_owned()
}

#[test]
fn normalizes_entry_ids_without_relabeling_request_or_session_ids() {
    let line = concat!(
        r#"{"id":"aaaaaaaa-0000-4000-8000-000000000001","sessionId":"bbbbbbbb-0000-7000-8000-000000000002","#,
        r#""entries":[{"id":"cccccccc","parentId":null},{"id":"dddddddd-0000-4000-8000-000000000003","parentId":"cccccccc"}],"#,
        r#""leafId":"dddddddd-0000-4000-8000-000000000003"}"#,
    );
    let expected = concat!(
        r#"{"id":"<uuid>","sessionId":"<uuid>","#,
        r#""entries":[{"id":"<entryId>","parentId":null},{"id":"<entryId>","parentId":"<entryId>"}],"#,
        r#""leafId":"<entryId>"}"#,
    );
    assert_eq!(Normalizer::default().normalize(line), expected);
}

#[test]
fn normalizes_fork_and_compaction_entry_references() {
    let normalizer = Normalizer::default();
    let fork = r#"{"data":{"messages":[{"entryId":"aaaaaaaa-0000-4000-8000-000000000001","text":"message"}]}}"#;
    let compact = r#"{"data":{"firstKeptEntryId":"bbbbbbbb"}}"#;
    let clone = r#"{"error":"Entry cccccccc-0000-4000-8000-000000000002 not found"}"#;
    assert_eq!(
        normalizer.normalize(fork),
        r#"{"data":{"messages":[{"entryId":"<entryId>","text":"message"}]}}"#
    );
    assert_eq!(
        normalizer.normalize(compact),
        r#"{"data":{"firstKeptEntryId":"<entryId>"}}"#
    );
    assert_eq!(normalizer.normalize(clone), r#"{"error":"Entry <entryId> not found"}"#);
}

/// Creates a package directory of a fixed path length so documentation paths,
/// and therefore token estimates, are the same on every run.
pub fn create_package_dir(length: usize) -> PathBuf {
    static NEXT_PACKAGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = NEXT_PACKAGE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let prefix = format!("/tmp/pi-mode-pkg-{}-{sequence}-", std::process::id());
    assert!(
        length > prefix.len(),
        "package dir must be longer than the unique prefix"
    );
    let directory = PathBuf::from(format!("{prefix}{}", "x".repeat(length - prefix.len())));
    std::fs::create_dir(&directory).expect("unique package directory");
    install_package_assets(&directory);
    directory
}

// A shared target can reuse a binary compiled in a different checkout.
fn manifest_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory"))
}

pub fn mode_fixtures() -> PathBuf {
    manifest_dir().join("tests/fixtures/modes")
}

/// Copies the theme and export assets a `PI_PACKAGE_DIR` must provide.
pub fn install_package_assets(directory: &Path) {
    let package = manifest_dir();
    let source = package.join("theme");
    copy_directory(&source, &directory.join("theme"));
    copy_directory(&source, &directory.join("dist/modes/interactive/theme"));
    let templates = package.join("../pi-coding-agent-tools/src/core/export_html/templates");
    copy_directory(&templates, &directory.join("export-html"));
}

fn copy_directory(source: &Path, target: &Path) {
    std::fs::create_dir_all(target).expect("fixture directory");
    for entry in std::fs::read_dir(source).expect("fixture entries") {
        let entry = entry.expect("fixture entry");
        let destination = target.join(entry.file_name());
        if entry.file_type().expect("fixture file type").is_dir() {
            copy_directory(&entry.path(), &destination);
        } else {
            std::fs::copy(entry.path(), destination).expect("fixture file copy");
        }
    }
}

/// Compare normalized lines with `tests/fixtures/modes/<name>.jsonl`.
/// Set `PI_BLESS_MODE_GOLDENS=1` to rewrite the file from this run instead.
pub fn assert_golden(name: &str, lines: &[String]) {
    let path = mode_fixtures().join(format!("{name}.jsonl"));
    let actual = lines.iter().map(|line| format!("{line}\n")).collect::<String>();
    if std::env::var_os("PI_BLESS_MODE_GOLDENS").is_some() {
        std::fs::create_dir_all(path.parent().expect("golden directory")).expect("golden directory");
        std::fs::write(&path, &actual).expect("golden write");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("golden {}: {error}; bless with PI_BLESS_MODE_GOLDENS=1", path.display()));
    if expected != actual {
        let first = expected
            .lines()
            .zip(actual.lines())
            .position(|(left, right)| left != right)
            .unwrap_or_else(|| expected.lines().count().min(actual.lines().count()));
        panic!(
            "golden {} differs at line {}\nexpected: {:?}\nactual:   {:?}",
            path.display(),
            first + 1,
            expected.lines().nth(first),
            actual.lines().nth(first)
        );
    }
}
