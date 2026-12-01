//! `core/detached-job-cleanup.ts` behavioral tests.

use std::fs;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::shared_oracle as oracle;
use pi_coding_agent::core::detached_job_cleanup::{
    DetachedJobCleanupOptions, cleanup_detached_job_artifacts, run_detached_job_artifact_cleanup,
};
use pi_coding_agent::core::session_control_db::bootstrap_multi_agent_agent;
use pi_js_compat::node_fs::exists_sync;
use pi_js_compat::{
    js_json as json,
    js_json::{JsString, JsValue as Value},
};
use tempfile::TempDir;

const EXPIRED_AT: &str = "2026-07-19T18:00:00.000Z";
const TERMINAL_25_HOURS_AGO: &str = "2026-07-22T17:00:00.000Z";
const TERMINAL_2_HOURS_AGO: &str = "2026-07-23T16:00:00.000Z";
const RECENT_AT: &str = "2026-07-23T17:00:00.000Z";

fn now_millis() -> f64 {
    pi_js_compat::date::date_parse("2026-07-23T18:00:00.000Z")
}

struct Fixture {
    _directory: TempDir,
    root: String,
    control_db_path: String,
}

fn fixture() -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let root = directory.path().to_str().expect("utf-8 test path").to_owned();
    let control_db_path = directory
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    Fixture {
        _directory: directory,
        root,
        control_db_path,
    }
}

fn fixture_system_now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_784_829_600)
}

fn create_foreground_artifact(
    jobs_parent: &std::path::Path,
    job_id: &str,
    completed_at: Option<SystemTime>,
    output_size: Option<u64>,
) -> std::path::PathBuf {
    let directory = jobs_parent
        .join("detached-jobs")
        .join("2026-11-01T00-00-00-000Z_session")
        .join(job_id);
    fs::create_dir_all(&directory).expect("foreground artifact directory");
    fs::write(directory.join("launch.json"), "{}").expect("launch manifest");
    let output = fs::File::create(directory.join("output.log")).expect("output log");
    if let Some(size) = output_size {
        output.set_len(size).expect("sparse output size");
    }
    if let Some(completed_at) = completed_at {
        let marker = directory.join("foreground-completed");
        fs::write(&marker, "completed\n").expect("completion marker");
        fs::File::open(marker)
            .expect("completion marker file")
            .set_times(fs::FileTimes::new().set_modified(completed_at))
            .expect("completion timestamp");
    }
    directory
}

struct ArtifactDetails<'a> {
    session_name: &'a str,
    job_id: &'a str,
    lifecycle: &'a str,
    updated_at: &'a str,
    size: Option<u64>,
}

fn persist_artifact(
    fixture: &Fixture,
    session_name: &str,
    job_id: &str,
    lifecycle: &str,
    updated_at: &str,
    size: Option<u64>,
) -> String {
    let session_path = std::path::Path::new(&fixture.root)
        .join("sessions")
        .join("project")
        .join(format!("{session_name}.jsonl"));
    persist_artifact_in_root(
        fixture,
        &session_path,
        std::path::Path::new(&fixture.root),
        ArtifactDetails {
            session_name,
            job_id,
            lifecycle,
            updated_at,
            size,
        },
    )
}

fn persist_artifact_in_root(
    fixture: &Fixture,
    session_path: &std::path::Path,
    artifact_root: &std::path::Path,
    details: ArtifactDetails<'_>,
) -> String {
    let artifact_directory = artifact_root
        .join("detached-jobs")
        .join(details.session_name)
        .join(details.job_id);
    fs::create_dir_all(&artifact_directory).expect("artifact directory");
    let output_path = artifact_directory.join("output.log");
    let file = fs::File::create(&output_path).expect("output");
    if let Some(size) = details.size {
        file.set_len(size).expect("sparse size");
    }
    let agent: Value = json!({
        "agentType": "background",
        "createdAt": details.updated_at,
        "cwd": fixture.root,
        "detached": true,
        "displayName": "Detached job",
        "id": details.job_id,
        "lifecycle": details.lifecycle,
        "parentId": "main",
        "permission": {"narrowed": true, "policy": "on-request"},
        "result": {"fileRefs": [{"label": "Pyrun output", "path": output_path}]},
        "revision": if details.lifecycle == "running" { 1 } else { 2 },
        "updatedAt": details.updated_at,
    });
    bootstrap_multi_agent_agent(
        &fixture.control_db_path,
        session_path.to_str().expect("utf-8 test path"),
        &details.job_id.into(),
        &agent,
    )
    .expect("bootstrap agent");
    artifact_directory.to_str().expect("utf-8 test path").to_owned()
}

