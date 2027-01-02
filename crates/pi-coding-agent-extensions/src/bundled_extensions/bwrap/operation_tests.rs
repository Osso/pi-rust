use super::super::worker::run_operation_json;
use super::sandbox_operations::mime_type_for_path;
use super::worker_invocation::{build_sandbox_worker_invocation, run_json_in_sandbox};
use super::*;
use crate::core::multi_agent_store::SessionPersistence;
use crate::core::slash_commands::{SlashCommandInfo, SlashCommandSource};
use crate::core::source_info::{SourceInfo, SourceOrigin, SourceScope};
use std::os::unix::fs::symlink;
use std::path::Path;

#[test]
fn worker_invocation_keeps_raw_workspace_and_payload_units_until_argv() {
    let directory = tempfile::tempdir().unwrap();
    let cwd = JsString::from(directory.path().to_str().expect("utf-8 test path"))
        + "/cwd-"
        + JsString::from_utf16(vec![0xd800]);
    std::fs::create_dir(encode_node_utf8(&cwd)).unwrap();
    let path = cwd.clone() + "/file-" + JsString::from_utf16(vec![0xdfff]);
    let params = SandboxParams {
        bwrap_command: "bwrap".into(),
        cwd: cwd.clone(),
        profile: BwrapSandboxProfile {
            filesystem: SandboxProfileName::ReadOnly,
            network_disabled: false,
        },
    };
    let invocation = build_sandbox_worker_invocation(&params, "readFile", &path_payload(&path)).unwrap();
    let wire = invocation.argv.last().unwrap();
    let payload = js_json::parse_lossless(wire).unwrap();
    assert_eq!(payload["workspace"].as_string(), Some(&cwd));
    assert_eq!(payload["path"].as_string(), Some(&path));
    assert!(invocation.argv.contains(&cwd));
}

#[test]
fn operation_path_payload_keeps_distinct_surrogates() {
    let path =
        JsString::from("/cwd-") + JsString::from_utf16(vec![0xd800]) + "/file-" + JsString::from_utf16(vec![0xdfff]);
    let payload = Value::Object(path_payload(&path));
    let wire = js_json::stringify_lossless(&payload);
    assert_eq!(js_json::parse_lossless(&wire).unwrap()["path"], Value::String(path));
}

#[test]
fn operation_mime_extension_is_checked_without_projecting_filename() {
    let path = JsString::from("/file-") + JsString::from_utf16(vec![0xd800]) + ".PNG";
    assert_eq!(mime_type_for_path(&path), Some("image/png".to_owned()));
    let not_png = JsString::from("/file.png") + JsString::from_utf16(vec![0xd800]);
    assert_eq!(mime_type_for_path(&not_png), None);
}

#[cfg(target_os = "linux")]
fn sample_thread_read_bytes() -> (u64, u64) {
    let counters = std::fs::read_to_string("/proc/thread-self/io").unwrap();
    let read_bytes = counters
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .unwrap()
        .parse()
        .unwrap();
    (read_bytes, counters.len() as u64)
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn read_range_reads_only_the_requested_head_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("log.txt");
    let mut file = std::fs::File::create(&path).unwrap();
    std::io::Write::write_all(&mut file, b"head\n").unwrap();
    file.set_len(8 * 1024 * 1024).unwrap();
    let workspace = directory.path().to_str().unwrap();
    let payload = json!({"workspace": workspace, "path": "log.txt", "start": 0, "end": 4});

    let (before, sample_bytes) = sample_thread_read_bytes();
    let result = run_operation_json("readRange", &payload).await.unwrap();
    let (after, _) = sample_thread_read_bytes();

    assert_eq!(result, json!({"data": "aGVhZA=="}));
    // The first counter sample contributes its own bytes to the next sample.
    assert_eq!(after - before - sample_bytes, 4);
}

