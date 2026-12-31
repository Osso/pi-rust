//! Runs the task tracker program. It gets the tracker address and token from the Secrets Broker, so
//! Pi never holds them.

use std::io;
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;

use pi_ai::request::BoxFuture;
use tokio::io::AsyncWriteExt;

/// The broker gives the token only to this root-owned file.
const LT_PROGRAM: &str = "/usr/local/bin/lt";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LtOutput {
    /// `None` after a signal.
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `lt` with the given arguments. `Err` means that it did not start or did not end in time.
pub type LtRunner = Arc<dyn Fn(Vec<String>) -> BoxFuture<'static, Result<LtOutput, String>> + Send + Sync>;

pub fn lt_runner(limit: Duration) -> LtRunner {
    Arc::new(move |args| Box::pin(run_program(LT_PROGRAM, args, None, limit)))
}

/// Runs `lt` with `input` on its standard input.
pub async fn run_lt(args: Vec<String>, input: Option<String>, limit: Duration) -> Result<LtOutput, String> {
    run_program(LT_PROGRAM, args, input, limit).await
}

async fn run_program(
    program: &'static str,
    args: Vec<String>,
    input: Option<String>,
    limit: Duration,
) -> Result<LtOutput, String> {
    let output = tokio::time::timeout(limit, program_output(program, args, input))
        .await
        .map_err(|_| format!("{program} did not end in {} s", limit.as_secs_f64()))?
        .map_err(|error| format!("{program}: {error}"))?;
    Ok(LtOutput {
        exit_code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    })
}

async fn program_output(program: &str, args: Vec<String>, input: Option<String>) -> io::Result<Output> {
    let mut child = tokio::process::Command::new(program)
        .args(args)
        // It selects a local database instead of the tracker.
        .env_remove("LT_DB")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    if let Some((mut stdin, input)) = child.stdin.take().zip(input) {
        stdin.write_all(input.as_bytes()).await?;
    }
    child.wait_with_output().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str, limit: Duration) -> impl Future<Output = Result<LtOutput, String>> {
        run_program("/bin/sh", vec!["-c".into(), script.into()], None, limit)
    }

    #[tokio::test]
    async fn returns_the_exit_code_and_both_outputs() {
        let output = shell("echo out; echo problem >&2; exit 3", Duration::from_secs(10)).await;
        assert_eq!(
            output,
            Ok(LtOutput {
                exit_code: Some(3),
                stdout: "out\n".into(),
                stderr: "problem".into(),
            })
        );
    }

    #[tokio::test]
    async fn passes_the_input() {
        let output = run_program("/bin/cat", Vec::new(), Some("body".into()), Duration::from_secs(10)).await;
        assert_eq!(output.unwrap().stdout, "body");
    }

    #[tokio::test]
    async fn stops_a_program_that_does_not_end() {
        let directory = tempfile::tempdir().unwrap();
        let late = directory.path().join("late");
        let script = format!("sleep 0.5; touch '{}'", late.display());
        let error = shell(&script, Duration::from_millis(50)).await.unwrap_err();
        assert_eq!(error, "/bin/sh did not end in 0.05 s");
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(!late.exists(), "the shell was stopped before its next command");
    }

    #[tokio::test]
    async fn reports_a_missing_program() {
        let error = run_program("/nonexistent/lt", Vec::new(), None, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(error.starts_with("/nonexistent/lt: "), "{error}");
    }
}