fn cleanup(fixture: &Fixture) -> pi_coding_agent::core::detached_job_cleanup::DetachedJobCleanupResult {
    cleanup_detached_job_artifacts(
        &JsString::from(&fixture.control_db_path),
        &DetachedJobCleanupOptions {
            artifact_root: fixture.root.clone().into(),
            now: Some(now_millis()),
            on_directory_quarantined: None,
        },
    )
    .expect("cleanup")
}

#[cfg(target_os = "linux")]
#[test]
fn unreadable_nested_artifact_directory_reports_node_fs_error() {
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        return;
    }
    let fixture = fixture();
    let directory = fs::canonicalize(persist_artifact(
        &fixture,
        "demo",
        "build",
        "completed",
        EXPIRED_AT,
        Some(8),
    ))
    .unwrap();
    let nested_output = directory.join("output");
    fs::create_dir(&nested_output).unwrap();
    fs::set_permissions(&nested_output, fs::Permissions::from_mode(0o000)).unwrap();

    let result = cleanup(&fixture);
    fs::set_permissions(&nested_output, fs::Permissions::from_mode(0o755)).unwrap();

    let expected = format!(
        "Could not measure detached artifact directory {}: EACCES: permission denied, scandir '{}'",
        directory.display(),
        nested_output.display()
    );
    assert_eq!(result.errors, [JsString::from(expected)]);
    assert!(result.deleted_directories.is_empty());
    assert_eq!(result.retained_bytes, 0);
    assert!(directory.join("output.log").is_file());
}

#[test]
fn exported_process_references_keep_open_and_deleted_files_like_frozen() {
    use pi_coding_agent::core::detached_job_cleanup::read_linux_process_references;
    let fixture = fixture();
    let live = std::path::Path::new(&fixture.root).join("open-output");
    let deleted = std::path::Path::new(&fixture.root).join("deleted-output");
    let _live = fs::File::create(&live).unwrap();
    let _deleted = fs::File::create(&deleted).unwrap();
    fs::remove_file(&deleted).unwrap();
    let paths = vec![
        JsString::from(live.to_str().unwrap()),
        JsString::from(deleted.to_str().unwrap()),
    ];
    let mut source = oracle::TsOracle::spawn(
        "detached-job-cleanup-oracle.ts",
        "packages/coding-agent/src/core/detached-job-cleanup.ts",
    );
    let expected = source.request(&json!({"id":2,"mode":"references","paths":paths}));
    assert_eq!(expected["ok"], json!(true));
    assert_eq!(expected["output"], json!([true, true]));
    let references = read_linux_process_references().unwrap().unwrap();
    let actual = paths.iter().map(|path| references.contains(path)).collect::<Vec<_>>();
    assert_eq!(json!(actual), expected["output"]);
}

