//! Bundled `claude-memory-session-end` extension (`extensions/claude-memory-session-end/src/index.ts`).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::process_env;

use crate::core::extensions::types::{BoxFuture, ExtensionApi, ExtensionContext, HandlerError, SessionShutdownEvent};
use crate::utils::child_process::node_spawn_error_message;
use crate::utils::iso_time::now_iso_string;

const CLAUDE_MEMORY: &str = "/home/osso/.cargo/bin/claude-memory";

pub fn claude_memory_session_end_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.on_session_shutdown(
        move |_event: SessionShutdownEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            Box::pin(async move {
                launch_index_if_transcript_exists(ctx.session_manager()?.get_session_file(), launch_index)?;
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

/// One log line; the log file write is the UTF-8 boundary.
fn format_log_line(message: &JsString) -> String {
    format!("[{}] {}\n", now_iso_string(), encode_node_utf8(message))
}

fn append_log_line(log_path: &Path, message: &JsString) -> std::io::Result<()> {
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(log_path)?;
    file.write_all(format_log_line(message).as_bytes())
}

fn report_launch_failure(log_path: &Path, session_path: &JsString, executable: &str, error: &std::io::Error) {
    let message = js_format!(
        "failed to launch index-file for session {}: {}",
        session_path,
        spawn_error_message(executable, error)
    );
    if let Err(log_error) = append_log_line(log_path, &message) {
        eprintln!(
            "{}; failed to write {}: {}",
            encode_node_utf8(&message),
            log_path.display(),
            error_message(&log_error)
        );
    }
}

fn launch_index_if_transcript_exists(
    session_file: Option<JsString>,
    launch: impl FnOnce(&JsString) -> Result<(), HandlerError>,
) -> Result<(), HandlerError> {
    let Some(session_file) = session_file.filter(exists_sync) else {
        return Ok(());
    };
    launch(&session_file)
}

fn launch_index(session_path: &JsString) -> Result<(), HandlerError> {
    let cache_home = match process_env::get("XDG_CACHE_HOME") {
        Some(cache_home) => PathBuf::from(cache_home),
        None => {
            let home = pi_js_compat::node_os::homedir().map_err(|error| HandlerError::new(error.message.clone()))?;
            PathBuf::from(encode_node_utf8(&home)).join(".cache")
        }
    };
    let log_path = cache_home.join("claude-memory").join("pi-index.log");
    launch_index_with(session_path, CLAUDE_MEMORY, &log_path)
}

fn launch_index_with(session_path: &JsString, executable: &str, log_path: &Path) -> Result<(), HandlerError> {
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| HandlerError::new(error_message(&error)))?;
    }
    let mut log_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|error| HandlerError::new(error_message(&error)))?;
    log_file
        .write_all(format_log_line(&js_format!("starting index-file for session {}", session_path)).as_bytes())
        .map_err(|error| HandlerError::new(error_message(&error)))?;

    let spawn = {
        pi_js_compat::node_child_process::set_node_detached(
            pi_js_compat::node_child_process::node_command(executable)
                .arg("index-file")
                .arg(encode_node_utf8(session_path))
                .stdin(Stdio::null())
                .stdout(Stdio::from(
                    log_file
                        .try_clone()
                        .map_err(|error| HandlerError::new(error_message(&error)))?,
                ))
                .stderr(Stdio::from(log_file)),
        )
        .spawn()
    };
    match spawn {
        Ok(mut child) => {
            // Node's child watcher reaps an unref'd child when it exits; wait off-thread so it never lingers as a zombie.
            std::thread::spawn(move || child.wait());
            Ok(())
        }
        Err(error) => {
            report_launch_failure(log_path, session_path, executable, &error);
            Ok(())
        }
    }
}

fn spawn_error_message(executable: &str, error: &std::io::Error) -> JsString {
    node_spawn_error_message("spawn", &JsString::from(executable), error)
}

fn error_message(error: &std::io::Error) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use tempfile::TempDir;

    use super::*;

    fn write_script(directory: &Path, body: &str) -> String {
        let path = directory.join("fake-claude-memory");
        crate::executable_script::write_executable_script(&path, body);
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn skips_indexing_without_a_transcript_path() {
        let mut launched = false;
        launch_index_if_transcript_exists(None, |_| {
            launched = true;
            Ok(())
        })
        .unwrap();
        assert!(!launched);
    }

    #[test]
    fn skips_missing_transcripts_and_launches_for_existing_files() {
        use std::cell::Cell;

        let temp = TempDir::new().unwrap();
        let launches = Cell::new(0);
        let missing = JsString::from(temp.path().join("missing.jsonl").to_str().unwrap());
        launch_index_if_transcript_exists(Some(missing), |_| {
            launches.set(launches.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(launches.get(), 0);

        let existing = temp.path().join("existing.jsonl");
        fs::write(&existing, "").unwrap();
        let existing = JsString::from(existing.to_str().unwrap());
        launch_index_if_transcript_exists(Some(existing), |_| {
            launches.set(launches.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(launches.get(), 1);
    }

    #[test]
    fn launches_index_file_detached_and_logs_the_start() {
        let temp = TempDir::new().unwrap();
        let script = write_script(temp.path(), "#!/bin/sh\nsleep 5\n");
        let log_path = temp.path().join("claude-memory/pi-index.log");

        launch_index_with(&"/tmp/pi fixture/session.jsonl".into(), &script, &log_path).unwrap();

        let log = fs::read_to_string(&log_path).unwrap();
        assert!(log.contains("starting index-file for session /tmp/pi fixture/session.jsonl"));
        assert!(log.contains("] starting index-file"));
    }

    #[test]
    fn reaps_the_index_helper_after_it_exits() {
        let temp = TempDir::new().unwrap();
        let pid_path = temp.path().join("pid");
        let script = write_script(temp.path(), &format!("#!/bin/sh\necho $$ > '{}'\n", pid_path.display()));
        let log_path = temp.path().join("claude-memory/pi-index.log");

        launch_index_with(&"/tmp/session.jsonl".into(), &script, &log_path).unwrap();

        let reaped = (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(25));
            let Ok(pid) = fs::read_to_string(&pid_path) else {
                return false;
            };
            // A zombie keeps its /proc entry; only a reaped child disappears.
            !Path::new(&format!("/proc/{}", pid.trim())).exists()
        });
        assert!(reaped, "exited index helper must not remain a zombie");
    }

    #[test]
    fn logs_spawn_failures_without_failing() {
        let temp = TempDir::new().unwrap();
        let log_path = temp.path().join("claude-memory/pi-index.log");

        launch_index_with(
            &"/tmp/failure.jsonl".into(),
            "/definitely/missing/claude-memory",
            &log_path,
        )
        .unwrap();

        let log = fs::read_to_string(&log_path).unwrap();
        assert!(log.contains("failed to launch index-file for session /tmp/failure.jsonl"));
        assert!(log.contains("spawn /definitely/missing/claude-memory ENOENT"));
    }
}
