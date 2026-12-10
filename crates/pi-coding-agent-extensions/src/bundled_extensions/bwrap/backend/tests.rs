use super::*;

#[cfg(unix)]
fn shell_invocation(script: &str) -> BwrapInvocation {
    BwrapInvocation {
        argv: vec!["-c".into(), script.into()],
        command: "/bin/sh".into(),
        env: IndexMap::new(),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn execute_bwrap_reports_exit_and_forwards_both_streams() {
    let output = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = output.clone();
    for timeout in [None, Some(0.0), Some(5.0)] {
        output.lock().unwrap().clear();
        let recorded = recorded.clone();
        let result = execute_bwrap_command(
            shell_invocation("printf A; printf B >&2; exit 7"),
            BashExecOptions {
                on_data: Arc::new(move |bytes| {
                    recorded.lock().unwrap().extend_from_slice(bytes);
                    Ok(())
                }),
                signal: None,
                timeout,
                env: None,
                detach: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(result.exit_code, Some(7.0));
        assert_eq!(result.detached, None);
        let mut bytes = output.lock().unwrap().clone();
        bytes.sort_unstable();
        assert_eq!(bytes, b"AB");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn execute_bwrap_reports_timeout() {
    let error = execute_bwrap_command(
        shell_invocation("exec /bin/sleep 5"),
        BashExecOptions {
            on_data: Arc::new(|_| Ok(())),
            signal: None,
            timeout: Some(0.05),
            env: None,
            detach: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error, BashOperationError::new("timeout:0.05"));
}

#[cfg(unix)]
#[tokio::test]
async fn execute_bwrap_reports_abort_with_and_without_timeout() {
    for timeout in [None, Some(10.0)] {
        let controller = pi_js_compat::abort::AbortController::new();
        let signal = controller.signal();
        let error = execute_bwrap_command(
            shell_invocation("printf ready; exec /bin/sleep 5"),
            BashExecOptions {
                on_data: Arc::new(move |_| {
                    controller.abort(None);
                    Ok(())
                }),
                signal: Some(signal),
                timeout,
                env: None,
                detach: None,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error, BashOperationError::new("aborted"));
    }
}

#[test]
fn invocation_keeps_raw_cwd_command_and_environment_until_spawn() {
    let root = tempfile::tempdir().unwrap();
    let raw = JsString::from_utf16(vec![0xd800]);
    let cwd = JsString::from(root.path().to_str().unwrap()) + "/cwd-" + &raw;
    std::fs::create_dir(pi_js_compat::js_json::encode_node_utf8(&cwd)).unwrap();
    let value = JsString::from("path-") + &raw;
    let env = IndexMap::from([("PATH".into(), value.clone())]);
    let command = JsString::from("command-") + &raw;
    let invocation = build_bwrap_invocation(&BwrapInvocationOptions {
        bwrap_command: command.clone(),
        command: vec![command.clone()],
        cwd: cwd.clone(),
        env: Some(env),
        extra_read_only_paths: None,
        home_dir: None,
        profile: BwrapSandboxProfile(SandboxProfileName::WorkspaceWrite),
    })
    .unwrap();
    assert_eq!(invocation.command, command);
    assert_eq!(invocation.argv.last(), Some(&command));
    assert!(invocation.argv.contains(&cwd));
    assert_eq!(invocation.env.get("PATH"), Some(&value));
}

#[test]
fn resolves_profiles() {
    assert!(resolve_bwrap_sandbox_profile(SandboxProfileName::FullAccess).is_none());
    assert_eq!(
        resolve_bwrap_sandbox_profile(SandboxProfileName::ReadOnly),
        Some(BwrapSandboxProfile(SandboxProfileName::ReadOnly))
    );
}

#[test]
fn derives_parent_directories() {
    assert_eq!(derive_parent_directories(&"/a/b/c".into()), vec!["/a", "/a/b"]);
    assert_eq!(derive_parent_directories(&"/a".into()), Vec::<JsString>::new());
}

#[test]
fn builds_runner_environment_in_source_order() {
    let mut host = IndexMap::new();
    host.insert("LANG".into(), "C.UTF-8".into());
    host.insert("PATH".into(), "/bin".into());
    host.insert("TERM".into(), "xterm".into());
    host.insert("USER".into(), "tester".into());
    let env = create_bwrap_runner_environment(&host, Some(&"/py".into()));
    let keys: Vec<JsString> = env.keys().cloned().collect();
    assert_eq!(keys, vec!["LANG", "PATH", "PYTHONPATH", "TERM", "USER"]);
}

#[test]
fn parses_shebang_interpreter() {
    assert_eq!(
        parse_shebang_interpreter(&"#!/usr/bin/python3 -u\n".into()),
        Some(JsString::from("/usr/bin/python3"))
    );
    assert_eq!(
        parse_shebang_interpreter(&"#! /usr/bin/env python\n".into()),
        Some(JsString::from("/usr/bin/env"))
    );
    assert_eq!(parse_shebang_interpreter(&"#!/bin/sh".into()), Some("/bin/sh".into()));
    assert_eq!(parse_shebang_interpreter(&"no shebang".into()), None);
}

#[cfg(unix)]
#[test]
fn runner_starts_when_pyvenv_home_is_a_symlinked_runtime_alias() {
    // uv layout: venv/bin/python -> runtime-link/bin/python3.13, runtime-link -> runtime-real,
    // and pyvenv.cfg names runtime-link/bin as home.
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir().unwrap();
    let root_path = std::fs::canonicalize(root.path()).unwrap();
    let path = |relative: &str| root_path.join(relative);
    let text = |path: &std::path::Path| path.to_str().unwrap().to_owned();
    let write_executable = |path: &std::path::Path, content: &str| {
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    for directory in ["runtime-real/bin", "runtime-real/lib", "venv/bin", "work"] {
        std::fs::create_dir_all(path(directory)).unwrap();
    }
    std::fs::write(path("runtime-real/lib/marker"), "stdlib reachable").unwrap();
    symlink(path("runtime-real"), path("runtime-link")).unwrap();
    write_executable(
        &path("runtime-real/bin/python3.13"),
        &format!("#!/bin/sh\nexec /bin/cat {}\n", text(&path("runtime-link/lib/marker"))),
    );
    symlink(path("runtime-link/bin/python3.13"), path("venv/bin/python")).unwrap();
    std::fs::write(
        path("venv/pyvenv.cfg"),
        format!(
            "home = {}\ninclude-system-site-packages = false\n",
            text(&path("runtime-link/bin"))
        ),
    )
    .unwrap();
    write_executable(
        &path("venv/bin/runner"),
        &format!("#!{}\n", text(&path("venv/bin/python"))),
    );

    let wrapped = create_bwrap_runner_command(BwrapRunnerCommandOptions {
        bwrap_command: "bwrap".into(),
        cwd: text(&path("work")).into(),
        extra_read_only_paths: None,
        profile: BwrapSandboxProfile(SandboxProfileName::WorkspaceWrite),
        runner_args: Vec::new(),
        runner_command: text(&path("venv/bin/runner")).into(),
        runner_env: Some(IndexMap::from([("PATH".into(), "/usr/bin:/bin".into())])),
    })
    .unwrap();
    let output = std::process::Command::new(encode_node_utf8(&wrapped.command))
        .args(wrapped.args.iter().map(encode_node_utf8))
        .env_clear()
        .envs(
            wrapped
                .env
                .iter()
                .map(|(key, value)| (encode_node_utf8(key), encode_node_utf8(value))),
        )
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "stdlib reachable",
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
