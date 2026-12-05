use super::{dependencies, request};
use pi_ai::request::CallbackError;
use pi_coding_agent::core::self_restart::{
    ENV_SELF_RESTART_OLD_PID, ENV_SELF_RESTART_PROMPT, ENV_SELF_RESTART_REQUEST, ENV_SELF_RESTART_SESSION,
    RestartChildProcess, RestartEnvironment, SelfRestartDependencies, SelfRestartRequest, capture_process_executable,
    restart_current_process, spawn_self_restart,
};
use pi_coding_agent::utils::uncaught::{install_uncaught_handler, set_process_crash_handler};
use pi_js_compat::abort::AbortReason;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

fn native_error(error: CallbackError) -> NativeNodeError {
    let AbortReason::Error(error) = error.thrown_value() else {
        panic!("expected native Error: {error:?}");
    };
    error
}

fn assert_error(error: CallbackError, class: NativeErrorClass, fields: Value, string: &str) {
    let error = native_error(error);
    assert_eq!(error.constructor_class(), class);
    assert_eq!(error.value().to_serde().unwrap(), fields);
    assert_eq!(error.string_value(), string);
}

fn assert_type_error(error: CallbackError, message: &str) {
    assert_error(
        error,
        NativeErrorClass::TypeError,
        json!({"name":"TypeError","code":"ERR_INVALID_ARG_VALUE","message":message}),
        &format!("TypeError [ERR_INVALID_ARG_VALUE]: {message}"),
    );
}

