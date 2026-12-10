use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize};

use super::process::publish_exit;
use super::*;

fn temp_script(name: &str, contents: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("temp dir must be created");
    let path = dir.path().join(name);
    std::fs::write(&path, contents).expect("child script must be written");
    (dir, path)
}

#[tokio::test]
async fn signal_only_startup_rejects_and_caches_send_error() {
    for (signal, delay) in [("TERM", ""), ("USR2", ""), ("KILL", ""), ("KILL", "sleep 0.25\n")] {
        let (_dir, script) = temp_script("child.sh", &format!("{delay}kill -s {signal} \"$$\"\n"));
        let client = RpcClient::new(RpcClientOptions {
            executable_path: Some("/bin/sh".into()),
            cli_path: Some(script.to_str().unwrap().into()),
            ..Default::default()
        });
        let mut start = Box::pin(client.start());
        assert!(futures_util::poll!(start.as_mut()).is_pending());
        // Wait for the real child to exit before completing the startup future.
        tokio::time::timeout(Duration::from_secs(3), async {
            while client.inner.sync.lock().unwrap().exit.is_none() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        let start_error = start.await.unwrap_err().value();
        let send_error = client.get_state().await.unwrap_err().value();
        client.stop().await.unwrap();
        let expected = pi_js_compat::js_json!({
            "name":"Error", "message":format!("Agent process exited (code=null signal=SIG{signal}). Stderr: "),
        });
        assert_eq!(start_error, expected);
        assert_eq!(send_error, expected);
    }
}

#[tokio::test]
async fn native_wait_failure_rejects_pending_requests_instead_of_disappearing() {
    let (_root, script) = temp_script("child.mjs", "process.stdin.resume();setInterval(()=>{},1000);");
    let client = RpcClient::new(RpcClientOptions {
        cli_path: Some(script.to_str().unwrap().into()),
        ..Default::default()
    });
    client.start().await.unwrap();
    let mut request = Box::pin(client.send(RpcCommandBody::GetState));
    assert!(futures_util::poll!(request.as_mut()).is_pending());
    let generation = client.inner.sync.lock().unwrap().active_generation.unwrap();
    let (exit_sender, _exit_receiver) = watch::channel(None);
    publish_exit(
        Arc::clone(&client.inner),
        generation,
        exit_sender,
        Err(std::io::Error::from_raw_os_error(rustix::io::Errno::IO.raw_os_error())),
    );
    let outcome = tokio::time::timeout(Duration::from_millis(100), request).await;
    client.stop().await.unwrap();
    let error = outcome
        .expect("native wait failure must settle the pending request")
        .unwrap_err();
    assert_eq!(error.message(), "Agent process error: wait EIO. Stderr: ");
}

#[tokio::test]
async fn injected_unreachable_signal_errors_return_native_errors_without_orphan_timers() {
    for (errno, in_kill_phase) in [(rustix::io::Errno::INVAL, false), (rustix::io::Errno::NOSYS, true)] {
        let (_root, script) = temp_script("child.mjs", "process.stdin.resume();setInterval(()=>{},1000);");
        let injected = Arc::new(AtomicBool::new(true));
        let inject = injected.clone();
        let client = RpcClient::with_kill(
            RpcClientOptions {
                cli_path: Some(script.to_str().unwrap().into()),
                ..Default::default()
            },
            Arc::new(move |pid, signal| {
                if !inject.load(Ordering::SeqCst) {
                    return kill_process(pid, signal);
                }
                if in_kill_phase && signal == Signal::TERM {
                    return Ok(());
                }
                Err(std::io::Error::from_raw_os_error(errno.raw_os_error()))
            }),
        );
        client.start().await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(2), client.stop())
            .await
            .unwrap()
            .unwrap_err();
        injected.store(false, Ordering::SeqCst);
        client.stop().await.unwrap();
        let value = error.value();
        assert_eq!(value["name"], JsValue::String("Error".into()));
        assert_eq!(value["syscall"], JsValue::String("kill".into()));
        assert_eq!(value["errno"], JsValue::Number(-f64::from(errno.raw_os_error())));
        assert_eq!(
            value["code"],
            JsValue::String(if in_kill_phase {
                "ENOSYS".into()
            } else {
                "EINVAL".into()
            })
        );
    }
}

#[tokio::test]
async fn stop_failure_retains_the_process_handle_and_reports_previous_failure() {
    let (_dir, script) = temp_script(
        "child.mjs",
        r#"process.on("SIGTERM", () => {});
process.stdin.resume();
setInterval(() => {}, 1000);
"#,
    );
    let fail_kill = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let kill_flag = Arc::clone(&fail_kill);
    let kill_calls = Arc::clone(&calls);
    let client = RpcClient::with_kill(
        RpcClientOptions {
            cli_path: Some(script.to_str().unwrap().into()),
            ..RpcClientOptions::default()
        },
        Arc::new(move |pid, signal| {
            kill_calls.fetch_add(1, Ordering::SeqCst);
            if kill_flag.load(Ordering::SeqCst) {
                return Ok(());
            }
            kill_process(pid, signal)
        }),
    );

    client.start().await.expect("client must start");
    let error = client.stop().await.expect_err("stop must fail");
    assert_eq!(error.to_string(), "RPC child did not exit after SIGKILL. Stderr: ");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let error = client.start().await.expect_err("start must be rejected");
    assert_eq!(error.to_string(), "Client already started or stopping");
    let error = client
        .send(RpcCommandBody::GetCommands)
        .await
        .expect_err("send must be rejected");
    assert_eq!(
        error.to_string(),
        "Previous RPC stop failed: RPC child did not exit after SIGKILL. Stderr: "
    );

    fail_kill.store(false, Ordering::SeqCst);
    client.stop().await.expect("retry must stop the child");
}
