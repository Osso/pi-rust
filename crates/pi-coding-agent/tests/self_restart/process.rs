use pi_ai::request::CallbackError;
use pi_coding_agent::core::self_restart::{
    ENV_SELF_RESTART_INTERRUPTED_RUN, ENV_SELF_RESTART_OLD_PID, ENV_SELF_RESTART_PROMPT, ENV_SELF_RESTART_REQUEST,
    ENV_SELF_RESTART_SESSION, RestartChildProcess, RestartEnvironment, SelfRestartDependencies, SelfRestartRequest,
    build_self_restart_env, capture_process_executable, restart_current_process, spawn_self_restart,
};
use pi_js_compat::abort::AbortReason;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[path = "os_boundary.rs"]
mod os_boundary;
#[cfg(target_os = "linux")]
#[path = "stdio.rs"]
mod stdio;

fn request() -> SelfRestartRequest {
    SelfRestartRequest {
        session_file: "/tmp/test-session.jsonl".into(),
        prompt: Some("Restarted".into()),
        old_pid: Some(42),
        interrupted_run: Some(true),
    }
}

fn dependencies() -> SelfRestartDependencies {
    capture_process_executable();
    SelfRestartDependencies {
        argv: Some(vec!["ignored".into(), "script".into(), "argument".into()]),
        argv0: Some("pi".into()),
        exec_argv: Some(vec!["--import".into(), "loader".into()]),
        manager_environment: Some(Arc::new(RestartEnvironment::new)),
        ..Default::default()
    }
}

fn rejection_examples() -> [CallbackError; 2] {
    let raw = JsString::from_utf16(vec![0xd800, 0, 0xdc00]);
    let native = NativeNodeError::from_constructor(NativeErrorClass::RangeError, raw.clone())
        .with_property("code", JsValue::String("E_RESTART".into()))
        .with_property("detail", JsValue::Number(17.0));
    let native = CallbackError::from(native).with_original(Arc::new(std::io::Error::other("native cause")));
    [
        native,
        CallbackError::from_rejection(AbortReason::Value(JsValue::String(raw))),
    ]
}

#[tokio::test]
async fn restart_exec_replaces_pid_and_handles_return_and_rejections() {
    let [native, raw] = rejection_examples();
    for failure in [None, Some(native), Some(raw)] {
        let expected = failure.clone();
        let deps = SelfRestartDependencies {
            execve: Some(Arc::new(move |file, args, env| {
                assert_eq!(
                    file,
                    &JsString::from(std::env::current_exe().unwrap().to_str().unwrap())
                );
                assert_eq!(
                    args,
                    ["pi", "--import", "loader", "script", "argument"].map(JsString::from)
                );
                assert_eq!(env[ENV_SELF_RESTART_OLD_PID], std::process::id().to_string());
                assert_eq!(env[ENV_SELF_RESTART_SESSION], "/tmp/test-session.jsonl");
                match &failure {
                    Some(error) => Err(error.clone()),
                    None => Ok(()),
                }
            })),
            ..dependencies()
        };
        let error = restart_current_process(request(), &deps).await.unwrap_err();
        assert_eq!(
            error,
            expected.unwrap_or_else(|| CallbackError::new("execve returned after replacing the process image"))
        );
    }
}

#[tokio::test]
async fn restart_spawn_only_forwards_no_wait_and_preserves_the_exit_code() {
    for code in [
        7.0_f64,
        1.25,
        -0.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        4_294_967_300.0,
    ] {
        let observed_code = Arc::new(Mutex::new(None));
        let observed = Arc::clone(&observed_code);
        let deps = SelfRestartDependencies {
            execve: None,
            wait_for_exit: Some(true),
            spawn: Some(Arc::new(|_, _, _| panic!("unexpected direct spawn callback"))),
            spawn_self_restart: Some(Arc::new(move |req, forwarded| {
                assert_eq!(
                    req,
                    SelfRestartRequest {
                        old_pid: Some(std::process::id()),
                        ..request()
                    }
                );
                assert_eq!(forwarded.wait_for_exit, Some(false));
                assert!(forwarded.argv.is_none());
                assert!(forwarded.argv0.is_none());
                assert!(forwarded.exec_argv.is_none());
                assert!(forwarded.manager_environment.is_none());
                assert!(forwarded.exit.is_none());
                assert!(forwarded.spawn.is_none());
                assert!(forwarded.spawn_self_restart.is_none());
                Box::pin(async move { Ok(code) })
            })),
            exit: Some(Arc::new(move |code| {
                *observed.lock().unwrap() = Some(code.to_bits());
                Ok(())
            })),
            ..dependencies()
        };
        let error = restart_current_process(request(), &deps).await.unwrap_err();
        assert_eq!(
            error,
            CallbackError::new("process.exit returned after spawning restart process")
        );
        assert_eq!(*observed_code.lock().unwrap(), Some(code.to_bits()));
    }
}

