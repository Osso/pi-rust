use super::*;
use crate::shared_executable_script as executable_script;
#[path = "auth_refresh_provider.rs"]
mod auth_refresh_provider;
use std::time::Duration;

fn configure_systemctl_stub(root: &std::path::Path, command: &mut std::process::Command) -> Option<std::path::PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let bin = root.join("private-systemctl-bin");
        std::fs::create_dir_all(&bin).unwrap();
        let executable = bin.join("systemctl");
        let marker = root.join("systemctl-arguments.txt");
        executable_script::write_executable_script(
            &executable,
            r#"#!/bin/sh
printf '%s' "$*" > "$PI_TEST_SYSTEMCTL_ARGUMENTS"
exit 0
"#,
        );
        command.env("PATH", &bin).env("PI_TEST_SYSTEMCTL_ARGUMENTS", &marker);
        Some(marker)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, command);
        None
    }
}

const DEFAULT_RESTART_PROOF: &str = "PI_RUNTIME_DEFAULT_RESTART_PROOF";

#[test]
fn actual_default_runtime_restart_child() {
    let Some(root) = std::env::var_os(DEFAULT_RESTART_PROOF) else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    if std::env::var("PI_SELF_RESTART_REQUEST").as_deref() == Ok("1") {
        let proof: serde_json::Value = serde_json::from_str(&std::env::var("PI_SELF_RESTART_PROMPT").unwrap()).unwrap();
        let before: serde_json::Value =
            serde_json::from_slice(&std::fs::read(proof["before"].as_str().unwrap()).unwrap()).unwrap();
        let session = std::env::var("PI_SELF_RESTART_SESSION").unwrap();
        let interrupted_run = std::env::var("PI_SELF_RESTART_INTERRUPTED_RUN").as_deref() == Ok("1");
        let value = json!({"pid":std::process::id(),"samePid":before["pid"]==json!(std::process::id()),"oldPidMatches":std::env::var("PI_SELF_RESTART_OLD_PID").unwrap()==before["pid"].as_u64().unwrap().to_string(),"cwdRetained":json!(std::env::current_dir().unwrap())==before["cwd"],"sessionExists":std::path::Path::new(&session).exists(),"marker":std::env::var("PI_SELF_RESTART_REQUEST").unwrap(),"interruptedRun":interrupted_run});
        std::fs::write(proof["after"].as_str().unwrap(), value.to_string()).unwrap();
        return;
    }
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async {
        let harness = build_harness(false, false).await;
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let signal_started = entered.clone();
        let wait_for_release = release.clone();
        harness
            .faux
            .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
                move |_, _, _, _| {
                    let signal_started = signal_started.clone();
                    let wait_for_release = wait_for_release.clone();
                    Box::pin(async move {
                        signal_started.notify_one();
                        wait_for_release.notified().await;
                        Ok(pi_ai::providers::faux::faux_assistant_message(
                            "completed",
                            Default::default(),
                        ))
                    })
                },
            ))]);
        let session = harness.runtime.session();
        let agent = session.agent().clone();
        let _running = tokio::spawn(async move { agent.prompt("in flight").await });
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .expect("provider response must start");
        assert!(session.is_streaming());

        let proof =
            json!({"proof":"runtime-default","before":root.join("before.json"),"after":root.join("after.json")});
        std::fs::write(
            root.join("before.json"),
            json!({"pid":std::process::id(),"cwd":std::env::current_dir().unwrap()}).to_string(),
        )
        .unwrap();
        harness
            .runtime
            .restart(Some(&proof.to_string().into()), true)
            .await
            .unwrap();
        panic!("default process restarter returned");
    });
}

#[test]
fn default_process_restart_preserves_interrupted_run_state() {
    use std::process::Command;

    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("before.json"),
        json!({"pid":std::process::id(),"cwd":root.path()}).to_string(),
    )
    .unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .current_dir(root.path())
        .args([
            "--exact",
            "runtime_restart::actual_default_runtime_restart_child",
            "--nocapture",
        ])
        .env(DEFAULT_RESTART_PROOF, root.path())
        .env_remove("PI_SELF_RESTART_REQUEST")
        .env_remove("PI_SELF_RESTART_SESSION")
        .env_remove("PI_SELF_RESTART_PROMPT")
        .env_remove("PI_SELF_RESTART_OLD_PID")
        .env_remove("PI_SELF_RESTART_INTERRUPTED_RUN");
    let systemctl_marker = configure_systemctl_stub(root.path(), &mut command);
    let output = command.output().unwrap();
    assert!(output.status.success(), "native child: {output:?}");
    let actual: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.path().join("after.json")).unwrap()).unwrap();
    assert_eq!(actual["interruptedRun"], true);
    if let Some(marker) = systemctl_marker {
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "--user show-environment");
    }
}

const RELOCATION_CHILD: &str = "PI_RUNTIME_RELOCATION_REPAIR_CHILD";

