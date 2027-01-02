//! `core/detached-job-cleanup.ts` behavioral tests.

use std::fs;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pi_coding_agent::core::detached_job_cleanup::{
    DetachedJobCleanupOptions, cleanup_detached_job_artifacts, start_detached_job_artifact_cleanup,
};
use pi_coding_agent::core::session_control_db::{
    WritableSessionMetadata, bootstrap_multi_agent_agent, write_session_metadata,
};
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

#[cfg(target_os = "linux")]
#[test]
fn removes_recent_bridge_files_of_ended_jobs_and_keeps_those_of_a_running_job() {
    use pi_coding_agent::core::runtime_process::read_process_identity;

    const BRIDGE_FILES: [&str; 2] = ["foreground-bridge-requests.jsonl", "foreground-bridge-responses.jsonl"];
    let fixture = fixture();
    let project = std::path::Path::new(&fixture.root).join("sessions").join("project");
    let alive = read_process_identity(std::process::id()).unwrap();
    let mut dead = alive.clone();
    dead.start_time_ticks += 1;
    let create_job = |job_id: &str, completed_at, runner: Option<_>| {
        let directory = create_foreground_artifact(&project, job_id, completed_at, None);
        if let Some(runner) = runner {
            let manifest = json!({"runnerProcessIdentity": json::to_value(runner).unwrap()});
            fs::write(directory.join("launch.json"), json::stringify_lossless(&manifest)).unwrap();
        }
        for name in BRIDGE_FILES {
            fs::write(directory.join(name), "dummy value without a known format\n").unwrap();
        }
        directory
    };
    let finished = create_job("finished", Some(fixture_system_now()), None);
    let killed = create_job("killed", None, Some(&dead));
    let running = create_job("running", None, Some(&alive));

    let result = cleanup(&fixture);

    assert!(result.errors.is_empty(), "{:?}", result.errors);
    for name in BRIDGE_FILES {
        assert!(!finished.join(name).exists());
        assert!(!killed.join(name).exists());
        assert!(running.join(name).exists());
    }
    assert!(finished.join("output.log").exists() && killed.join("output.log").exists());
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
            artifact_root: fixture.root.into(),
            now: Some(now_millis()),
            on_directory_quarantined: Some(&|path| {
                quarantined.lock().expect("quarantine").push(path.to_owned());
            }),
        },
    )
    .expect("cleanup");
    assert_eq!(result.deleted_directories, vec![JsString::from(directory)]);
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

fn backdate_tree(directory: &std::path::Path, at: SystemTime) {
    for entry in fs::read_dir(directory).expect("job directory") {
        let path = entry.expect("entry").path();
        fs::File::open(&path)
            .expect("job file")
            .set_times(fs::FileTimes::new().set_modified(at))
            .expect("backdate file");
    }
    fs::File::open(directory)
        .expect("job directory handle")
        .set_times(fs::FileTimes::new().set_modified(at))
        .expect("backdate directory");
}

#[test]
fn an_expired_orphan_job_directory_is_pruned_even_when_another_session_has_the_same_job_id() {
    let fixture = fixture();
    let expired = fixture_system_now() - Duration::from_secs(25 * 60 * 60);
    // The deleted session left `bash_1` without a completion marker or a control row.
    let orphan = create_foreground_artifact(std::path::Path::new(&fixture.root), "bash_1", None, None);
    backdate_tree(&orphan, expired);
    // Another session owns its own `bash_1`, and this session still owns `bash_2`.
    persist_artifact(
        &fixture,
        "2026-11-02T00-00-00-000Z_other",
        "bash_1",
        "running",
        RECENT_AT,
        None,
    );
    let session_name = orphan
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let owned = persist_artifact(&fixture, &session_name, "bash_2", "running", RECENT_AT, None);
    backdate_tree(std::path::Path::new(&owned), expired);

    let result = cleanup(&fixture);

    assert_eq!(
        result.deleted_directories,
        vec![JsString::from(orphan.to_string_lossy().into_owned())],
        "only the unowned orphan is pruned"
    );
    assert!(
        exists_sync(&JsString::from(owned.as_str())),
        "a job with its own session's row stays"
    );
}

fn register_session(fixture: &Fixture, session_path: &std::path::Path) {
    let metadata = WritableSessionMetadata {
        session_path: session_path.to_str().expect("utf-8 test path").into(),
        id: "moved".into(),
        cwd: "/work".into(),
        name: None,
        parent_session_path: None,
        archived_at: None,
        is_archived: Some(false),
        is_subagent: Some(false),
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: RECENT_AT.into(),
        modified_at: RECENT_AT.into(),
        message_count: 1,
        first_message: "first".into(),
    };
    write_session_metadata(fixture.control_db_path.as_str(), &metadata).expect("write session metadata");
}