#[test]
fn cleanup_accepts_both_agent_and_session_artifact_roots_like_frozen_source() {
    let fixture = fixture();
    let session_path = std::path::Path::new(&fixture.root).join("session-side/project/beside.jsonl");
    let session_root = session_path.parent().unwrap();
    let bash_directory = persist_artifact(&fixture, "agent", "bash", "completed", EXPIRED_AT, Some(8));
    let pyrun_directory = persist_artifact_in_root(
        &fixture,
        &session_path,
        session_root,
        ArtifactDetails {
            session_name: "beside",
            job_id: "pyrun",
            lifecycle: "completed",
            updated_at: EXPIRED_AT,
            size: Some(8),
        },
    );
    let mut source = oracle::TsOracle::spawn(
        "detached-job-cleanup-oracle.ts",
        "packages/coding-agent/src/core/detached-job-cleanup.ts",
    );
    let expected = source.request(&json!({
        "id": 1, "mode": "direct", "database": fixture.control_db_path,
        "artifactRoot": fixture.root, "now": now_millis(), "paths": [],
    }));
    assert_eq!(expected["ok"], json!(true), "{expected:?}");
    assert_eq!(expected["output"]["deletedDirectories"].as_array().unwrap().len(), 2);
    assert!(!std::path::Path::new(&bash_directory).exists());
    assert!(!std::path::Path::new(&pyrun_directory).exists());
    persist_artifact(&fixture, "agent", "bash", "completed", EXPIRED_AT, Some(8));
    persist_artifact_in_root(
        &fixture,
        &session_path,
        session_root,
        ArtifactDetails {
            session_name: "beside",
            job_id: "pyrun",
            lifecycle: "completed",
            updated_at: EXPIRED_AT,
            size: Some(8),
        },
    );
    let actual = cleanup(&fixture);
    assert!(actual.skipped_reason.is_none());
    let actual = json!({
        "deletedAgentRows": actual.deleted_agent_rows,
        "deletedBytes": actual.deleted_bytes,
        "deletedDirectories": actual.deleted_directories,
        "errors": actual.errors,
        "retainedBytes": actual.retained_bytes,
    });
    assert_eq!(actual, expected["output"]);
    assert!(!std::path::Path::new(&bash_directory).exists());
    assert!(!std::path::Path::new(&pyrun_directory).exists());
}

#[test]
fn wrapper_selects_recent_session_root_artifacts_over_the_cap_like_frozen_source() {
    let fixture = fixture();
    let session_path = std::path::Path::new(&fixture.root).join("session-side/project/recent.jsonl");
    let session_root = session_path.parent().unwrap();
    let over_cap_bytes = 2_u64 * 1024 * 1024 * 1024 + 1;
    let directory = persist_artifact_in_root(
        &fixture,
        &session_path,
        session_root,
        ArtifactDetails {
            session_name: "recent",
            job_id: "pyrun",
            lifecycle: "completed",
            updated_at: RECENT_AT,
            size: Some(over_cap_bytes),
        },
    );
    let mut source = oracle::TsOracle::spawn(
        "detached-job-cleanup-oracle.ts",
        "packages/coding-agent/src/core/detached-job-cleanup.ts",
    );
    let expected = source.request(&json!({
        "id": 2, "mode": "wrapper", "database": fixture.control_db_path,
        "artifactRoot": fixture.root, "now": now_millis(), "paths": [directory],
    }));
    assert_eq!(expected["ok"], json!(true), "{expected:?}");
    assert_eq!(expected["output"], json!({"exists": [false]}));
    persist_artifact_in_root(
        &fixture,
        &session_path,
        session_root,
        ArtifactDetails {
            session_name: "recent",
            job_id: "pyrun",
            lifecycle: "completed",
            updated_at: RECENT_AT,
            size: Some(over_cap_bytes),
        },
    );
    run_detached_job_artifact_cleanup(
        &JsString::from(&fixture.control_db_path),
        Some(&JsString::from(&fixture.root)),
        Some(now_millis()),
    )
    .unwrap();
    assert_eq!(
        json!({"exists": [std::path::Path::new(&directory).exists()]}),
        expected["output"]
    );
}

#[test]
fn deletes_expired_terminal_artifacts_and_preserves_nonterminal_directories() {
    let fixture = fixture();
    let expired = persist_artifact(&fixture, "session", "pyrun_expired", "completed", EXPIRED_AT, None);
    let running = persist_artifact(&fixture, "session", "pyrun_running", "running", EXPIRED_AT, None);
    let result = cleanup(&fixture);
    assert_eq!(result.deleted_directories, vec![JsString::from(expired.clone())]);
    assert!(!std::path::Path::new(&expired).exists());
    assert!(std::path::Path::new(&running).exists());
    assert!(result.errors.is_empty());
}

#[test]
fn preserves_a_terminal_directory_containing_an_open_file_descriptor() {
    let fixture = fixture();
    let directory = persist_artifact(&fixture, "session", "pyrun_open", "completed", EXPIRED_AT, None);
    let held = fs::File::open(std::path::Path::new(&directory).join("output.log")).expect("open output");
    let result = cleanup(&fixture);
    assert!(result.deleted_directories.is_empty());
    assert!(std::path::Path::new(&directory).exists());
    drop(held);
    let second = cleanup(&fixture);
    assert_eq!(second.deleted_directories, vec![JsString::from(directory.clone())]);
    assert!(!std::path::Path::new(&directory).exists());
}

