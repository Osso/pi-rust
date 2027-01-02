//! Frozen bwrap registration/status behavior without real sandboxes.
use crate::shared_bundled as bundled;
use crate::shared_extensions as support;
use pi_coding_agent::bundled_extensions::bwrap::{
    backend::create_sandboxed_bash_operations,
    index::{BwrapExtensionOptions, install_bwrap_extension},
};
use pi_coding_agent::core::{
    extensions::{create_extension_runtime, types::NotifyType},
    settings_manager::Settings,
    system_prompt::BuildSystemPromptOptions,
    tools::bash::BashExecOptions,
};
use pi_js_compat::js_json::JsString;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn status_command_reports_unavailable_sandbox_but_not_full_access() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing-bwrap").display().to_string();
    for (profile, expected_type, mode) in [
        (
            "read-only",
            NotifyType::Error,
            format!(
                "read-only: bubblewrap is required for sandbox profile but is unavailable: spawnSync {missing} ENOENT; tools blocked"
            ),
        ),
        ("full-access", NotifyType::Info, "unsandboxed/full-access".to_owned()),
    ] {
        let runtime = create_extension_runtime();
        let command = missing.clone();
        let extension = support::extension(&runtime, "/repo", "<bwrap-test>", move |api| {
            install_bwrap_extension(
                api,
                BwrapExtensionOptions {
                    bwrap_command: Some(command.into()),
                },
            )
            .unwrap()
        })
        .await;
        let mut options = bundled::HarnessOptions::new("/repo");
        options.settings =
            Some(serde_json::from_value::<Settings>(serde_json::json!({"sandboxProfile":profile})).unwrap());
        let handler = extension.read().commands["bwrap"].handler.clone();
        let harness = bundled::Harness::new(vec![extension], runtime, options).await;
        handler("".into(), harness.command_context()).await.unwrap();
        assert_eq!(
            harness.ui.last_notification(),
            Some((
                format!("bwrap backend: {mode}\ncwd: /repo\nbwrap: {missing}").into(),
                Some(expected_type)
            ))
        );
    }
}