#[tokio::test]
async fn restart_spawn_and_exit_callbacks_preserve_rejections() {
    for rejection in rejection_examples() {
        let failure = rejection.clone();
        let deps = SelfRestartDependencies {
            execve: None,
            spawn_self_restart: Some(Arc::new(move |_, _| {
                let failure = failure.clone();
                Box::pin(async move { Err(failure) })
            })),
            exit: Some(Arc::new(|_| panic!("exit after spawn rejection"))),
            ..dependencies()
        };
        assert_eq!(restart_current_process(request(), &deps).await.unwrap_err(), rejection);
        let failure = rejection.clone();
        let deps = SelfRestartDependencies {
            spawn_self_restart: Some(Arc::new(|_, _| Box::pin(async { Ok(23.0) }))),
            exit: Some(Arc::new(move |code| {
                assert_eq!(code, 23.0);
                Err(failure.clone())
            })),
            ..deps
        };
        assert_eq!(restart_current_process(request(), &deps).await.unwrap_err(), rejection);
    }
}

#[tokio::test]
async fn restart_exec_and_spawn_preserve_utf16_before_os_projection() {
    let raw = JsString::from_utf16(vec![0x78, 0xd800, 0, 0xdc00]);
    let req = SelfRestartRequest {
        session_file: raw.clone(),
        prompt: Some(raw.clone()),
        ..request()
    };
    let exec_raw = raw.clone();
    let spawn_raw = raw.clone();
    let manager_raw = raw.clone();
    let deps = SelfRestartDependencies {
        argv: Some(vec!["ignored".into(), raw.clone()]),
        argv0: Some(raw.clone()),
        exec_argv: Some(vec![raw.clone()]),
        manager_environment: Some(Arc::new(move || {
            RestartEnvironment::from([(manager_raw.clone(), manager_raw.clone())])
        })),
        execve: Some(Arc::new(move |_, args, env| {
            assert_eq!(args, vec![exec_raw.clone(); 3]);
            assert_eq!(env[ENV_SELF_RESTART_SESSION], exec_raw);
            assert_eq!(env[ENV_SELF_RESTART_PROMPT], exec_raw);
            assert_eq!(env[&exec_raw], exec_raw);
            Err(CallbackError::from_rejection(AbortReason::Value(JsValue::String(
                exec_raw.clone(),
            ))))
        })),
        spawn: Some(Arc::new(move |_, args, options| {
            assert_eq!(args, vec![spawn_raw.clone(); 2]);
            assert_eq!(options.env[ENV_SELF_RESTART_SESSION], spawn_raw);
            assert_eq!(options.env[ENV_SELF_RESTART_PROMPT], spawn_raw);
            assert_eq!(options.env[&spawn_raw], spawn_raw);
            Err(CallbackError::from_rejection(AbortReason::Value(JsValue::String(
                spawn_raw.clone(),
            ))))
        })),
        ..dependencies()
    };
    let expected = AbortReason::Value(JsValue::String(raw));
    assert_eq!(
        restart_current_process(req.clone(), &deps)
            .await
            .unwrap_err()
            .thrown_value(),
        expected
    );
    assert_eq!(
        spawn_self_restart(&req, &deps).await.unwrap_err().thrown_value(),
        expected
    );
}