#[test]
fn refuses_an_artifact_path_outside_the_agent_artifact_root() {
    let fixture = fixture();
    let outside = tempfile::tempdir().expect("outside");
    let output_path = outside.path().join("output.log");
    fs::write(&output_path, "output").expect("output");
    let session_path = std::path::Path::new(&fixture.root)
        .join("sessions")
        .join("project")
        .join("session.jsonl");
    bootstrap_multi_agent_agent(
        &fixture.control_db_path,
        session_path.to_str().expect("utf-8 test path"),
        &"outside".into(),
        &json!({
            "agentType": "background",
            "createdAt": EXPIRED_AT,
            "cwd": fixture.root,
            "detached": true,
            "displayName": "Detached job",
            "id": "outside",
            "lifecycle": "completed",
            "parentId": "main",
            "permission": {"narrowed": true, "policy": "on-request"},
            "result": {"fileRefs": [{"label": "Pyrun output", "path": output_path}]},
            "revision": 2,
            "updatedAt": EXPIRED_AT,
        }),
    )
    .expect("bootstrap");
    let result = cleanup(&fixture);
    assert!(result.deleted_directories.is_empty());
    assert!(output_path.exists());
}

#[test]
fn refuses_a_detached_job_id_containing_path_traversal() {
    let fixture = fixture();
    let escaped = std::path::Path::new(&fixture.root)
        .join("detached-jobs")
        .join("session")
        .join("escape");
    fs::create_dir_all(&escaped).expect("escape directory");
    let output_path = escaped.join("output.log");
    fs::write(&output_path, "output").expect("output");
    let session_path = std::path::Path::new(&fixture.root)
        .join("sessions")
        .join("project")
        .join("session.jsonl");
    bootstrap_multi_agent_agent(
        &fixture.control_db_path,
        session_path.to_str().expect("utf-8 test path"),
        &"..".into(),
        &json!({
            "agentType": "background",
            "createdAt": EXPIRED_AT,
            "cwd": fixture.root,
            "detached": true,
            "displayName": "Detached job",
            "id": "..",
            "lifecycle": "completed",
            "parentId": "main",
            "permission": {"narrowed": true, "policy": "on-request"},
            "result": {"fileRefs": [{"label": "Pyrun output", "path": output_path}]},
            "revision": 2,
            "updatedAt": EXPIRED_AT,
        }),
    )
    .expect("bootstrap");
    let result = cleanup(&fixture);
    assert!(result.deleted_directories.is_empty());
    assert!(escaped.exists());
}

#[test]
fn deletes_oldest_recent_terminal_directories_until_retained_bytes_fit_the_two_gib_cap() {
    let fixture = fixture();
    let one_point_five_gib = 1_610_612_736_u64;
    let oldest = persist_artifact(
        &fixture,
        "session",
        "pyrun_oldest",
        "completed",
        "2026-07-23T16:00:00.000Z",
        Some(one_point_five_gib),
    );
    let newest = persist_artifact(
        &fixture,
        "session",
        "pyrun_newest",
        "completed",
        "2026-07-23T17:00:00.000Z",
        Some(one_point_five_gib),
    );
    let result = cleanup(&fixture);
    assert_eq!(result.deleted_directories, vec![JsString::from(oldest.clone())]);
    assert!(!std::path::Path::new(&oldest).exists());
    assert!(std::path::Path::new(&newest).exists());
    assert!(result.retained_bytes >= 0);
}

#[test]
fn terminal_and_foreground_entries_count_one_directory_once_toward_the_byte_cap() {
    let fixture = fixture();
    let one_point_one_gib = 1_181_116_007_u64;
    let directory = persist_artifact(
        &fixture,
        "both",
        "bash_both",
        "completed",
        TERMINAL_2_HOURS_AGO,
        Some(one_point_one_gib),
    );
    let marker = std::path::Path::new(&directory).join("foreground-completed");
    fs::write(&marker, "completed\n").expect("foreground completion marker");
    fs::File::open(marker)
        .expect("foreground marker file")
        .set_times(fs::FileTimes::new().set_modified(fixture_system_now() - Duration::from_secs(60 * 60)))
        .expect("foreground marker timestamp");

    let result = cleanup(&fixture);

    assert!(result.errors.is_empty(), "{result:?}");
    assert!(result.deleted_directories.is_empty(), "{result:?}");
    assert!(std::path::Path::new(&directory).join("output.log").exists());
}