#[tokio::main(flavor = "current_thread")]
async fn run_fifo_operation(operation: &str, payload: &Value) -> Result<Value, pi_ai::request::CallbackError> {
    run_operation_json(operation, payload).await
}

/// QA round 91: sandboxed read, write and grep opened a named pipe and waited for a peer.
#[test]
fn worker_file_operations_refuse_a_named_pipe() {
    let directory = tempfile::tempdir().unwrap();
    let fifo = directory.path().join("pipe");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let workspace = directory.path().to_str().unwrap();
    for (operation, payload) in [
        ("readFile", json!({"workspace": workspace, "path": "pipe"})),
        ("readText", json!({"workspace": workspace, "path": "pipe"})),
        (
            "readRange",
            json!({"workspace": workspace, "path": "pipe", "start": 0, "end": 4}),
        ),
        (
            "writeFile",
            json!({"workspace": workspace, "path": "pipe", "content": "x"}),
        ),
        ("grep", json!({"workspace": workspace, "path": "pipe", "pattern": "x"})),
    ] {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(run_fifo_operation(operation, &payload));
        });
        let outcome = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("{operation} blocked on the named pipe"));
        let message = outcome.expect_err(operation).message.to_utf8_lossy();
        assert!(
            message.contains("pipe is a named pipe (FIFO)"),
            "{operation}: {message}"
        );
    }

    // A directory search skips the pipe and still finds matches in regular files.
    std::fs::write(directory.path().join("normal.txt"), "needle\n").unwrap();
    let payload = json!({"workspace": workspace, "path": ".", "pattern": "needle"});
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(run_fifo_operation("grep", &payload));
    });
    let result = receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("directory grep blocked on the named pipe")
        .unwrap();
    assert!(
        js_json::stringify_lossless(&result).contains("normal.txt:1: needle"),
        "{result:?}"
    );
}

fn unavailable_sandbox(directory: &Path) -> (SandboxParams, String) {
    let command = directory.join("missing-bwrap").display().to_string();
    let expected = format!("bubblewrap is required for sandbox profile but is unavailable: spawnSync {command} ENOENT");
    (
        SandboxParams {
            bwrap_command: command.into(),
            cwd: JsString::from(directory.to_str().expect("utf-8 test path")),
            profile: BwrapSandboxProfile {
                filesystem: SandboxProfileName::ReadOnly,
                network_disabled: false,
            },
        },
        expected,
    )
}

#[tokio::test]
async fn core_ops_bwrap_ls_and_find_preserve_runner_failure() {
    let directory = tempfile::tempdir().unwrap();
    let (params, expected) = unavailable_sandbox(directory.path());
    for (operation, parameters) in [("ls", &["path"][..]), ("find", &["path", "pattern"][..])] {
        let input = json!({"path": "/fixture", "pattern": "*.txt"});
        let error = execute_sandboxed_tool(&params, operation, parameters, &input, None)
            .await
            .unwrap_err();
        assert_eq!(error, expected, "{operation}");
    }
}

fn user_skill_command(path: &JsString) -> SlashCommandInfo {
    SlashCommandInfo {
        name: "example-skill".into(),
        description: None,
        source: SlashCommandSource::Skill,
        source_info: SourceInfo {
            path: path.clone(),
            source: "skill".into(),
            scope: SourceScope::User,
            origin: SourceOrigin::TopLevel,
            base_dir: None,
        },
    }
}

/// A hard link stands for a second mount of the skills folder.
#[tokio::test]
async fn registered_user_skill_is_readable_under_another_path_of_its_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name: &str| JsString::from(directory.path().join(name).to_str().unwrap());
    std::fs::create_dir(directory.path().join("home")).unwrap();
    std::fs::write(directory.path().join("registered.md"), "skill content").unwrap();
    std::fs::hard_link(
        directory.path().join("registered.md"),
        directory.path().join("second.md"),
    )
    .unwrap();
    let commands = [user_skill_command(&path("registered.md"))];

    let skill = find_readable_external_file(&commands, &[], &path("second.md"), &path("home"))
        .unwrap()
        .expect("the skill is registered under its other path");
    let mut payload = sandbox_read_path_payload(&path("second.md"), Some(&skill));
    payload.insert("workspace".into(), Value::String(path("home")));
    assert_eq!(
        run_operation_json("readText", &Value::Object(payload)).await.unwrap(),
        json!({"text": "skill content"})
    );
}

