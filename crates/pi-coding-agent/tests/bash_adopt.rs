use pi_coding_agent::core::tools::bash::{
    BashAdopt, BashDetachOptions, BashDetachedResult, BashExecOptions, BashOperations, DetachedBashProcess,
    create_local_bash_operations,
};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::JsString;
use std::sync::Arc;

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