#[test]
fn archived_session_jobs_are_pruned_under_agent_and_session_roots() {
    for beside_session in [false, true] {
        let fixture = fixture();
        let session_directory = std::path::Path::new(&fixture.root).join("sessions/project");
        fs::create_dir_all(&session_directory).expect("session directory");
        let session_path = session_directory.join("archived.jsonl.zst");
        let artifact_root = if beside_session {
            session_directory.as_path()
        } else {
            std::path::Path::new(&fixture.root)
        };
        let directory = persist_artifact_in_root(
            &fixture,
            &session_path,
            artifact_root,
            ArtifactDetails {
                session_name: "archived",
                job_id: "pyrun_archived",
                lifecycle: "completed",
                updated_at: EXPIRED_AT,
                size: None,
            },
        );

        let result = cleanup(&fixture);

        assert!(result.errors.is_empty(), "beside_session={beside_session}: {result:?}");
        assert_eq!(result.deleted_agent_rows, 1);
        assert_eq!(result.deleted_directories, vec![JsString::from(directory.clone())]);
        assert!(!std::path::Path::new(&directory).exists());
        assert!(
            pi_coding_agent::core::session_control_db::read_multi_agent_agent(
                &fixture.control_db_path,
                session_path.to_str().expect("UTF-8 archived session path"),
                "pyrun_archived",
            )
            .expect("read deleted archived agent")
            .is_none()
        );
    }
}

#[test]
fn reports_quarantine_paths_and_removes_them_on_success() {
    let fixture = fixture();
    let directory = persist_artifact(&fixture, "session", "pyrun_quarantine", "completed", EXPIRED_AT, None);
    let quarantined: Mutex<Vec<JsString>> = Mutex::new(Vec::new());
    let result = cleanup_detached_job_artifacts(
        &JsString::from(&fixture.control_db_path),
        &DetachedJobCleanupOptions {
            artifact_root: fixture.root.clone().into(),
            now: Some(now_millis()),
            on_directory_quarantined: Some(&|path| {
                quarantined.lock().expect("quarantine").push(path.to_owned());
            }),
        },
    )
    .expect("cleanup");
    assert_eq!(result.deleted_directories, vec![JsString::from(directory.clone())]);
    let paths = quarantined.lock().expect("quarantine");
    assert_eq!(paths.len(), 1);
    assert!(paths[0].contains(".cleanup-pyrun_quarantine-"));
    assert!(!exists_sync(&paths[0]));
}

#[test]
fn reports_invalid_terminal_timestamps_without_deleting() {
    let fixture = fixture();
    let directory = persist_artifact(
        &fixture,
        "session",
        "pyrun_invalid",
        "completed",
        "0000-00-00T00:00:00.000Z",
        None,
    );
    let result = cleanup(&fixture);
    assert!(result.deleted_directories.is_empty());
    assert!(std::path::Path::new(&directory).exists());
    assert!(
        result
            .errors
            .iter()
            .any(|error| error.starts_with("Invalid detached artifact terminal timestamp for")),
        "{result:?}"
    );
}

#[test]
fn keeps_recent_terminal_artifacts_within_the_age_limit() {
    let fixture = fixture();
    let recent = persist_artifact(&fixture, "session", "pyrun_recent", "completed", RECENT_AT, None);
    let result = cleanup(&fixture);
    assert!(result.deleted_directories.is_empty());
    assert!(std::path::Path::new(&recent).exists());
    assert_eq!(result.deleted_bytes, 0);
}

