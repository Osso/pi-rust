use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::Path;
use std::process::Command;

use pi_js_compat::abort::AbortReason;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_fs::decode_node_path;
use pi_js_compat::process_cwd::{chdir, cwd};

fn assert_child_passes(name: &str) {
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", name, "--nocapture"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

fn removed_cwd_record() -> JsValue {
    pi_js_compat::js_json!({
        "name": "Error",
        "message": "ENOENT: process.cwd failed with error no such file or directory, the current working directory was likely removed without changing the working directory, uv_cwd",
        "errno": -2,
        "code": "ENOENT",
        "syscall": "uv_cwd"
    })
}

fn enter(path: &Path) {
    chdir(&decode_node_path(path.as_os_str())).unwrap();
}

#[test]
fn process_cwd_reads_os_and_keeps_chdir_error_fields() {
    assert_child_passes("process_cwd::primitive_cwd_child");
}

#[test]
#[ignore = "cwd mutation runs only in a child process"]
fn primitive_cwd_child() {
    let original = std::env::current_dir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let initial = root.join("initial");
    fs::create_dir(&initial).unwrap();
    fs::write(root.join("file"), "regular file").unwrap();
    enter(&initial);
    let old = initial.to_str().unwrap();
    assert_eq!(cwd().unwrap(), old);
    assert_eq!(std::env::current_dir().unwrap(), initial);

    for (dest, code, errno, description) in [
        ("missing", "ENOENT", -2, "no such file or directory"),
        ("../file", "ENOTDIR", -20, "not a directory"),
        ("", "ENOENT", -2, "no such file or directory"),
    ] {
        let error = chdir(&dest.into()).unwrap_err();
        assert_eq!(
            error.value(),
            pi_js_compat::js_json!({
                "name": "Error",
                "message": format!("{code}: {description}, chdir '{old}' -> '{dest}'"),
                "errno": errno, "code": code, "syscall": "chdir", "path": old, "dest": dest
            })
        );
        assert_eq!(cwd().unwrap(), old);
        assert_eq!(std::env::current_dir().unwrap(), initial);
    }

    chdir(&".\0ignored".into()).unwrap();
    assert_eq!(cwd().unwrap(), old);
    let replacement = root.join("\u{fffd}");
    fs::create_dir(&replacement).unwrap();
    chdir(&(JsString::from("../") + JsString::from_utf16(vec![0xd800]))).unwrap();
    assert_eq!(cwd().unwrap(), replacement.to_str().unwrap());

    let invalid = root.join(std::ffi::OsString::from_vec(b"bad-\xff".to_vec()));
    let valid = root.join("valid");
    fs::create_dir(&valid).unwrap();
    enter(&valid);
    fs::rename(&valid, &invalid).unwrap();
    assert_eq!(cwd().unwrap(), format!("{}/bad-\u{fffd}", root.display()));

    enter(&initial);
    assert_eq!(cwd().unwrap(), old);
    fs::remove_dir(&initial).unwrap();
    assert_eq!(cwd().unwrap_err().value(), removed_cwd_record());
    assert_eq!(cwd().unwrap_err().value(), removed_cwd_record());
    enter(&original);
    assert_eq!(std::env::current_dir().unwrap(), original);
}

#[test]
fn process_cwd_errors_survive_consumers_and_absolute_architect_paths_work() {
    assert_child_passes("process_cwd::consumer_cwd_child");
}

#[test]
#[ignore = "cwd mutation runs only in a child process"]
fn consumer_cwd_child() {
    use pi_coding_agent::architect::project_spec::read_project_spec;
    use pi_coding_agent::core::settings_manager::{FileSettingsStorage, SettingsManager};

    let original = std::env::current_dir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(project.join("docs/specs")).unwrap();
    fs::write(project.join("docs/specs/README.md"), "owned project spec").unwrap();
    let removed = temp.path().join("removed");
    fs::create_dir(&removed).unwrap();
    enter(&removed);
    fs::remove_dir(&removed).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    assert_eq!(
        runtime
            .block_on(read_project_spec(project.to_str().unwrap(), "README.md"))
            .unwrap(),
        "owned project spec"
    );
    let executable_error =
        *pi_coding_agent::utils::executable::is_executable_available(&"cwd-probe-command".into(), &Default::default())
            .unwrap_err();
    let errors: [pi_ai::request::CallbackError; 8] = [
        runtime
            .block_on(read_project_spec("relative", "README.md"))
            .unwrap_err()
            .into(),
        runtime
            .block_on(pi_coding_agent::core::sdk::create_agent_session(Default::default()))
            .err()
            .expect("SDK must reject deleted cwd"),
        FileSettingsStorage::new(&"/project".into(), &"/agent".into())
            .unwrap_err()
            .into(),
        runtime
            .block_on(pi_coding_agent::cli::startup_ui::load_startup_themes(
                &SettingsManager::in_memory(Default::default(), Default::default()),
            ))
            .unwrap_err(),
        runtime
            .block_on(pi_coding_agent::bundled_extensions::bwrap::worker::run_operation_json(
                "exists",
                &pi_js_compat::js_json!({}),
            ))
            .unwrap_err(),
        pi_ai::request::CallbackError::from_error(executable_error.message.clone(), executable_error),
        runtime
            .block_on(pi_coding_agent::core::self_restart::spawn_self_restart(
                &pi_coding_agent::core::self_restart::SelfRestartRequest {
                    session_file: "/session.jsonl".into(),
                    prompt: None,
                    old_pid: None,
                    interrupted_run: None,
                },
                &pi_coding_agent::core::self_restart::SelfRestartDependencies {
                    manager_environment: Some(std::sync::Arc::new(
                        pi_coding_agent::core::self_restart::RestartEnvironment::new,
                    )),
                    ..Default::default()
                },
            ))
            .unwrap_err(),
        pi_coding_agent::core::session_manager::SessionManager::in_memory(None, None)
            .err()
            .expect("SessionManager must reject deleted cwd")
            .into(),
    ];
    for error in errors {
        let AbortReason::Error(native) = error.thrown_value() else {
            panic!("expected native Error, got {error:?}");
        };
        assert_eq!(native.value(), removed_cwd_record());
    }
    enter(&original);
}
