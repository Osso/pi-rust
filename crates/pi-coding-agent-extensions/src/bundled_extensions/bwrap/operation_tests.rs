use super::*;
use crate::core::slash_commands::{SlashCommandInfo, SlashCommandSource};
use crate::core::source_info::{SourceInfo, SourceOrigin, SourceScope};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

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
        profile: BwrapSandboxProfile(SandboxProfileName::ReadOnly),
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
#[test]
fn read_range_reads_only_the_requested_head_bytes() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("log.txt");
    let mut file = std::fs::File::create(&path).unwrap();
    std::io::Write::write_all(&mut file, b"head\n").unwrap();
    file.set_len(8 * 1024 * 1024).unwrap();
    let workspace = directory.path().to_str().unwrap();
    let payload = json!({"workspace": workspace, "path": "log.txt", "start": 0, "end": 4});

    let (before, sample_bytes) = sample_thread_read_bytes();
    let result = crate::bundled_extensions::bwrap::worker::run_operation_json("readRange", &payload).unwrap();
    let (after, _) = sample_thread_read_bytes();

    assert_eq!(result, json!({"data": "aGVhZA=="}));
    // The first counter sample contributes its own bytes to the next sample.
    assert_eq!(after - before - sample_bytes, 4);
}

fn unavailable_sandbox(directory: &Path) -> (SandboxParams, String) {
    let command = directory.join("missing-bwrap").display().to_string();
    let expected = format!("bubblewrap is required for sandbox profile but is unavailable: spawnSync {command} ENOENT");
    (
        SandboxParams {
            bwrap_command: command.into(),
            cwd: JsString::from(directory.to_str().expect("utf-8 test path")),
            profile: BwrapSandboxProfile(SandboxProfileName::ReadOnly),
        },
        expected,
    )
}

#[tokio::test]
async fn core_ops_bwrap_ls_exists_preserves_runner_failure() {
    let directory = tempfile::tempdir().unwrap();
    let (params, expected) = unavailable_sandbox(directory.path());
    let operation = SandboxLsOperations { params };
    assert_eq!(
        operation.exists(&"/fixture".into()).await.unwrap_err().to_string(),
        expected
    );
}

#[tokio::test]
async fn core_ops_bwrap_find_exists_preserves_runner_failure() {
    let directory = tempfile::tempdir().unwrap();
    let (params, expected) = unavailable_sandbox(directory.path());
    let operation = SandboxFindOperations { params };
    assert_eq!(
        operation.exists(&"/fixture".into()).await.unwrap_err().to_string(),
        expected
    );
}

#[tokio::test]
async fn core_ops_bwrap_find_glob_preserves_runner_failure() {
    let directory = tempfile::tempdir().unwrap();
    let (params, expected) = unavailable_sandbox(directory.path());
    let operation = SandboxFindOperations { params };
    assert_eq!(
        operation
            .glob(&"*.txt".into(), &"/fixture".into(), &[], 10.0)
            .await
            .unwrap_err()
            .to_string(),
        expected
    );
}

#[test]
fn registered_user_skill_is_read_only_and_uses_its_real_path() {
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
    let commands = vec![SlashCommandInfo {
        name: "example-skill".into(),
        description: None,
        source: SlashCommandSource::Skill,
        source_info: SourceInfo {
            path: requested_skill_path.clone(),
            source: "skill".into(),
            scope: SourceScope::User,
            origin: SourceOrigin::TopLevel,
            base_dir: None,
        },
    }];

    let skill = find_external_user_skill(&commands, &requested_skill_path, &workspace)
        .unwrap()
        .unwrap();
    let worker_payload = sandbox_read_path_payload(&requested_skill_path, Some(&skill));
    let params = SandboxParams {
        bwrap_command: "bwrap".into(),
        cwd: workspace.clone(),
        profile: BwrapSandboxProfile(SandboxProfileName::ReadOnly),
    };
    let invocation = build_sandbox_worker_invocation(&params, "readText", &worker_payload).unwrap();
    let wire = invocation.argv.last().unwrap();
    let expected_wire = format!(
        "{{\"path\":\"{}\",\"workspace\":\"{}\",\"readOnlySkill\":\"{}\"}}",
        real_skill_path.to_str().unwrap(),
        workspace.to_utf8().unwrap(),
        real_skill_path.to_str().unwrap(),
    );
    assert_eq!(wire.to_utf8().unwrap(), expected_wire);
    let payload = assert_skill_read_matches_frozen(wire, &workspace);
    let real_skill_path = JsString::from(real_skill_path.to_str().unwrap());
    assert_eq!(payload["path"].as_string(), Some(&real_skill_path));
    assert_eq!(payload["readOnlySkill"].as_string(), Some(&real_skill_path));
    assert_eq!(payload["workspace"].as_string(), Some(&workspace));
    assert!(invocation.argv.windows(3).any(|arguments| {
        arguments[0] == "--ro-bind" && arguments[1] == real_skill_path && arguments[2] == real_skill_path
    }));

    let mut payload = payload;
    payload["workspace"] = Value::String(workspace.clone());
    assert_eq!(
        crate::bundled_extensions::bwrap::worker::run_operation_json("readText", &payload).unwrap(),
        json!({"text": "registered skill content"})
    );

    let requested_sibling_path = JsString::from(user_skill_dir.join("notes.md").to_str().unwrap());
    assert!(
        find_external_user_skill(&commands, &requested_sibling_path, &workspace)
            .unwrap()
            .is_none()
    );
    let mut sibling_payload = path_payload(&requested_sibling_path);
    sibling_payload.insert("workspace".into(), Value::String(workspace.clone()));
    let sibling_payload = Value::Object(sibling_payload);
    assert!(
        crate::bundled_extensions::bwrap::worker::run_operation_json("readText", &sibling_payload)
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
        crate::bundled_extensions::bwrap::worker::run_operation_json("writeFile", &Value::Object(write_payload))
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(real_skill_path.to_utf8().unwrap()).unwrap(),
        "registered skill content"
    );
}

fn assert_skill_read_matches_frozen(wire: &JsString, workspace: &JsString) -> Value {
    let payload = js_json::parse_lossless(wire).unwrap();
    let source_lock = js_json::parse_lossless(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/porting/source-lock.json"
    )))
    .unwrap();
    let source_root = source_lock["worktree"].as_string().unwrap().to_utf8().unwrap();
    let source_worker = Path::new(&source_root).join("packages/coding-agent/extensions/bwrap/src/fs-worker.cjs");
    let node = Command::new("node")
        .arg(source_worker)
        .arg("readText")
        .arg(wire.to_utf8().unwrap())
        .current_dir(workspace.to_utf8().unwrap())
        .output()
        .unwrap();
    assert!(node.status.success());
    let node_result = js_json::parse_lossless(std::str::from_utf8(&node.stdout).unwrap()).unwrap();
    let rust_result = crate::bundled_extensions::bwrap::worker::run_operation_json("readText", &payload).unwrap();
    assert_eq!(rust_result, node_result);
    payload
}

#[test]
fn zero_grep_limit_does_not_emit_a_notice() {
    let details = js_json::parse_lossless(r#"{"matchLimitReached":0}"#).unwrap();
    let truncation = crate::core::tools::truncate::truncate_head("none", Default::default());
    assert!(build_grep_notices(details.as_object().unwrap(), &truncation).is_empty());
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
        profile: BwrapSandboxProfile(SandboxProfileName::ReadOnly),
    };
    let error = run_json_in_sandbox(&params, "stat", path_payload(&"/fixture".into()), None)
        .await
        .unwrap_err();
    assert_eq!(error, "sandbox operation failed with exit code null");
}
