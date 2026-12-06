use pi_coding_agent::core::footer_data_provider::{BranchChangeSubscription, FooterDataProvider};
use pi_js_compat::js_json;
use std::sync::{Arc, Mutex};

use pi_ai::request::CallbackError;
use pi_js_compat::abort::AbortReason;
use pi_js_compat::js_json::{JsString, JsValue, parse_lossless, stringify_lossless};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};

fn finish_group(child: std::process::Child) -> std::process::Output {
    let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
    let output = child.wait_with_output().unwrap();
    match rustix::process::kill_process_group(pid, rustix::process::Signal::KILL) {
        Ok(()) | Err(rustix::io::Errno::SRCH) => {}
        Err(error) => panic!("private group cleanup: {error}"),
    }
    output
}
#[test]
fn scheduled_branch_callback_throw_reaches_original_uncaught_authority_and_exit() {
    use std::os::unix::process::CommandExt;
    if let Ok(path) = std::env::var("PI_FOOTER_UNCAUGHT_PROBE") {
        pi_coding_agent::utils::uncaught::set_process_crash_handler(Some(Arc::new(move |payload| {
            let error = payload
                .downcast_ref::<pi_ai::request::CallbackError>()
                .expect("original callback error");
            let value = match error.thrown_value() {
                AbortReason::Error(error) => error.value(),
                _ => panic!("expected Error"),
            };
            std::fs::write(&path, stringify_lossless(&value)).unwrap();
        })));
        pi_coding_agent::utils::uncaught::install_uncaught_handler();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let cwd = std::env::var("PI_FOOTER_CHILD_CWD").unwrap();
                let provider = FooterDataProvider::new(cwd.as_str());
                provider.get_git_branch();
                let _subscription = provider.on_branch_change(|| {
                    Err(NativeNodeError::from_constructor(
                        NativeErrorClass::TypeError,
                        JsString::from("branch-") + JsString::from_utf16(vec![0xd800]),
                    )
                    .with_property("code", JsValue::String("EBRANCH".into()))
                    .into())
                });
                std::fs::write(format!("{cwd}/.git/HEAD"), "ref: refs/heads/next\n").unwrap();
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                std::process::exit(7);
            });
        return;
    }
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".git")).unwrap();
    let head = root.path().join(".git/HEAD");
    std::fs::write(&head, "ref: refs/heads/main\n").unwrap();
    let output_path = root.path().join("native.json");
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            concat!(
                module_path!(),
                "::scheduled_branch_callback_throw_reaches_original_uncaught_authority_and_exit"
            )
            .trim_start_matches("suite_interactive::"),
            "--nocapture",
        ])
        .env("PI_FOOTER_UNCAUGHT_PROBE", &output_path)
        .env("PI_FOOTER_CHILD_CWD", root.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let native = finish_group(child);
    assert_eq!(
        native.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert_eq!(
        parse_lossless(std::fs::read_to_string(output_path).unwrap()).unwrap(),
        js_json!({"name":"TypeError","message":JsString::from("branch-") + JsString::from_utf16(vec![0xd800]),"code":"EBRANCH"})
    );
}

#[tokio::test]
async fn git_discovery_continues_past_non_file_metadata_but_stops_at_missing_head() {
    let root = tempfile::tempdir().unwrap();
    let outer = root.path().join("repo");
    std::fs::create_dir_all(outer.join(".git")).unwrap();
    std::fs::write(outer.join(".git/HEAD"), "ref: refs/heads/parent\n").unwrap();
    let mut actual = Vec::new();
    let mut sockets = Vec::new();
    for kind in [
        "fifo",
        "socket",
        "invalid_file",
        "missing_head",
        "missing_worktree_head",
        "broken_link",
    ] {
        let dir = outer.join(kind);
        std::fs::create_dir(&dir).unwrap();
        let metadata = dir.join(".git");
        match kind {
            "fifo" => rustix::fs::mknodat(
                rustix::fs::CWD,
                &metadata,
                rustix::fs::FileType::Fifo,
                rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
                0,
            )
            .unwrap(),
            "socket" => sockets.push(std::os::unix::net::UnixListener::bind(&metadata).unwrap()),
            "invalid_file" => std::fs::write(&metadata, "not a worktree").unwrap(),
            "missing_head" => std::fs::create_dir(&metadata).unwrap(),
            "missing_worktree_head" => std::fs::write(&metadata, "gitdir: ../absent").unwrap(),
            "broken_link" => std::os::unix::fs::symlink("missing", &metadata).unwrap(),
            _ => unreachable!(),
        }
        let cwd = dir.to_str().unwrap();
        let provider = FooterDataProvider::new(cwd);
        actual.push(js_json!(provider.get_git_branch()));
        provider.dispose();
    }
    assert_eq!(
        actual,
        [
            js_json!("parent"),
            js_json!("parent"),
            js_json!("parent"),
            JsValue::Null,
            JsValue::Null,
            js_json!("parent")
        ]
    );
}

#[tokio::test]
async fn worktree_head_decodes_bom_and_malformed_utf8() {
    let root = tempfile::tempdir().unwrap();
    let checkout = root.path().join("checkout");
    let metadata = root.path().join("meta");
    std::fs::create_dir(&checkout).unwrap();
    std::fs::create_dir(&metadata).unwrap();
    std::fs::write(checkout.join(".git"), "\u{feff}gitdir:  ../meta\r\n").unwrap();
    let cwd = checkout.to_str().unwrap();
    for (head, label) in [
        (
            b"\xef\xbb\xbfref: refs/heads/topic/\xff\xc2\x85\r\n".as_slice(),
            "topic/�\u{85}",
        ),
        (b"ref: refs/heads/\n", ""),
        (b"deadbeef\r\n", "detached"),
    ] {
        std::fs::write(metadata.join("HEAD"), head).unwrap();
        let provider = FooterDataProvider::new(cwd);
        assert_eq!(js_json!(provider.get_git_branch()), js_json!(label));
        provider.dispose();
    }
}

#[tokio::test]
async fn synchronous_branch_callback_rejection_retains_its_original_error_and_stops_iteration() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().to_str().unwrap();
    let provider = FooterDataProvider::new(cwd);
    let trace = Arc::new(Mutex::new(Vec::<String>::new()));
    let first = trace.clone();
    let _first = provider.on_branch_change(move || -> Result<(), CallbackError> {
        first.lock().unwrap().push("throw".into());
        Err(NativeNodeError::from_constructor(
            NativeErrorClass::TypeError,
            pi_js_compat::js_json::JsString::from("branch-")
                + pi_js_compat::js_json::JsString::from_utf16(vec![0xd800]),
        )
        .with_property("code", JsValue::String("EBRANCH".into()))
        .into())
    });
    let second = trace.clone();
    let _second = provider.on_branch_change(move || {
        second.lock().unwrap().push("removed".into());
        Ok(())
    });
    let error = provider.set_cwd(format!("{cwd}/next")).unwrap_err();
    let error = match error.thrown_value() {
        AbortReason::Error(error) => error.value(),
        _ => panic!("expected original Error"),
    };
    provider.dispose();
    assert_eq!(*trace.lock().unwrap(), ["throw"]);
    assert_eq!(
        error,
        js_json!({"name":"TypeError","message":JsString::from("branch-") + JsString::from_utf16(vec![0xd800]),"code":"EBRANCH"})
    );
}