#[test]
fn restart_environment_keeps_overwrite_positions_and_orders_numeric_keys() {
    let base = RestartEnvironment::from([
        ("Z".into(), "old".into()),
        (ENV_SELF_RESTART_PROMPT.into(), "stale".into()),
        ("10".into(), "ten".into()),
        ("2".into(), "two".into()),
        ("01".into(), "leading zero".into()),
        ("PATH".into(), "/launch".into()),
    ]);
    let manager = RestartEnvironment::from([
        ("1".into(), "one".into()),
        ("Z".into(), "new".into()),
        ("PATH".into(), "/manager".into()),
        ("A".into(), "added".into()),
    ]);
    let actual = build_self_restart_env(&request(), &base, &manager, 99);
    let entries: Vec<_> = actual.into_iter().collect();
    let expected = [
        ("1", "one"),
        ("2", "two"),
        ("10", "ten"),
        ("Z", "new"),
        (ENV_SELF_RESTART_PROMPT, "Restarted"),
        ("01", "leading zero"),
        ("PATH", "/launch"),
        ("A", "added"),
        (ENV_SELF_RESTART_REQUEST, "1"),
        (ENV_SELF_RESTART_SESSION, "/tmp/test-session.jsonl"),
        (ENV_SELF_RESTART_OLD_PID, "42"),
        (ENV_SELF_RESTART_INTERRUPTED_RUN, "1"),
    ]
    .map(|(key, value)| (JsString::from(key), JsString::from(value)));
    assert_eq!(entries, expected);
}

#[tokio::test]
async fn spawn_child_waits_for_exit_and_preserves_number_bits() {
    let cwd = pi_js_compat::process_cwd::cwd().unwrap();
    for code in [
        None,
        Some(7.5_f64),
        Some(-0.0),
        Some(f64::INFINITY),
        Some(f64::NEG_INFINITY),
        Some(f64::NAN),
        Some(4_294_967_300.0),
    ] {
        let cwd = cwd.clone();
        let deps = SelfRestartDependencies {
            spawn: Some(Arc::new(move |file, args, options| {
                assert_eq!(
                    file,
                    &JsString::from(std::env::current_exe().unwrap().to_str().unwrap())
                );
                assert_eq!(args, ["--import", "loader", "script", "argument"].map(JsString::from));
                assert_eq!(options.cwd, cwd);
                assert_eq!(options.stdio, "inherit");
                assert_eq!(options.env[ENV_SELF_RESTART_OLD_PID], "42");
                Ok(RestartChildProcess {
                    unref: Some(Arc::new(|| panic!("waited child must not unref"))),
                    exit: Box::pin(async move { Ok(code) }),
                })
            })),
            ..dependencies()
        };
        let returned = spawn_self_restart(&request(), &deps).await.unwrap();
        assert_eq!(returned.to_bits(), code.unwrap_or(0.0).to_bits());
    }
}

#[tokio::test]
async fn spawn_child_no_wait_calls_optional_unref_and_returns_zero() {
    for has_unref in [true, false] {
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        let deps = SelfRestartDependencies {
            wait_for_exit: Some(false),
            spawn: Some(Arc::new(move |_, _, _| {
                let observed = Arc::clone(&observed);
                let unref: pi_coding_agent::core::self_restart::RestartUnref = Arc::new(move || {
                    observed.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                });
                Ok(RestartChildProcess {
                    unref: has_unref.then_some(unref),
                    exit: Box::pin(std::future::pending()),
                })
            })),
            ..dependencies()
        };
        assert_eq!(spawn_self_restart(&request(), &deps).await.unwrap(), 0.0);
        assert_eq!(calls.load(Ordering::SeqCst), usize::from(has_unref));
    }
}

#[tokio::test]
async fn spawn_child_preserves_spawn_unref_and_wait_errors() {
    for rejection in rejection_examples() {
        let failure = rejection.clone();
        let deps = SelfRestartDependencies {
            spawn: Some(Arc::new(move |_, _, _| Err(failure.clone()))),
            ..dependencies()
        };
        assert_eq!(spawn_self_restart(&request(), &deps).await.unwrap_err(), rejection);
        let failure = rejection.clone();
        let deps = SelfRestartDependencies {
            spawn: Some(Arc::new(move |_, _, _| {
                let failure = failure.clone();
                Ok(RestartChildProcess {
                    unref: None,
                    exit: Box::pin(async move { Err(failure) }),
                })
            })),
            ..deps
        };
        assert_eq!(spawn_self_restart(&request(), &deps).await.unwrap_err(), rejection);
        let failure = rejection.clone();
        let deps = SelfRestartDependencies {
            wait_for_exit: Some(false),
            spawn: Some(Arc::new(move |_, _, _| {
                let failure = failure.clone();
                Ok(RestartChildProcess {
                    unref: Some(Arc::new(move || Err(failure.clone()))),
                    exit: Box::pin(std::future::pending()),
                })
            })),
            ..deps
        };
        assert_eq!(spawn_self_restart(&request(), &deps).await.unwrap_err(), rejection);
    }
}
