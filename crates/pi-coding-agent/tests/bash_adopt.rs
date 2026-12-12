use pi_coding_agent::core::tools::bash::{
    BashAdopt, BashDetachOptions, BashDetachedResult, BashExecOptions, BashOperations, DetachedBashProcess,
    create_local_bash_operations,
};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::JsString;
use std::sync::Arc;

#[cfg(target_os = "linux")]
#[tokio::test]
async fn rejected_adoption_reaps_the_unclaimed_process_before_returning_the_error() {
    use std::sync::Mutex;
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let handed_off = Arc::new(Mutex::new(None));
    let observed = handed_off.clone();
    let adopt: BashAdopt = Arc::new(move |process| {
        *observed.lock().unwrap() = Some((process.pid.unwrap(), process.exit));
        Box::pin(async { Err(pi_agent_core::ToolError::new("handoff rejected")) })
    });
    let detach = AbortController::new();
    let ready = detach.clone();
    let command = "printf ready; for i in {1..200}; do if [ -e release ]; then echo survived > marker; exit 0; fi; sleep 0.02; done; exit 3";
    let result = create_local_bash_operations(None)
        .exec(
            &command.into(),
            &cwd,
            BashExecOptions {
                on_data: Arc::new(move |_| {
                    ready.abort(None);
                    Ok(())
                }),
                signal: None,
                timeout: None,
                env: None,
                detach: Some(BashDetachOptions {
                    artifacts: None,
                    job_id: None,
                    signal: detach.signal(),
                    adopt: Some(adopt),
                }),
            },
        )
        .await;
    let (pid, exit) = handed_off.lock().unwrap().take().expect("adoption attempted");
    let survived = std::path::Path::new(&format!("/proc/{pid}")).exists();
    // Let a leaked child finish and collect it even on the failing implementation.
    std::fs::write(temp.path().join("release"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(6), exit.wait())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.unwrap_err().message, "handoff rejected");
    assert!(!survived, "unclaimed process {pid} remained after rejection");
    assert!(!temp.path().join("marker").exists());
}

/// Frozen bash.ts:249 races exit against adoption; when the exit wins, the started adoption keeps
/// running and finishes its own work (here a completion record written after the exit).
#[tokio::test]
async fn adoption_started_before_exit_keeps_running_after_the_foreground_exit_wins() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = JsString::from(temp.path().to_str().unwrap());
    let record = temp.path().join("completion.json");
    let written = record.clone();
    let adopt: BashAdopt = Arc::new(move |process: DetachedBashProcess| {
        let written = written.clone();
        Box::pin(async move {
            let exit = process.exit.wait().await?;
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            std::fs::write(&written, format!("{exit:?}")).unwrap();
            Ok(BashDetachedResult {
                job_id: "late".into(),
                message: "adopted".into(),
                log_path: None,
            })
        })
    });
    let controller = AbortController::new();
    controller.abort(None);

    let result = create_local_bash_operations(None)
        .exec(
            &"exit 3".into(),
            &cwd,
            BashExecOptions {
                on_data: Arc::new(|_| Ok(())),
                signal: None,
                timeout: None,
                env: None,
                detach: Some(BashDetachOptions {
                    artifacts: None,
                    job_id: None,
                    signal: controller.signal(),
                    adopt: Some(adopt),
                }),
            },
        )
        .await
        .unwrap();

    assert_eq!((result.exit_code, result.detached.is_some()), (Some(3.0), false));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !record.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "adoption never wrote its completion record"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}