#[tokio::test]
async fn real_restart_backends_report_nul_arguments_and_environment() {
    let exec = SelfRestartDependencies::default().execve.unwrap();
    let executable = JsString::from(std::env::current_exe().unwrap().to_str().unwrap());
    let error = exec(&executable, &["pi".into(), "a\0b".into()], &RestartEnvironment::new()).unwrap_err();
    assert_type_error(
        error,
        "The argument 'args[1]' must be a string without null bytes. Received 'a\\x00b'",
    );
    let error = exec(
        &executable,
        &["pi".into()],
        &RestartEnvironment::from([("BAD".into(), "a\0b".into())]),
    )
    .unwrap_err();
    assert_type_error(
        error,
        "The argument 'env' must be an object with string keys and values without null bytes. Received { BAD: 'a\\x00b' }",
    );
    let deps = SelfRestartDependencies {
        argv: Some(vec!["pi".into(), "a\0b".into()]),
        exec_argv: None,
        ..dependencies()
    };
    let error = spawn_self_restart(&request(), &deps).await.unwrap_err();
    assert_type_error(
        error,
        "The argument 'args[0]' must be a string without null bytes. Received 'a\\x00b'",
    );
    let deps = SelfRestartDependencies {
        argv: Some(vec!["pi".into()]),
        ..deps
    };
    let req = SelfRestartRequest {
        prompt: Some("a\0b".into()),
        ..request()
    };
    let error = spawn_self_restart(&req, &deps).await.unwrap_err();
    assert_type_error(
        error,
        "The property 'options.env['PI_SELF_RESTART_PROMPT']' must be a string without null bytes. Received 'a\\x00b'",
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn real_restart_backends_report_distinct_oversized_argv_errors() {
    // Linux limits one argv element to 32 memory pages (128 KiB on 4 KiB pages).
    let oversized = "X".repeat(4 * 1024 * 1024);
    let deps = SelfRestartDependencies {
        argv: Some(vec!["pi".into(), oversized.into()]),
        exec_argv: None,
        ..dependencies()
    };
    let executable = std::env::current_exe().unwrap();
    let message = format!(", Argument list too long '{}'", executable.display());
    let error = restart_current_process(request(), &deps).await.unwrap_err();
    assert_error(
        error,
        NativeErrorClass::Error,
        json!({"name":"Error","code":"","errno":7,"syscall":"execve","path":executable,"message":message}),
        &format!("Error: {message}"),
    );
    let error = spawn_self_restart(&request(), &deps).await.unwrap_err();
    assert_error(
        error,
        NativeErrorClass::Error,
        json!({"name":"Error","code":"E2BIG","errno":-7,"syscall":"spawn","message":"spawn E2BIG"}),
        "Error: spawn E2BIG",
    );
}

const EXIT_VALUE: &str = "PI_RESTART_TEST_EXIT_VALUE";
const EXIT_PROBE: &str = "process::os_boundary::default_exit_probe";

#[test]
fn default_exit_probe() {
    let Ok(input) = std::env::var(EXIT_VALUE) else { return };
    let code = input.parse::<f64>().unwrap();
    let deps = SelfRestartDependencies {
        execve: None,
        spawn_self_restart: Some(Arc::new(move |_, _| Box::pin(async move { Ok(code) }))),
        ..dependencies()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = native_error(runtime.block_on(restart_current_process(request(), &deps)).unwrap_err());
    let report = json!({"class":error.constructor_class().name(),"value":error.value().to_serde().unwrap(),"string":error.string_value().to_utf8().unwrap()});
    println!("EXIT_ERROR={report}");
}

fn launch_probe(executable: &Path, test: &str) -> Command {
    let mut child = Command::new(executable);
    child
        .args(["--exact", test, "--nocapture"])
        .env_remove(ENV_SELF_RESTART_REQUEST)
        .stdin(Stdio::null());
    child
}

#[test]
fn default_exit_checks_integer_bounds_and_converts_to_int32() {
    let executable = std::env::current_exe().unwrap();
    for (input, expected) in [
        ("-0", 0),
        ("-1", 255),
        ("4294967300", 4),
        ("-4294967293", 3),
        ("9007199254740991", 255),
    ] {
        let output = launch_probe(&executable, EXIT_PROBE)
            .env(EXIT_VALUE, input)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(expected), "{input}: {output:?}");
        assert!(!String::from_utf8_lossy(&output.stdout).contains("EXIT_ERROR="));
    }
    for (input, constraint, received) in [
        ("2.5", "an integer", "2.5"),
        ("NaN", "an integer", "NaN"),
        ("inf", "an integer", "Infinity"),
        ("-inf", "an integer", "-Infinity"),
        (
            "9007199254740992",
            ">= -9007199254740991 && <= 9007199254740991",
            "9_007_199_254_740_992",
        ),
        (
            "-9007199254740992",
            ">= -9007199254740991 && <= 9007199254740991",
            "-9_007_199_254_740_992",
        ),
    ] {
        let output = launch_probe(&executable, EXIT_PROBE)
            .env(EXIT_VALUE, input)
            .output()
            .unwrap();
        assert!(output.status.success(), "{input}: {output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let report = stdout
            .lines()
            .find_map(|line| line.strip_prefix("EXIT_ERROR="))
            .unwrap();
        let actual: Value = serde_json::from_str(report).unwrap();
        let message = format!("The value of \"code\" is out of range. It must be {constraint}. Received {received}");
        assert_eq!(
            actual,
            json!({"class":"RangeError","value":{"name":"RangeError","code":"ERR_OUT_OF_RANGE","message":message},"string":format!("RangeError [ERR_OUT_OF_RANGE]: {message}")})
        );
    }
}

const SPAWN_ROOT: &str = "PI_RESTART_TEST_SPAWN_ROOT";
const SPAWN_PROBE: &str = "process::os_boundary::default_spawn_probe";

#[test]
fn default_spawn_probe() {
    let Some(root) = std::env::var_os(SPAWN_ROOT) else {
        return;
    };
    let root = Path::new(&root);
    if std::env::var(ENV_SELF_RESTART_REQUEST).as_deref() == Ok("1") {
        let path = std::env::var(ENV_SELF_RESTART_SESSION).unwrap();
        let report = json!({
            "pid": std::process::id(),
            "oldPid": std::env::var(ENV_SELF_RESTART_OLD_PID).unwrap(),
            "cwd": std::env::current_dir().unwrap(),
            "session": path,
            "content": fs::read_to_string(&path).unwrap(),
            "prompt": std::env::var(ENV_SELF_RESTART_PROMPT).unwrap(),
            "kept": std::env::var("PI_RESTART_KEEP_ME").unwrap(),
            "deleted": std::env::var_os("PI_RESTART_REMOVE_ME").is_none()
        });
        eprintln!("replacement stderr");
        println!("replacement stdout");
        fs::write(root.join("result.json"), report.to_string()).unwrap();
        return;
    }
    capture_process_executable();
    assert_eq!(std::env::var("PI_RESTART_REMOVE_ME").unwrap(), "remove");
    pi_js_compat::process_env::remove("PI_RESTART_REMOVE_ME");
    let session = root.join("session.jsonl");
    assert!(!session.exists(), "replacement did not receive the restart marker");
    fs::write(&session, "saved session").unwrap();
    let req = SelfRestartRequest {
        session_file: session.to_str().unwrap().into(),
        old_pid: None,
        ..request()
    };
    let deps = SelfRestartDependencies {
        manager_environment: Some(Arc::new(RestartEnvironment::new)),
        ..Default::default()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert_eq!(runtime.block_on(spawn_self_restart(&req, &deps)).unwrap(), 0.0);
}

#[test]
fn default_spawn_retains_cwd_session_environment_but_uses_new_pid() {
    let root = tempfile::tempdir().unwrap();
    let child = launch_probe(&std::env::current_exe().unwrap(), SPAWN_PROBE)
        .current_dir(root.path())
        .env(SPAWN_ROOT, root.path())
        .env("PI_RESTART_KEEP_ME", "keep")
        .env("PI_RESTART_REMOVE_ME", "remove")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let parent_pid = child.id();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("replacement stdout"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("replacement stderr"));
    let mut actual: Value = serde_json::from_slice(&fs::read(root.path().join("result.json")).unwrap()).unwrap();
    let pid = actual.as_object_mut().unwrap().remove("pid").unwrap();
    assert_ne!(pid, json!(parent_pid));
    assert_eq!(
        actual,
        json!({"oldPid":parent_pid.to_string(),"cwd":root.path(),"session":root.path().join("session.jsonl"),"content":"saved session","prompt":"Restarted","kept":"keep","deleted":true})
    );
}

const ERROR_ROOT: &str = "PI_RESTART_TEST_ERROR_ROOT";
const ERROR_MODE: &str = "PI_RESTART_TEST_ERROR_MODE";
const ERROR_PROBE: &str = "process::os_boundary::uncaught_child_probe";

#[test]
fn uncaught_child_probe() {
    let Some(root) = std::env::var_os(ERROR_ROOT) else {
        return;
    };
    // A replacement must never reenter the failing parent scenario.
    assert_ne!(std::env::var(ENV_SELF_RESTART_REQUEST).as_deref(), Ok("1"));
    let root = std::path::PathBuf::from(root);
    let report = root.join("error.json");
    install_uncaught_handler();
    set_process_crash_handler(Some(Arc::new(move |payload| {
        let error = native_error(payload.downcast_ref::<CallbackError>().unwrap().clone());
        fs::write(&report,json!({"class":error.constructor_class().name(),"value":error.value().to_serde().unwrap(),"string":error.string_value().to_utf8().unwrap()}).to_string()).unwrap();
    })));
    capture_process_executable();
    let mode = std::env::var(ERROR_MODE).unwrap();
    let mut deps = SelfRestartDependencies {
        wait_for_exit: Some(false),
        manager_environment: Some(Arc::new(RestartEnvironment::new)),
        ..Default::default()
    };
    if mode != "default" {
        let error = if mode == "native" {
            NativeNodeError::from_constructor(NativeErrorClass::RangeError, "bad child")
                .with_property("code", JsValue::String("E_CHILD".into()))
                .into()
        } else {
            CallbackError::from_rejection(AbortReason::Value(JsValue::from(
                json!({"reason":"bad child","count":2}),
            )))
        };
        deps.spawn = Some(Arc::new(move |_, _, _| {
            let error = error.clone();
            Ok(RestartChildProcess {
                unref: None,
                exit: Box::pin(async move { Err(error) }),
            })
        }));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        use std::os::unix::fs::PermissionsExt;
        let cwd = std::env::current_dir().unwrap();
        if mode == "default" {
            // Deny search on the private cwd so the replacement's chdir fails.
            fs::set_permissions(&cwd, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let result = spawn_self_restart(&request(), &deps).await;
        if mode == "default" {
            fs::set_permissions(&cwd, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let code = result.unwrap();
        fs::write(root.join("returned.txt"), code.to_string()).unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    });
}

fn run_uncaught_probe(executable: &Path, root: &Path, mode: &str) -> Value {
    let cwd = root.join("cwd");
    fs::create_dir_all(&cwd).unwrap();
    let output = launch_probe(executable, ERROR_PROBE)
        .current_dir(&cwd)
        .env(ERROR_ROOT, root)
        .env(ERROR_MODE, mode)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(fs::read_to_string(root.join("returned.txt")).unwrap(), "0");
    let actual: Value = serde_json::from_slice(&fs::read(root.join("error.json")).unwrap()).unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains(actual["string"].as_str().unwrap()));
    actual
}

#[test]
fn unobserved_native_and_raw_child_errors_exit_uncaught() {
    let executable = std::env::current_exe().unwrap();
    let native_root = tempfile::tempdir().unwrap();
    let actual = run_uncaught_probe(&executable, native_root.path(), "native");
    assert_eq!(
        actual,
        json!({"class":"RangeError","value":{"name":"RangeError","message":"bad child","code":"E_CHILD"},"string":"RangeError: bad child"})
    );
    let raw_root = tempfile::tempdir().unwrap();
    let actual = run_uncaught_probe(&executable, raw_root.path(), "raw");
    let message = "Unhandled error. ({ reason: 'bad child', count: 2 })";
    assert_eq!(
        actual,
        json!({"class":"Error","value":{"name":"Error","code":"ERR_UNHANDLED_ERROR","message":message,"context":{"reason":"bad child","count":2}},"string":format!("Error [ERR_UNHANDLED_ERROR]: {message}")})
    );
}

#[test]
fn default_no_wait_spawn_failure_exits_uncaught_after_zero_return() {
    let executable = std::env::current_exe().unwrap();
    let root = tempfile::tempdir().unwrap();
    let actual = run_uncaught_probe(&executable, root.path(), "default");
    let syscall = format!("spawn {}", executable.display());
    let message = format!("{syscall} EACCES");
    assert_eq!(
        actual,
        json!({"class":"Error","value":{"name":"Error","code":"EACCES","errno":-13,"syscall":syscall,"path":executable,"spawnargs":["--exact",ERROR_PROBE,"--nocapture"],"message":message},"string":format!("Error: {message}")})
    );
}