struct MainSession(JsString);

impl SessionPersistence for MainSession {
    fn metadata_control_db_path(&self) -> Option<JsString> {
        Some("control.sqlite".into())
    }

    fn session_file(&self) -> Option<JsString> {
        Some(self.0.clone())
    }
}

/// A sub-agent has its own session file, but its jobs are in the folders of the main session.
#[test]
fn only_the_logs_of_jobs_of_this_session_are_readable() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name: &str| JsString::from(directory.path().join(name).to_str().unwrap());
    for name in [
        "workspace",
        "sessions/detached-jobs/main/job_1",
        "sessions/detached-jobs/other/job_2",
    ] {
        std::fs::create_dir_all(directory.path().join(name)).unwrap();
    }
    for name in [
        "main/job_1/output.log",
        "main/job_1/launch.json",
        "other/job_2/output.log",
    ] {
        std::fs::write(directory.path().join("sessions/detached-jobs").join(name), "text").unwrap();
    }
    let store = MultiAgentStore::new(Default::default());
    store.set_persistence_session_manager(Some(&MainSession(path("sessions/main.jsonl"))));
    let jobs = session_job_directories(Some(&store)).unwrap();
    let readable = |name: &str| {
        let file = path(&format!("sessions/detached-jobs/{name}"));
        find_readable_external_file(&[], &jobs, &file, &path("workspace"))
            .unwrap()
            .is_some()
    };
    assert!(readable("main/job_1/output.log"));
    assert!(!readable("main/job_1/launch.json"));
    assert!(!readable("main/job_3/output.log"));
    assert!(!readable("other/job_2/output.log"));
}