#[tokio::test]
async fn sandbox_prompt_says_registered_user_skills_are_read_only() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap().to_owned();
    let runtime = create_extension_runtime();
    let extension = support::extension(&runtime, &cwd, "<bwrap-test>", |api| {
        install_bwrap_extension(api, BwrapExtensionOptions::default()).unwrap()
    })
    .await;
    let mut options = bundled::HarnessOptions::new(&cwd);
    options.settings =
        Some(serde_json::from_value::<Settings>(serde_json::json!({"sandboxProfile":"read-only"})).unwrap());
    let harness = bundled::Harness::new(vec![extension], runtime, options).await;

    let result = harness
        .runner
        .emit_before_agent_start(
            &"prompt".into(),
            None,
            pi_coding_agent::core::extensions::types::InputSource::Interactive,
            &"Base system prompt".into(),
            BuildSystemPromptOptions {
                cwd: cwd.as_str().into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let expected = format!(
        "Base system prompt\n\nCurrent working directory: {cwd} (Linux bubblewrap sandbox, profile read-only; HOME is fake, only runtime paths plus workspace are mounted by default; file tools cannot use /tmp, and commands get an empty /tmp for each call; read can open registered user skill files and the \"Full output\" files and job logs of tool results read-only; Pyrun executes inside the sandbox without Pi bridge capabilities)"
    );
    assert_eq!(result.system_prompt.unwrap().to_utf8().unwrap(), expected);
}

#[tokio::test]
async fn full_access_preserves_configured_shell() {
    let directory = tempfile::tempdir().unwrap();
    let shell = directory.path().join("shell.sh");
    let body = "#!/bin/sh\nprintf 'custom-shell:%s' \"$*\"\n";
    executable_script::write_executable_script(&shell, body);
    let operations =
        create_sandboxed_bash_operations("never-run-bwrap".into(), None, Some(shell.to_str().unwrap().into()));
    let output = Arc::new(Mutex::new(Vec::new()));
    let recorded = output.clone();
    let result = operations
        .exec(
            &JsString::from("echo hi"),
            &directory.path().to_str().unwrap().into(),
            BashExecOptions {
                on_data: Arc::new(move |bytes| {
                    recorded.lock().unwrap().extend_from_slice(bytes);
                    Ok(())
                }),
                signal: None,
                timeout: None,
                env: None,
                detach: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(result.exit_code, Some(0.0));
    assert!(
        String::from_utf8(output.lock().unwrap().clone())
            .unwrap()
            .starts_with("custom-shell:")
    );
}

/// Without a sandbox profile the bash tool and user `!` commands use the configured shell and the
/// tool keeps the command prefix, as they do without the bwrap extension.
#[tokio::test]
async fn full_access_bash_tool_and_user_bash_use_the_configured_shell_settings() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap().to_owned();
    let shell = directory.path().join("shell.sh");
    executable_script::write_executable_script(&shell, "#!/bin/sh\nprintf 'custom-shell:%s' \"$*\"\n");
    let runtime = create_extension_runtime();
    let extension = support::extension(&runtime, &cwd, "<bwrap-test>", |api| {
        install_bwrap_extension(
            api,
            BwrapExtensionOptions {
                bwrap_command: Some("never-run-bwrap".into()),
            },
        )
        .unwrap()
    })
    .await;
    let mut options = bundled::HarnessOptions::new(&cwd);
    options.settings = Some(
        serde_json::from_value::<Settings>(serde_json::json!({
            "sandboxProfile": "full-access",
            "shellPath": shell.to_str().unwrap(),
            "shellCommandPrefix": "PREFIX-MARK",
        }))
        .unwrap(),
    );
    let tool = extension.read().tools["bash"].definition.clone();
    let harness = bundled::Harness::new(vec![extension], runtime, options).await;

    let result = (tool.execute)(
        "call".into(),
        serde_json::json!({"command": "echo hi"}).into(),
        None,
        None,
        Some(harness.context()),
    )
    .await
    .unwrap();
    let content = serde_json::to_string(&result.content).unwrap();
    assert!(content.contains("custom-shell:-c PREFIX-MARK\\necho hi"), "{content}");

    let user_bash = harness
        .runner
        .emit_user_bash(&pi_coding_agent::core::extensions::types::UserBashEvent {
            command: "echo hi".into(),
            exclude_from_context: false,
            cwd: cwd.clone().into(),
        })
        .await
        .unwrap()
        .unwrap();
    let output = Arc::new(Mutex::new(Vec::new()));
    let recorded = output.clone();
    user_bash
        .operations
        .unwrap()
        .exec(
            &JsString::from("echo hi"),
            &cwd.as_str().into(),
            BashExecOptions {
                on_data: Arc::new(move |bytes| {
                    recorded.lock().unwrap().extend_from_slice(bytes);
                    Ok(())
                }),
                signal: None,
                timeout: None,
                env: None,
                detach: None,
            },
        )
        .await
        .unwrap();
    let output = String::from_utf8(output.lock().unwrap().clone()).unwrap();
    assert!(output.starts_with("custom-shell:"), "{output}");
}

/// Every registered file and shell tool routes through the sandbox when the session has a sandbox
/// profile: with bubblewrap missing, each call fails with the availability error and nothing runs
/// locally. Without a profile the same tools run locally.
#[tokio::test]
async fn registered_tools_run_in_the_sandbox_only_when_a_profile_is_active() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = directory.path().to_str().unwrap().to_owned();
    std::fs::write(directory.path().join("note.txt"), "hello\n").unwrap();
    let missing = directory.path().join("missing-bwrap").display().to_string();
    let calls = [
        ("read", serde_json::json!({"path": "note.txt"})),
        ("write", serde_json::json!({"path": "new.txt", "content": "x"})),
        (
            "edit",
            serde_json::json!({"path": "note.txt", "edits": [{"oldText": "hello", "newText": "bye"}]}),
        ),
        ("ls", serde_json::json!({})),
        ("find", serde_json::json!({"pattern": "*.txt"})),
        ("grep", serde_json::json!({"pattern": "hello"})),
        ("bash", serde_json::json!({"command": "touch from-bash.txt"})),
    ];
    for profile in ["read-only", "full-access"] {
        let runtime = create_extension_runtime();
        let command = missing.clone();
        let extension = support::extension(&runtime, &cwd, "<bwrap-test>", move |api| {
            install_bwrap_extension(
                api,
                BwrapExtensionOptions {
                    bwrap_command: Some(command.into()),
                },
            )
            .unwrap()
        })
        .await;
        let mut options = bundled::HarnessOptions::new(&cwd);
        options.settings =
            Some(serde_json::from_value::<Settings>(serde_json::json!({"sandboxProfile": profile})).unwrap());
        let tools = extension.read().tools.clone();
        let harness = bundled::Harness::new(vec![extension], runtime, options).await;
        for (name, params) in &calls {
            let definition = tools[*name].definition.clone();
            let result = (definition.execute)(
                "call".into(),
                params.clone().into(),
                None,
                None,
                Some(harness.context()),
            )
            .await;
            let failure = match &result {
                Err(error) => Some(error.message.to_utf8_lossy()),
                Ok(result) if result.is_error == Some(true) => Some(format!("{:?}", result.content)),
                Ok(_) => None,
            };
            if profile == "read-only" {
                let failure = failure.unwrap_or_else(|| panic!("{name} ran outside the sandbox"));
                assert!(
                    failure.contains("bubblewrap is required for sandbox profile but is unavailable"),
                    "{name}: {failure}"
                );
            } else {
                assert_eq!(failure, None, "{name} must run locally without a sandbox profile");
            }
        }
        let created = directory.path().join("new.txt").exists() && directory.path().join("from-bash.txt").exists();
        assert_eq!(created, profile == "full-access", "{profile}");
    }
}

use crate::shared_executable_script as executable_script;