#[test]
fn repin_deletes_expired_terminal_artifacts_and_agent_rows_at_24_hours() {
    let fixture = fixture();
    let expired = persist_artifact(
        &fixture,
        "expired",
        "bash_expired",
        "completed",
        TERMINAL_25_HOURS_AGO,
        None,
    );
    let missing = persist_artifact(
        &fixture,
        "missing",
        "bash_missing",
        "failed",
        TERMINAL_25_HOURS_AGO,
        None,
    );
    fs::remove_dir_all(&missing).expect("remove expired artifact directory");
    let recent = persist_artifact(
        &fixture,
        "recent",
        "bash_recent",
        "completed",
        TERMINAL_2_HOURS_AGO,
        None,
    );

    let result = cleanup(&fixture);

    assert_eq!(result.deleted_agent_rows, 2);
    assert_eq!(result.deleted_directories, vec![JsString::from(expired.clone())]);
    assert!(!std::path::Path::new(&expired).exists());
    assert!(std::path::Path::new(&recent).exists());
    let rows = [
        ("expired", "bash_expired"),
        ("missing", "bash_missing"),
        ("recent", "bash_recent"),
    ];
    for (session_name, agent_id) in rows {
        let session_path = std::path::Path::new(&fixture.root)
            .join("sessions/project")
            .join(format!("{session_name}.jsonl"));
        let row = pi_coding_agent::core::session_control_db::read_multi_agent_agent(
            &fixture.control_db_path,
            session_path.to_str().expect("UTF-8 session path"),
            agent_id,
        )
        .expect("read agent row");
        assert_eq!(row.is_some(), session_name == "recent");
    }
}

#[test]
fn repin_cleanup_matches_source_and_cross_reads_agent_row_deletions() {
    let source_fixture = fixture();
    let rust_fixture = fixture();
    let source_paths = persist_cleanup_retention_rows(&source_fixture, "source");
    let rust_paths = persist_cleanup_retention_rows(&rust_fixture, "rust");

    let mut source_cleanup = oracle::TsOracle::spawn(
        "detached-job-cleanup-oracle.ts",
        "packages/coding-agent/src/core/detached-job-cleanup.ts",
    );
    let expected = source_cleanup.request(&json!({
        "id": 1,
        "mode": "direct",
        "database": source_fixture.control_db_path,
        "artifactRoot": source_fixture.root,
        "now": now_millis(),
        "paths": [],
    }));
    assert_eq!(expected["ok"], json!(true), "{expected:?}");
    assert_eq!(expected["output"]["deletedAgentRows"], json!(2));
    assert_eq!(expected["output"]["deletedDirectories"], json!([source_paths.0]));
    assert_eq!(expected["output"]["errors"], json!([]));
    for (session_name, agent_id) in [
        ("source-expired", "source_expired"),
        ("source-missing", "source_missing"),
    ] {
        let session_path = std::path::Path::new(&source_fixture.root)
            .join("sessions/project")
            .join(format!("{session_name}.jsonl"));
        assert!(
            pi_coding_agent::core::session_control_db::read_multi_agent_agent(
                &source_fixture.control_db_path,
                session_path.to_str().expect("UTF-8 session path"),
                agent_id,
            )
            .expect("read source-cleaned agent")
            .is_none()
        );
    }

    let actual = cleanup(&rust_fixture);
    assert_eq!(actual.deleted_agent_rows, 2);
    assert_eq!(actual.deleted_directories, vec![JsString::from(rust_paths.0.clone())]);
    assert_eq!(json!(actual.deleted_bytes), expected["output"]["deletedBytes"]);
    assert_eq!(json!(actual.retained_bytes), expected["output"]["retainedBytes"]);
    assert_eq!(json!(actual.errors), expected["output"]["errors"]);

    let mut source_reader = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let read_back = source_reader.request(&json!({
        "id": 2,
        "steps": [
            {"op": "call", "args": ["readMultiAgentAgent", [
                rust_fixture.control_db_path,
                rust_paths.1,
                "rust_expired"
            ]]},
            {"op": "call", "args": ["readMultiAgentAgent", [
                rust_fixture.control_db_path,
                rust_paths.2,
                "rust_missing"
            ]]},
            {"op": "call", "args": ["readMultiAgentAgent", [
                rust_fixture.control_db_path,
                rust_paths.3,
                "rust_recent"
            ]]}
        ]
    }));
    assert_eq!(read_back["ok"], json!(true), "{read_back:?}");
    assert_eq!(read_back["output"][0]["value"], json!(null));
    assert_eq!(read_back["output"][1]["value"], json!(null));
    assert_eq!(read_back["output"][2]["value"]["lifecycle"], json!("completed"));
}