#[test]
fn expired_jobs_of_a_moved_history_are_pruned_and_its_transcripts_stay() {
    let fixture = fixture();
    // A project move puts the history next to the agent directory, not inside it.
    let project = tempfile::tempdir().expect("project dir");
    let history = project.path().join(".pi-move-584f536b");
    let expired_at = fixture_system_now() - Duration::from_secs(25 * 60 * 60);
    let recent_at = fixture_system_now() - Duration::from_secs(60 * 60);
    let expired = create_foreground_artifact(&history, "expired", Some(expired_at), None);
    let recent = create_foreground_artifact(&history, "recent", Some(recent_at), None);
    let in_use = create_foreground_artifact(&history, "in-use", Some(expired_at), None);
    let _open_log = fs::File::open(in_use.join("output.log")).expect("open log");
    let transcript = history.join("2026-11-01T00-00-00-000Z_session.jsonl");
    fs::write(&transcript, "{}\n").expect("transcript");
    register_session(&fixture, &transcript);

    let result = cleanup(&fixture);

    assert_eq!(
        result.deleted_directories,
        vec![JsString::from(expired.to_string_lossy().into_owned())]
    );
    assert!(!expired.exists());
    assert!(recent.exists(), "a job younger than 24 hours stays");
    assert!(in_use.exists(), "a job that a live process uses stays");
    assert!(transcript.exists());
}

/// Maintenance, 2026-12-26: a project over the limit has a build that runs for more than 24 hours.
#[test]
fn a_running_job_of_a_moved_history_stays_when_the_project_is_over_the_two_gib_cap() {
    // The two running jobs alone exceed the cap; the test sandbox allows no larger file.
    const OVER_CAP: Option<u64> = Some(2 * 1024 * 1024 * 1024);
    let fixture = fixture();
    let project = tempfile::tempdir().expect("project dir");
    let history = project.path().join(".pi-move-584f536b");
    let old = fixture_system_now() - Duration::from_secs(30 * 60 * 60);
    let transcript = history.join("2026-11-01T00-00-00-000Z_session.jsonl");
    // A background job has a control row; a foreground job has only its live process.
    let background = persist_artifact_in_root(
        &fixture,
        &transcript,
        &history,
        ArtifactDetails {
            session_name: "2026-11-01T00-00-00-000Z_session",
            job_id: "background",
            lifecycle: "running",
            updated_at: EXPIRED_AT,
            size: OVER_CAP,
        },
    );
    let background = std::path::PathBuf::from(background);
    let foreground = create_foreground_artifact(&history, "foreground", None, OVER_CAP);
    let finished = create_foreground_artifact(
        &history,
        "finished",
        Some(fixture_system_now() - Duration::from_secs(60 * 60)),
        OVER_CAP,
    );
    backdate_tree(&background, old);
    backdate_tree(&foreground, old);
    let _live_log = fs::File::open(foreground.join("output.log")).expect("open log");
    register_session(&fixture, &transcript);

    let result = cleanup(&fixture);

    assert_eq!(
        result.deleted_directories,
        vec![JsString::from(finished.to_string_lossy().into_owned())],
        "the limit removes only the finished job"
    );
    assert!(background.join("output.log").exists());
    assert!(foreground.join("output.log").exists());
}

#[test]
fn a_deletion_that_a_process_exit_interrupted_is_finished_by_the_next_cleanup() {
    let fixture = fixture();
    let expired_at = fixture_system_now() - Duration::from_secs(25 * 60 * 60);
    let rename_to_quarantine = |job_id: &str| {
        let job = create_foreground_artifact(std::path::Path::new(&fixture.root), job_id, Some(expired_at), None);
        let quarantine = job.with_file_name(format!(".cleanup-{job_id}-0f8fad5b-d9cb-469f-a165-70867728950e"));
        fs::rename(&job, &quarantine).expect("interrupted deletion");
        (job, quarantine)
    };
    let (_, unused) = rename_to_quarantine("unused");
    let (in_use, in_use_quarantine) = rename_to_quarantine("in-use");
    let _live_log = fs::File::open(in_use_quarantine.join("output.log")).expect("open log");

    let result = cleanup(&fixture);

    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert!(!unused.exists());
    assert!(
        in_use.exists(),
        "a directory that a live process uses gets its name back"
    );
}

#[tokio::test]
async fn a_second_cleanup_within_ten_minutes_does_not_read_the_job_directories_again() {
    let fixture = fixture();
    let expired = fixture_system_now() - Duration::from_secs(25 * 60 * 60);
    let add_expired_job = |job_id| {
        let job = create_foreground_artifact(std::path::Path::new(&fixture.root), job_id, None, None);
        backdate_tree(&job, expired);
        job
    };
    let start = || {
        start_detached_job_artifact_cleanup(
            &fixture.control_db_path.as_str().into(),
            Some(&fixture.root.as_str().into()),
            Some(now_millis()),
        )
        .expect("start cleanup")
    };

    let first = add_expired_job("bash_1");
    // The receiver resolves when the cleanup thread drops its sender.
    let _ = start().await;
    assert!(!first.exists());

    let second = add_expired_job("bash_2");
    let _ = start().await;
    assert!(second.exists());
}