#[tokio::test]
async fn registered_user_skill_is_read_only_and_uses_its_real_path() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("home");
    let user_skill_dir = workspace.join(".pi/agent/skills/example-skill");
    let real_skill_dir = directory.path().join("real-user-skill");
    std::fs::create_dir_all(&user_skill_dir).unwrap();
    std::fs::create_dir_all(&real_skill_dir).unwrap();
    let real_skill_path = real_skill_dir.join("SKILL.md");
    let real_sibling_path = real_skill_dir.join("notes.md");
    std::fs::write(&real_skill_path, "registered skill content").unwrap();
    std::fs::write(&real_sibling_path, "unregistered sibling content").unwrap();
    std::fs::remove_dir(&user_skill_dir).unwrap();
    symlink(&real_skill_dir, &user_skill_dir).unwrap();

    let requested_skill_path = user_skill_dir.join("SKILL.md");
    let requested_skill_path = JsString::from(requested_skill_path.to_str().unwrap());
    let workspace = JsString::from(workspace.to_str().unwrap());
    let commands = vec![user_skill_command(&requested_skill_path)];

    let skill = find_readable_external_file(&commands, &[], &requested_skill_path, &workspace)
        .unwrap()
        .unwrap();
    let worker_payload = sandbox_read_path_payload(&requested_skill_path, Some(&skill));
    let params = SandboxParams {
        bwrap_command: "bwrap".into(),
        cwd: workspace.clone(),
        profile: BwrapSandboxProfile {
            filesystem: SandboxProfileName::ReadOnly,
            network_disabled: false,
        },
    };
    let invocation = build_sandbox_worker_invocation(&params, "readText", &worker_payload).unwrap();
    let wire = invocation.argv.last().unwrap();
    let expected_wire = format!(
        "{{\"path\":\"{}\",\"workspace\":\"{}\",\"readOnlyFile\":\"{}\"}}",
        real_skill_path.to_str().unwrap(),
        workspace.to_utf8().unwrap(),
        real_skill_path.to_str().unwrap(),
    );
    assert_eq!(wire.to_utf8().unwrap(), expected_wire);
    let payload = js_json::parse_lossless(wire).unwrap();
    let real_skill_path = JsString::from(real_skill_path.to_str().unwrap());
    assert_eq!(payload["path"].as_string(), Some(&real_skill_path));
    assert_eq!(payload["readOnlyFile"].as_string(), Some(&real_skill_path));
    assert_eq!(payload["workspace"].as_string(), Some(&workspace));
    assert!(invocation.argv.windows(3).any(|arguments| {
        arguments[0] == "--ro-bind" && arguments[1] == real_skill_path && arguments[2] == real_skill_path
    }));

    let mut payload = payload;
    payload["workspace"] = Value::String(workspace.clone());
    assert_eq!(
        run_operation_json("readText", &payload).await.unwrap(),
        json!({"text": "registered skill content"})
    );

    let requested_sibling_path = JsString::from(user_skill_dir.join("notes.md").to_str().unwrap());
    assert!(
        find_readable_external_file(&commands, &[], &requested_sibling_path, &workspace)
            .unwrap()
            .is_none()
    );
    let mut sibling_payload = path_payload(&requested_sibling_path);
    sibling_payload.insert("workspace".into(), Value::String(workspace.clone()));
    let sibling_payload = Value::Object(sibling_payload);
    assert!(
        run_operation_json("readText", &sibling_payload)
            .await
            .unwrap_err()
            .message
            .to_utf8()
            .unwrap()
            .contains("escapes workspace")
    );

    let mut write_payload = path_payload(&requested_skill_path);
    write_payload.insert("content".into(), Value::String("modified".into()));
    write_payload.insert("workspace".into(), Value::String(workspace));
    assert!(
        run_operation_json("writeFile", &Value::Object(write_payload))
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(real_skill_path.to_utf8().unwrap()).unwrap(),
        "registered skill content"
    );
}

#[tokio::main(flavor = "current_thread")]
async fn run_in_workspace(
    operation: &str,
    workspace: &Path,
    path: &str,
    content: Option<&str>,
) -> Result<Value, String> {
    let mut payload = path_payload(&JsString::from(path));
    payload.insert(
        "workspace".into(),
        Value::String(JsString::from(workspace.to_str().unwrap())),
    );
    if let Some(content) = content {
        payload.insert("content".into(), Value::String(content.into()));
    }
    run_operation_json(operation, &Value::Object(payload))
        .await
        .map_err(|error| error.message.to_utf8().unwrap())
}