#[test]
fn relocation_repairs_deleted_physical_cwd_child() {
    let Some(root) = std::env::var_os(RELOCATION_CHILD) else {
        return;
    };
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    executor.block_on(async {
        let harness = build_harness(false, false).await;
        let root = std::path::PathBuf::from(root);
        let target = root.join("target");
        std::fs::create_dir(&target).unwrap();
        let original = std::env::current_dir().unwrap();
        let capture = Arc::new(AtomicBool::new(false));
        let repaired = capture.clone();
        let expected = target.clone();
        let factory: pi_coding_agent::core::agent_session_runtime::CreateAgentSessionRuntimeFactory =
            Arc::new(|_| Box::pin(async { Err(pi_ai::request::CallbackError::new("fixture factory stop")) }));
        let runtime = AgentSessionRuntime::new(
            harness.runtime.session(),
            harness.runtime.services(),
            factory,
            vec![],
            None,
        );
        runtime.set_before_session_invalidate(Some(Arc::new(move || {
            repaired.store(
                std::env::current_dir().is_ok_and(|cwd| cwd == expected),
                Ordering::SeqCst,
            );
            Ok(())
        })));
        runtime
            .prepare_tool_result_relocation(&target.to_str().unwrap().into())
            .await
            .unwrap();
        let physical = root.join("deleted");
        std::fs::create_dir(&physical).unwrap();
        std::env::set_current_dir(&physical).unwrap();
        std::fs::remove_dir(&physical).unwrap();
        let result = runtime.activate_tool_result_relocation().await;
        std::env::set_current_dir(&original).unwrap();
        assert_eq!(result.unwrap_err().message, "fixture factory stop");
        println!(
            "RELOCATION_REPAIR:{}",
            json!({"repairedBeforeInvalidate":capture.load(Ordering::SeqCst)})
        );
    });
}

#[tokio::test]
async fn process_restart_receives_active_run_state() {
    let harness = build_harness(false, false).await;
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let signal_started = entered.clone();
    let wait_for_release = release.clone();
    harness
        .faux
        .set_responses(vec![pi_ai::providers::faux::FauxResponseStep::Factory(Arc::new(
            move |_, _, _, _| {
                let signal_started = signal_started.clone();
                let wait_for_release = wait_for_release.clone();
                Box::pin(async move {
                    signal_started.notify_one();
                    wait_for_release.notified().await;
                    Ok(pi_ai::providers::faux::faux_assistant_message(
                        "completed",
                        Default::default(),
                    ))
                })
            },
        ))]);
    let session = harness.runtime.session();
    let agent = session.agent().clone();
    let running = tokio::spawn(async move { agent.prompt("in flight").await });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("provider response must start");

    let observed = Arc::new(Mutex::new(None));
    let capture = observed.clone();
    harness.runtime.set_process_restarter(Arc::new(move |options| {
        *capture.lock().unwrap() = Some(options.interrupted_run);
        Box::pin(async { Err(pi_ai::request::CallbackError::new("fixture restarter stop")) })
    }));
    let teardown_started = Arc::new(tokio::sync::Notify::new());
    let notify = teardown_started.clone();
    harness.runtime.set_before_session_invalidate(Some(Arc::new(move || {
        notify.notify_one();
        Ok(())
    })));
    let runtime = harness.runtime.clone();
    let restarting = tokio::spawn(async move { runtime.restart(None, true).await });
    tokio::time::timeout(Duration::from_secs(5), teardown_started.notified())
        .await
        .expect("restart must reach teardown");
    release.notify_one();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), restarting)
            .await
            .expect("restart must finish")
            .unwrap()
            .unwrap_err()
            .message,
        "fixture restarter stop"
    );
    let _prompt_result = tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("in-flight prompt must finish");
    assert_eq!(*observed.lock().unwrap(), Some(true));
}

#[tokio::test]
async fn runtime_dispose_waits_for_oauth_refresh_to_settle() {
    use auth_refresh_provider::PROVIDER_ID;
    use pi_ai::oauth::unregister_oauth_provider;

    let harness = build_harness(false, false).await;
    let auth_storage = harness.runtime.services().auth_storage;
    auth_storage
        .set(
            PROVIDER_ID,
            json!({"type":"oauth","access":"old-access","refresh":"spent-refresh","expires":0}),
        )
        .unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    auth_refresh_provider::register_delayed_refresh_provider(started.clone(), release.clone());
    let refresh_storage = auth_storage.clone();
    let refreshing = tokio::spawn(async move {
        refresh_storage
            .get_api_key(
                PROVIDER_ID,
                pi_coding_agent::core::auth_storage::GetApiKeyOptions::default(),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("OAuth refresh must start");

    let teardown_started = Arc::new(tokio::sync::Notify::new());
    let notify = teardown_started.clone();
    harness.runtime.set_before_session_invalidate(Some(Arc::new(move || {
        notify.notify_one();
        Ok(())
    })));
    let runtime = harness.runtime.clone();
    let mut disposing = tokio::spawn(async move { runtime.dispose().await });
    tokio::time::timeout(Duration::from_secs(5), teardown_started.notified())
        .await
        .expect("runtime teardown must begin");
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut disposing)
            .await
            .is_err(),
        "teardown must wait for the active OAuth refresh"
    );

    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), &mut disposing)
        .await
        .expect("runtime disposal must finish after refresh settlement")
        .unwrap()
        .unwrap();
    assert_eq!(
        refreshing.await.unwrap().unwrap(),
        Some(JsString::from("rotated-access"))
    );
    let access = auth_storage
        .get(PROVIDER_ID)
        .and_then(|credential| credential.get("access").and_then(JsValue::as_string).cloned());
    assert_eq!(access, Some(JsString::from("rotated-access")));
    unregister_oauth_provider(PROVIDER_ID);
}