#[tokio::test]
async fn branch_callbacks_follow_live_set_removal_addition_and_disposal() {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().to_str().unwrap();
    for operation in ["live", "dispose"] {
        let provider = Arc::new(FooterDataProvider::new(cwd));
        let trace = Arc::new(Mutex::new(Vec::<String>::new()));
        let subscriptions = Arc::new(Mutex::new(Vec::<BranchChangeSubscription>::new()));
        let first = Arc::new(Mutex::new(None));
        let second = Arc::new(Mutex::new(None));
        let first_callback = first.clone();
        let second_callback = second.clone();
        let callback_provider = Arc::downgrade(&provider);
        let callback_trace = trace.clone();
        let retained = subscriptions.clone();
        *first.lock().unwrap() = Some(provider.on_branch_change(move || {
            let provider = callback_provider.upgrade().unwrap();
            if operation == "dispose" {
                callback_trace.lock().unwrap().push("dispose".into());
                provider.dispose();
            } else {
                callback_trace.lock().unwrap().push("first".into());
                drop(first_callback.lock().unwrap().take());
                drop(second_callback.lock().unwrap().take());
                let added_trace = callback_trace.clone();
                retained.lock().unwrap().push(provider.on_branch_change(move || {
                    added_trace.lock().unwrap().push("added".into());
                    Ok(())
                }));
            }
            Ok(())
        }));
        let second_trace = trace.clone();
        *second.lock().unwrap() = Some(provider.on_branch_change(move || {
            second_trace.lock().unwrap().push("removed".into());
            Ok(())
        }));
        provider.set_cwd(format!("{cwd}/next")).unwrap();
        if operation == "live" {
            provider.set_cwd(format!("{cwd}/again")).unwrap();
        }
        let actual = js_json!(*trace.lock().unwrap());
        provider.dispose();
        let expected = if operation == "live" {
            js_json!(["first", "added", "added"])
        } else {
            js_json!(["dispose"])
        };
        assert_eq!(actual, expected, "{operation}");
    }
}