#[test]
fn worker_file_operations_never_leave_the_workspace_through_paths_or_symlinks() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(workspace.join("inner")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("existing.txt"), "outside").unwrap();
    symlink(&outside, workspace.join("dir_link")).unwrap();
    symlink(outside.join("existing.txt"), workspace.join("file_link")).unwrap();
    symlink(workspace.join("inner"), workspace.join("inner_link")).unwrap();
    symlink(outside.join("dangling.txt"), workspace.join("dangling_link")).unwrap();
    symlink("inner/new_target.txt", workspace.join("inside_dangling")).unwrap();
    symlink(outside.join("chain.txt"), workspace.join("chain_end")).unwrap();
    symlink("chain_end", workspace.join("chain_start")).unwrap();
    symlink("../../outside/climb.txt", workspace.join("inner/climb")).unwrap();
    symlink(workspace.join("dir_link/via.txt"), workspace.join("via_outside")).unwrap();
    symlink(outside.join("new_dir"), workspace.join("dangling_dir")).unwrap();

    let outside_new = outside.join("new.txt");
    let escapes = [
        ("writeFile", "dir_link/new.txt", "sandbox path parent escapes workspace"),
        ("writeFile", "file_link", "sandbox path symlink escapes workspace"),
        (
            "writeFile",
            outside_new.to_str().unwrap(),
            "sandbox path escapes workspace",
        ),
        ("writeFile", "../outside/new.txt", "sandbox path escapes workspace"),
        ("mkdir", "dir_link/sub", "sandbox path parent escapes workspace"),
        ("writeFile", "dangling_link", "sandbox path symlink escapes workspace"),
        ("readFile", "file_link", "sandbox path symlink escapes workspace"),
        ("readFile", "../outside/existing.txt", "sandbox path escapes workspace"),
        ("writeFile", "chain_start", "sandbox path symlink escapes workspace"),
        ("mkdir", "inner/climb", "sandbox path symlink escapes workspace"),
        ("writeFile", "via_outside", "sandbox path symlink escapes workspace"),
        ("mkdir", "dangling_dir", "sandbox path symlink escapes workspace"),
    ];
    for (operation, path, expected) in escapes {
        let error = run_in_workspace(operation, &workspace, path, Some("x")).unwrap_err();
        assert!(error.starts_with(expected), "{operation} {path}: {error}");
    }
    // The kernel refuses to create files or directories below a dangling directory link.
    assert!(run_in_workspace("writeFile", &workspace, "dangling_dir/f.txt", Some("x")).is_err());
    assert!(run_in_workspace("mkdir", &workspace, "dangling_dir/sub", None).is_err());
    let mut outside_entries = std::fs::read_dir(&outside)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    outside_entries.sort();
    assert_eq!(outside_entries, ["existing.txt"]);
    assert_eq!(
        std::fs::read_to_string(outside.join("existing.txt")).unwrap(),
        "outside"
    );

    run_in_workspace("writeFile", &workspace, "inner_link/ok.txt", Some("inside")).unwrap();
    run_in_workspace("writeFile", &workspace, "inside_dangling", Some("linked")).unwrap();
    assert_eq!(
        std::fs::read_to_string(workspace.join("inner/new_target.txt")).unwrap(),
        "linked"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("inner/ok.txt")).unwrap(),
        "inside"
    );
}

#[tokio::test]
async fn grep_notices_match_the_local_grep_text_and_order() {
    let directory = tempfile::tempdir().unwrap();
    let line = format!("hit {}\n", "x".repeat(501));
    std::fs::write(directory.path().join("long.txt"), line.repeat(22)).unwrap();
    let payload = json!({"workspace": directory.path().to_str().unwrap(), "pattern": "hit", "limit": 21});
    let result = run_operation_json("grep", &payload).await.unwrap();
    let text = result["text"].as_string().unwrap().to_utf8().unwrap();
    let (_, notices) = text.split_once("\n\n").unwrap();
    assert_eq!(
        notices,
        concat!(
            "[21 matches limit reached. Use limit=42 for more, or refine pattern. ",
            "10.0KB limit reached. Some lines truncated to 500 chars. Use read tool to see full lines]"
        )
    );
    assert_eq!(result["details"]["matchLimitReached"], json!(21));
    assert_eq!(result["details"]["linesTruncated"], json!(true));
    assert_eq!(result["details"]["truncation"]["truncated"], json!(true));
}

#[tokio::test]
async fn signalled_worker_reports_null_exit_code() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let fake = directory.path().join("fake-bwrap");
    crate::executable_script::write_executable_script(
        &fake,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then exit 0; fi\nkill -TERM $$\n",
    );
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
    let params = SandboxParams {
        bwrap_command: fake.to_str().unwrap().into(),
        cwd: directory.path().to_str().unwrap().into(),
        profile: BwrapSandboxProfile {
            filesystem: SandboxProfileName::ReadOnly,
            network_disabled: false,
        },
    };
    let error = run_json_in_sandbox(&params, "stat", path_payload(&"/fixture".into()), None)
        .await
        .unwrap_err();
    assert_eq!(error, "sandbox operation failed with exit code null");
}