#[test]
fn repin_prunes_expired_foreground_jobs_in_agent_and_session_roots() {
    let fixture = fixture();
    let now = fixture_system_now();
    let expired_bash = create_foreground_artifact(
        std::path::Path::new(&fixture.root),
        "bash_expired",
        Some(now - Duration::from_secs(25 * 60 * 60)),
        None,
    );
    let session_directory = std::path::Path::new(&fixture.root).join("sessions/--project--");
    let expired_pyrun = create_foreground_artifact(
        &session_directory,
        "pyrun_expired",
        Some(now - Duration::from_secs(25 * 60 * 60)),
        None,
    );
    let recent_pyrun = create_foreground_artifact(
        &session_directory,
        "pyrun_recent",
        Some(now - Duration::from_secs(2 * 60 * 60)),
        None,
    );
    let running_bash = create_foreground_artifact(std::path::Path::new(&fixture.root), "bash_running", None, None);

    let result = cleanup(&fixture);

    let mut deleted = result.deleted_directories;
    deleted.sort();
    let mut expected = vec![expired_bash.clone(), expired_pyrun.clone()]
        .into_iter()
        .map(|path| JsString::from(path.to_string_lossy().into_owned()))
        .collect::<Vec<_>>();
    expected.sort();
    assert_eq!(deleted, expected);
    assert!(result.errors.is_empty());
    assert_eq!(result.deleted_agent_rows, 0);
    assert!(!expired_bash.exists());
    assert!(!expired_pyrun.exists());
    assert!(recent_pyrun.exists());
    assert!(running_bash.exists());
}

fn backdate_job(path: &std::path::Path, at: SystemTime) {
    for name in ["launch.json", "output.log"] {
        fs::File::open(path.join(name))
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(at))
            .unwrap();
    }
    fs::File::open(path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(at))
        .unwrap();
}

#[test]
fn repin5_prunes_only_expired_unowned_orphan_job_directories() {
    let fixture = fixture();
    let root = std::path::Path::new(&fixture.root);
    let sessions = root.join("sessions/--project--");
    let now = SystemTime::now();
    let old = now - Duration::from_secs(25 * 3600);
    let recent = now - Duration::from_secs(2 * 3600);
    let expired = create_foreground_artifact(&sessions, "pyrun_orphan_old", None, None);
    backdate_job(&expired, old);
    let recent_orphan = create_foreground_artifact(&sessions, "pyrun_orphan_new", None, None);
    backdate_job(&recent_orphan, recent);
    let recently_written = create_foreground_artifact(&sessions, "pyrun_orphan_written", None, None);
    backdate_job(&recently_written, old);
    fs::File::open(recently_written.join("output.log"))
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(recent))
        .unwrap();
    let owned = create_foreground_artifact(root, "bash_owned", None, None);
    backdate_job(&owned, old);
    let timestamp = pi_coding_agent::utils::iso_time::now_iso_string();
    let agent = json!({"id":"bash_owned","agentType":"background","displayName":"Bash command","lifecycle":"running","revision":1,"createdAt":timestamp,"updatedAt":timestamp,"cwd":fixture.root,"permission":{"narrowed":true,"policy":"on-request"},"detached":true});
    bootstrap_multi_agent_agent(
        &fixture.control_db_path,
        root.join("session.jsonl").to_str().unwrap(),
        &"bash_owned".into(),
        &agent,
    )
    .unwrap();
    let mut source = oracle::TsOracle::spawn(
        "detached-job-cleanup-oracle.ts",
        "packages/coding-agent/src/core/detached-job-cleanup.ts",
    );
    let now = now.duration_since(UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0;
    let expected = source.request(&json!({"id":75,"mode":"direct","database":fixture.control_db_path,"artifactRoot":fixture.root,"now":now,"paths":[]}));
    assert_eq!(expected["ok"], json!(true));
    assert_eq!(
        expected["output"]["deletedDirectories"],
        json!([expired.to_str().unwrap()])
    );
    assert!(!expired.exists());
    let recreated = create_foreground_artifact(&sessions, "pyrun_orphan_old", None, None);
    backdate_job(&recreated, old);
    let actual = cleanup_detached_job_artifacts(
        &fixture.control_db_path.into(),
        &DetachedJobCleanupOptions {
            artifact_root: fixture.root.into(),
            now: Some(now),
            on_directory_quarantined: None,
        },
    )
    .unwrap();
    assert_eq!(
        json!({"deletedAgentRows":actual.deleted_agent_rows,"deletedBytes":actual.deleted_bytes,"deletedDirectories":actual.deleted_directories,"errors":actual.errors,"retainedBytes":actual.retained_bytes}),
        expected["output"]
    );
    assert!(!recreated.exists());
    assert!(recent_orphan.exists() && recently_written.exists() && owned.exists());
}