use crate::shared_executable_script as executable_script;
use pi_coding_agent::core::footer_data_provider::{GitBranchRunner, SystemGitBranchRunner};

#[tokio::test]
async fn git_process_exit_decoding_and_default_output_limits() {
    const PROBE: &str = "PI_FOOTER_GIT_PROBE";
    if let Ok(path) = std::env::var(PROBE) {
        let cwd = std::env::var("PI_FOOTER_GIT_CWD").unwrap();
        let provider = FooterDataProvider::new(cwd.as_str());
        let sync = provider.get_git_branch();
        let branch = SystemGitBranchRunner
            .resolve_async(&JsString::from(cwd))
            .await
            .unwrap_or_else(|| "detached".into());
        provider.dispose();
        std::fs::write(path, stringify_lossless(&js_json!({"sync":sync,"async":branch}))).unwrap();
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("repo");
    let bin = root.path().join("bin");
    std::fs::create_dir_all(cwd.join(".git")).unwrap();
    std::fs::create_dir(&bin).unwrap();
    std::fs::write(cwd.join(".git/HEAD"), "ref: refs/heads/.invalid\n").unwrap();
    let watchdog_expired = root.path().join("stdout-limit-watchdog-expired");
    let script = r#"#!/usr/bin/python3
import os,signal,sys

def stdout_limit_watchdog(_signum, _frame):
    open(os.environ['PI_FOOTER_GIT_WATCHDOG'],'w').close()
    sys.exit(0)

case=os.environ['PI_FOOTER_GIT_CASE']
if sys.argv[1:] != ['--no-optional-locks','symbolic-ref','--quiet','--short','HEAD']: sys.exit(9)
if case=='small': os.write(1,b' \xe2\x80\x83branch\xc2\x85 \n')
elif case=='invalid': os.write(1,b' b\xed\xa0\x80\n')
elif case=='stdout_limit':
    # Overflow termination must win, not a successful exit after writing.
    signal.signal(signal.SIGALRM, stdout_limit_watchdog)
    signal.alarm(10)
    os.write(1,b'x'*1048577)
    signal.pause()
elif case=='stderr_limit': os.write(2,b'x'*1048577);os.write(1,b'valid\n')
elif case=='empty': pass
elif case=='failure': os.write(1,b'ignored');sys.exit(7)
"#;
    let git = bin.join("git");
    let mut actual = Vec::new();
    let mut expected = Vec::new();
    for case in [
        "small",
        "invalid",
        "stdout_limit",
        "stderr_limit",
        "empty",
        "failure",
        "missing",
    ] {
        if case == "missing" {
            std::fs::remove_file(&git).unwrap();
        } else {
            executable_script::write_executable_script(&git, script);
        }
        let output_path = root.path().join("native.json");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "footer_provider_boundaries::git_process_exit_decoding_and_default_output_limits",
                "--nocapture",
            ])
            .env(PROBE, &output_path)
            .env("PI_FOOTER_GIT_CWD", &cwd)
            .env("PI_FOOTER_GIT_CASE", case)
            .env("PI_FOOTER_GIT_WATCHDOG", &watchdog_expired)
            .env("PATH", &bin)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let native = parse_lossless(std::fs::read_to_string(output_path).unwrap()).unwrap();
        if case == "stdout_limit" {
            assert!(
                !watchdog_expired.try_exists().unwrap(),
                "overflow must terminate the writer before its watchdog"
            );
        }
        let (sync, asynchronous) = match case {
            "small" => ("branch\u{85}", "branch\u{85}"),
            "invalid" => ("b���", "b���"),
            "stderr_limit" => ("valid", "detached"),
            _ => ("detached", "detached"),
        };
        expected.push(js_json!({"case":case,"result":{"sync":sync,"async":asynchronous}}));
        actual.push(js_json!({"case":case,"result":native}));
    }
    assert_eq!(JsValue::Array(actual), JsValue::Array(expected));
}