#[test]
fn repin_keeps_expired_foreground_job_with_a_live_file_reference() {
    let fixture = fixture();
    let directory = create_foreground_artifact(
        std::path::Path::new(&fixture.root),
        "bash_live",
        Some(fixture_system_now() - Duration::from_secs(25 * 60 * 60)),
        None,
    );
    let held_output = fs::File::open(directory.join("output.log")).expect("open live output");

    let result = cleanup(&fixture);

    assert!(result.deleted_directories.is_empty());
    assert!(directory.exists());
    drop(held_output);
}

#[test]
fn repin_applies_the_two_gib_cap_to_recent_foreground_jobs_oldest_first() {
    let fixture = fixture();
    let now = fixture_system_now();
    let parent = std::path::Path::new(&fixture.root);
    let oldest = create_foreground_artifact(
        parent,
        "bash_oldest",
        Some(now - Duration::from_secs(3 * 60 * 60)),
        Some(1_181_116_007),
    );
    let newest = create_foreground_artifact(
        parent,
        "bash_newest",
        Some(now - Duration::from_secs(2 * 60 * 60)),
        Some(1_181_116_007),
    );

    let result = cleanup(&fixture);

    assert_eq!(result.deleted_directories.len(), 1);
    assert_eq!(
        result.deleted_directories[0],
        JsString::from(oldest.to_string_lossy().into_owned())
    );
    assert!(!oldest.exists());
    assert!(newest.exists());
}

#[test]
fn repin_prunes_thousands_of_expired_foreground_jobs_in_one_pass() {
    let fixture = fixture();
    let parent = std::path::Path::new(&fixture.root);
    let completed_at = fixture_system_now() - Duration::from_secs(48 * 60 * 60);
    let mut directories = Vec::with_capacity(3_000);
    for index in 0..3_000 {
        directories.push(create_foreground_artifact(
            parent,
            &format!("bash_backlog_{index}"),
            Some(completed_at),
            None,
        ));
    }
    let started = std::time::Instant::now();

    let result = cleanup(&fixture);

    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(result.errors.is_empty());
    assert_eq!(result.deleted_directories.len(), directories.len());
    assert!(directories.iter().all(|directory| !directory.exists()));
}

fn persist_cleanup_retention_rows(fixture: &Fixture, prefix: &str) -> (String, String, String, String) {
    let expired_id = format!("{prefix}_expired");
    let missing_id = format!("{prefix}_missing");
    let recent_id = format!("{prefix}_recent");
    let expired = persist_artifact(
        fixture,
        &format!("{prefix}-expired"),
        &expired_id,
        "completed",
        TERMINAL_25_HOURS_AGO,
        None,
    );
    let missing = persist_artifact(
        fixture,
        &format!("{prefix}-missing"),
        &missing_id,
        "failed",
        TERMINAL_25_HOURS_AGO,
        None,
    );
    fs::remove_dir_all(missing).expect("remove stale artifact directory");
    persist_artifact(
        fixture,
        &format!("{prefix}-recent"),
        &recent_id,
        "completed",
        TERMINAL_2_HOURS_AGO,
        None,
    );
    let session_path = |session_name: &str| {
        std::path::Path::new(&fixture.root)
            .join("sessions/project")
            .join(format!("{prefix}-{session_name}.jsonl"))
            .to_string_lossy()
            .into_owned()
    };
    (
        expired,
        session_path("expired"),
        session_path("missing"),
        session_path("recent"),
    )
}
