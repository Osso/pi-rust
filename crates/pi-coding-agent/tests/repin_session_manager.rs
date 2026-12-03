use super::repin_storage_history as oracle;

use pi_agent_core::agent::AgentMessage;
use pi_coding_agent::config::{get_sessions_dir, get_user_state_root};
use pi_coding_agent::core::session_control_db::{
    WritableSessionMetadata, archive_session, get_control_db_path, read_session_metadata, write_session_metadata,
};
use pi_coding_agent::core::session_manager::{
    SessionInfo, SessionManager, SessionManagerError, SetMetadataControlDbPathOptions,
};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::fs;

fn source() -> oracle::TsOracle {
    oracle::TsOracle::spawn(
        "session-manager-repin-oracle.mts",
        "packages/coding-agent/src/core/session-manager.ts",
    )
}

#[derive(Default)]
struct SessionRootCleanup {
    files: Vec<std::path::PathBuf>,
    directories: Vec<std::path::PathBuf>,
}

impl Drop for SessionRootCleanup {
    fn drop(&mut self) {
        for path in &self.files {
            let _ = fs::remove_file(path);
        }
        for path in &self.directories {
            let _ = fs::remove_dir_all(path);
        }
    }
}

fn write_session_header(path: &std::path::Path, id: &str, cwd: &str) {
    let header = json!({
        "type":"session","version":3,"id":id,
        "timestamp":"2026-08-03T00:00:00.000Z","cwd":cwd
    });
    fs::write(path, format!("{}\n", serde_json::to_string(&header).unwrap())).unwrap();
}

fn source_with_state_root(state_root: &str) -> oracle::TsOracle {
    oracle::TsOracle::spawn_with_environment(
        "session-manager-repin-oracle.mts",
        "packages/coding-agent/src/core/session-manager.ts",
        &[("PI_CODING_AGENT_STATE_DIR", state_root.into())],
    )
}

fn call(ts: &mut oracle::TsOracle, request: Value) -> Value {
    let response = ts.request(&request);
    assert_eq!(response["ok"], true, "{response}");
    response["output"].clone()
}

fn native_error(error: SessionManagerError) -> Value {
    match error.native_error() {
        Some(native) => native.value().to_serde().unwrap(),
        None => json!({"name":error.name(), "message":error.message()}),
    }
}

fn user(text: &str) -> AgentMessage {
    serde_json::from_value(json!({"role":"user","content":text,"timestamp":1})).unwrap()
}

fn created(ts: &mut oracle::TsOracle, dir: &str, id: &str) -> String {
    let out = call(
        ts,
        json!({"id":1,"mode":"create","cwd":dir,"dir":dir,"sessionId":id,
        "commands":[{"op":"user","text":"original"},{"op":"persist"}]}),
    );
    let header = &out["state"]["header"];
    let timestamp = header["timestamp"].as_str().unwrap().replace([':', '.'], "-");
    format!("{dir}/{timestamp}_{id}.jsonl")
}

fn message_texts(messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .map(|message| {
            let content = &message["content"];
            content
                .as_str()
                .or_else(|| content.as_array()?.first()?.get("text")?.as_str())
                .expect("expected a text message")
                .to_owned()
        })
        .collect()
}

fn write_compacted_session(dir: &str, name: &str) -> String {
    let path = format!("{dir}/{name}.jsonl");
    let records = [
        json!({"type":"session","version":3,"id":"session-1","timestamp":"2025-01-01T00:00:00Z","cwd":dir}),
        json!({"type":"message","id":"old-1","parentId":null,"timestamp":"2025-01-01T00:00:01Z","message":{"role":"user","content":"Original request","timestamp":1}}),
        json!({"type":"message","id":"old-2","parentId":"old-1","timestamp":"2025-01-01T00:00:02Z","message":{"role":"assistant","content":[{"type":"text","text":"Original reply"}],"timestamp":2}}),
        json!({"type":"message","id":"kept-1","parentId":"old-2","timestamp":"2025-01-01T00:00:03Z","message":{"role":"user","content":"Retained request","timestamp":3}}),
        json!({"type":"message","id":"kept-2","parentId":"kept-1","timestamp":"2025-01-01T00:00:04Z","message":{"role":"assistant","content":[{"type":"text","text":"Retained reply"}],"timestamp":4}}),
        json!({"type":"compaction","id":"compaction-1","parentId":"kept-2","timestamp":"2025-01-01T00:00:05Z","summary":"summary","firstKeptEntryId":"kept-1","tokensBefore":1000}),
        json!({"type":"message","id":"after-1","parentId":"compaction-1","timestamp":"2025-01-01T00:00:06Z","message":{"role":"user","content":"After compaction","timestamp":6}}),
    ];
    let content = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&path, format!("{content}\n")).unwrap();
    path
}

fn write_active_slice_metadata_session(dir: &str, extension_only: bool) -> String {
    let path = format!("{dir}/active-slice.jsonl");
    let timestamp = "1970-01-01T00:00:00.000Z";
    let user_entry = |id: &str, parent_id: Value, content: &str, time: i64| {
        let mut message = json!({"role":"user","content":content,"timestamp":time});
        if extension_only {
            message["inputSource"] = json!("extension");
        }
        json!({"type":"message","id":id,"parentId":parent_id,"timestamp":timestamp,"message":message})
    };
    let assistant_entry = |id: &str, parent_id: &str, time: i64| {
        json!({"type":"message","id":id,"parentId":parent_id,"timestamp":timestamp,"message":{
            "role":"assistant","content":[{"type":"text","text":"Reply"}],"api":"openai-responses",
            "provider":"openai","model":"test","usage":{"input":0,"output":0,"cacheRead":0,
            "cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
            "stopReason":"stop","timestamp":time
        }})
    };
    let records = [
        json!({"type":"session","version":3,"id":"slice-metadata","timestamp":timestamp,"cwd":dir}),
        user_entry("old-user", Value::Null, "Original request", 1000),
        assistant_entry("old-assistant", "old-user", 9000),
        user_entry("inactive-user", json!("old-assistant"), "Inactive request", 2000),
        assistant_entry("inactive-assistant", "inactive-user", 3000),
        json!({"type":"label","id":"old-label","parentId":"old-assistant","timestamp":timestamp,"targetId":"old-user","label":"Old"}),
        user_entry("kept-user", json!("old-label"), "Retained request", 4000),
        assistant_entry("kept-assistant", "kept-user", 5000),
        json!({"type":"compaction","id":"compaction","parentId":"kept-assistant","timestamp":timestamp,
            "summary":"Earlier conversation","firstKeptEntryId":"kept-user","tokensBefore":100}),
        user_entry("after-user", json!("compaction"), "After compaction", 6000),
        assistant_entry("after-assistant", "after-user", 7000),
    ];
    let content = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&path, format!("{content}\n")).unwrap();
    path
}

fn write_compaction_summary_session(dir: &str, cwd: &str) -> String {
    let path = format!("{dir}/compaction-summary.jsonl");
    let timestamp = "2025-01-01T00:00:00.000Z";
    let user_entry = |id: &str, parent_id: Value, content: &str, time: i64| {
        json!({"type":"message","id":id,"parentId":parent_id,"timestamp":timestamp,"message":{
            "role":"user","content":content,"timestamp":time
        }})
    };
    let assistant_entry = |id: &str, parent_id: &str, time: i64| {
        json!({"type":"message","id":id,"parentId":parent_id,"timestamp":timestamp,"message":{
            "role":"assistant","content":[{"type":"text","text":"Reply"}],"api":"openai-responses",
            "provider":"openai","model":"test","usage":{"input":0,"output":0,"cacheRead":0,
            "cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
            "stopReason":"stop","timestamp":time
        }})
    };
    let records = [
        json!({"type":"session","version":3,"id":"compaction-session","timestamp":timestamp,"cwd":cwd}),
        user_entry("old-user", Value::Null, "old question", 1000),
        assistant_entry("old-answer", "old-user", 2000),
        user_entry("inactive-user", json!("old-answer"), "inactive branch", 3000),
        assistant_entry("inactive-answer", "inactive-user", 4000),
        user_entry("kept-user", json!("old-answer"), "kept question", 5000),
        assistant_entry("kept-answer", "kept-user", 6000),
        json!({"type":"compaction","id":"compaction","parentId":"kept-answer","timestamp":timestamp,
            "summary":"original summary","firstKeptEntryId":"kept-user","tokensBefore":42000}),
        user_entry("new-user", json!("compaction"), "new question", 7000),
        assistant_entry("new-answer", "new-user", 8000),
    ];
    let content = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&path, format!("{content}\n")).unwrap();
    path
}

fn append_cwd_changed_entry(path: &str, previous_cwd: &str, cwd: &str) {
    let content = fs::read_to_string(path).unwrap();
    let entry = json!({
        "type":"custom_message","id":"cwd-change","parentId":"new-answer",
        "timestamp":"2025-01-01T00:00:00.000Z","customType":"cwd_changed",
        "content":format!("Working directory changed to {cwd}."),"display":true,
        "details":{"previousCwd":previous_cwd,"cwd":cwd}
    });
    fs::write(path, format!("{content}{}\n", serde_json::to_string(&entry).unwrap())).unwrap();
}

fn session_records(bytes: &str) -> Vec<Value> {
    bytes
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn relative_path(from: &std::path::Path, to: &std::path::Path) -> std::path::PathBuf {
    let from_components = from.components().collect::<Vec<_>>();
    let to_components = to.components().collect::<Vec<_>>();
    let common = from_components
        .iter()
        .zip(&to_components)
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = std::path::PathBuf::new();
    for _ in common..from_components.len() {
        relative.push("..");
    }
    for component in &to_components[common..] {
        relative.push(component.as_os_str());
    }
    relative
}

fn seeded_session_metadata(
    path: &str,
    id: &str,
    cwd: &str,
    count: i64,
    first_message: &str,
    modified_at: &str,
) -> WritableSessionMetadata {
    WritableSessionMetadata {
        session_path: path.into(),
        id: id.into(),
        cwd: cwd.into(),
        name: None,
        parent_session_path: None,
        archived_at: None,
        is_archived: None,
        is_subagent: None,
        subagent_name: None,
        model_provider: None,
        model_id: None,
        thinking_level: None,
        created_at: "1970-01-01T00:00:00.000Z".into(),
        modified_at: modified_at.into(),
        message_count: count,
        first_message: first_message.into(),
    }
}

fn assert_session_identities_match(context: &str, expected: &Value, actual: &[SessionInfo]) {
    let expected_sessions = expected["sessions"].as_array().unwrap();
    assert_eq!(
        actual.len(),
        expected_sessions.len(),
        "{context}: actual identities: {:?}; expected identities: {expected_sessions:?}",
        actual
            .iter()
            .map(|session| (session.id.to_utf8().unwrap(), session.path.to_utf8().unwrap()))
            .collect::<Vec<_>>()
    );
    for (actual, expected) in actual.iter().zip(expected_sessions) {
        assert_eq!(actual.id.to_utf8().unwrap(), expected["id"].as_str().unwrap());
        assert_eq!(actual.path.to_utf8().unwrap(), expected["path"].as_str().unwrap());
    }
}

fn user_at(text: &str, timestamp: i64) -> AgentMessage {
    serde_json::from_value(json!({"role":"user","content":text,"timestamp":timestamp})).unwrap()
}

fn assistant_at(timestamp: i64) -> AgentMessage {
    serde_json::from_value(json!({
        "role":"assistant","content":[{"type":"text","text":"Reply"}],"api":"openai-responses",
        "provider":"openai","model":"test","usage":{"input":0,"output":0,"cacheRead":0,
        "cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
        "stopReason":"stop","timestamp":timestamp
    }))
    .unwrap()
}

#[test]
fn active_slice_metadata_uses_whole_history_or_indexed_values_like_frozen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_str().unwrap();
    let mut ts = source();

    for (index, seeded, extension_only) in [(1, false, false), (2, false, true), (3, true, false)] {
        let source_dir = format!("{root}/source-{index}");
        let native_dir = format!("{root}/native-{index}");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&native_dir).unwrap();
        let source_path = write_active_slice_metadata_session(&source_dir, extension_only);
        let native_path = write_active_slice_metadata_session(&native_dir, extension_only);
        let source_db = format!("{source_dir}/control.sqlite");
        let native_db = format!("{native_dir}/control.sqlite");
        let mut commands = Vec::new();
        if seeded {
            let seeded_metadata = seeded_session_metadata(
                &source_path,
                "slice-metadata",
                &source_dir,
                18,
                "Indexed request",
                "1970-01-01T00:00:12.000Z",
            );
            commands.push(json!({"op":"seedMetadata","path":source_db,"text":serde_json::to_string(&serde_json::to_value(&seeded_metadata).unwrap()).unwrap()}));
            write_session_metadata(
                &native_db,
                &seeded_session_metadata(
                    &native_path,
                    "slice-metadata",
                    &native_dir,
                    18,
                    "Indexed request",
                    "1970-01-01T00:00:12.000Z",
                ),
            )
            .unwrap();
        }
        commands.push(json!({"op":"db","path":source_db}));
        commands.push(json!({"op":"user","text":"New request","timestamp":8000}));
        commands.push(json!({"op":"assistant","text":"Reply","timestamp":10000}));
        let first_metadata_index = commands.len();
        commands.push(json!({"op":"metadata"}));
        if seeded {
            commands.push(json!({"op":"branch","target":"old-user"}));
            commands.push(json!({"op":"user","text":"Branched request","timestamp":11000}));
            commands.push(json!({"op":"metadata"}));
        }

        let expected = call(
            &mut ts,
            json!({"id":index,"mode":"open","path":source_path,"cwd":source_dir,"commands":commands}),
        );
        let mut manager = SessionManager::open(&native_path.as_str().into(), None, None).unwrap();
        manager
            .set_metadata_control_db_path(
                Some(&native_db.as_str().into()),
                SetMetadataControlDbPathOptions::default(),
            )
            .unwrap();
        manager.append_message(user_at("New request", 8000)).unwrap();
        manager.append_message(assistant_at(10000)).unwrap();

        let expected_metadata = &expected["results"][first_metadata_index];
        let actual_metadata = read_session_metadata(&native_db, &native_path).unwrap().unwrap();
        let actual_json = serde_json::to_value(actual_metadata).unwrap();
        for field in ["messageCount", "firstMessage", "modifiedAt"] {
            assert_eq!(
                actual_json[field], expected_metadata[field],
                "seeded={seeded}, extension_only={extension_only}, field={field}"
            );
        }

        if seeded {
            manager.branch(&"old-user".into()).unwrap();
            manager.append_message(user_at("Branched request", 11000)).unwrap();
            let expected_metadata = expected["results"].as_array().unwrap().last().unwrap();
            let actual_metadata = read_session_metadata(&native_db, &native_path).unwrap().unwrap();
            let actual_json = serde_json::to_value(actual_metadata).unwrap();
            for field in ["messageCount", "firstMessage", "modifiedAt"] {
                assert_eq!(
                    actual_json[field], expected_metadata[field],
                    "branch result field={field}"
                );
            }
        }
    }
}

#[test]
fn metadata_listings_resolve_noncanonical_session_directory_scopes_like_frozen() {
    let current_dir = std::env::current_dir().unwrap();
    let mut ts = source();

    for (index, relative_scope) in [(1, true), (2, false)] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_str().unwrap();
        let directory = tmp.path().join("sessions");
        let session_dir = if relative_scope {
            format!("./{}", relative_path(&current_dir, &directory).display())
        } else {
            format!("{}/.", directory.display())
        };
        let project = directory.join("project");
        fs::create_dir_all(&project).unwrap();
        let source_db = format!("{root}/source.sqlite");
        let native_db = format!("{root}/native.sqlite");
        let source_db_value = JsString::from(source_db.as_str());
        let native_db_value = JsString::from(native_db.as_str());
        let session_dir_value = JsString::from(session_dir.as_str());
        let project_path = project.to_str().unwrap();
        let project_value = JsString::from(project_path);
        let mut manager = SessionManager::create(&project_value, Some(&session_dir_value), None).unwrap();
        manager.append_message(user_at("Scope regression", 1)).unwrap();
        manager.append_message(assistant_at(2)).unwrap();
        let session_path = manager.get_session_file().unwrap().clone();
        let session_id = manager.get_session_id().clone();
        let metadata = seeded_session_metadata(
            session_path.to_utf8().unwrap().as_str(),
            session_id.to_utf8().unwrap().as_str(),
            project.to_str().unwrap(),
            2,
            "Scope regression",
            "2026-01-01T00:00:02.000Z",
        );
        write_session_metadata(&source_db_value, &metadata).unwrap();
        write_session_metadata(&native_db_value, &metadata).unwrap();

        let expected_plain = call(
            &mut ts,
            json!({"id":index*10,"mode":"list","cwd":project_path,"dir":session_dir.clone()}),
        );
        assert_session_identities_match(
            "relative list",
            &expected_plain,
            &SessionManager::list(&project_value, Some(&session_dir_value), None, None).unwrap(),
        );
        let expected_indexed = call(
            &mut ts,
            json!({"id":index*10+1,"mode":"list","cwd":project_path,"dir":session_dir.clone(),"controlDbPath":source_db.clone()}),
        );
        assert_session_identities_match(
            "indexed list",
            &expected_indexed,
            &SessionManager::list(&project_value, Some(&session_dir_value), None, Some(&native_db_value)).unwrap(),
        );
        let expected_all = call(
            &mut ts,
            json!({"id":index*10+2,"mode":"listAll","cwd":project_path,"dir":session_dir.clone(),"controlDbPath":source_db.clone()}),
        );
        assert_session_identities_match(
            "indexed listAll",
            &expected_all,
            &SessionManager::list_all(Some(&session_dir_value), None, Some(&native_db_value)).unwrap(),
        );

        archive_session(&source_db_value, &session_path).unwrap();
        archive_session(&native_db_value, &session_path).unwrap();
        let expected_archived = call(
            &mut ts,
            json!({"id":index*10+3,"mode":"listArchived","cwd":project_path,"dir":session_dir.clone(),"controlDbPath":source_db.clone()}),
        );
        assert_session_identities_match(
            "archived list",
            &expected_archived,
            &SessionManager::list_archived(Some(&session_dir_value), Some(&native_db_value)).unwrap(),
        );
        let expected_active = call(
            &mut ts,
            json!({"id":index*10+4,"mode":"listAll","cwd":project_path,"dir":session_dir,"controlDbPath":source_db}),
        );
        assert_session_identities_match(
            "post-archive listAll",
            &expected_active,
            &SessionManager::list_all(Some(&session_dir_value), None, Some(&native_db_value)).unwrap(),
        );
    }
}

#[test]
fn relative_session_directory_lifecycle_resolves_like_frozen() {
    use pi_coding_agent::core::session_manager::{NewSessionOptions, find_most_recent_session};

    let current_dir = std::env::current_dir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let sessions_dir = temp.path().join("sessions");
    let project_dir = temp.path().join("project");
    fs::create_dir_all(&project_dir).unwrap();
    let relative_dir = format!("./{}", relative_path(&current_dir, &sessions_dir).display());
    let relative_fork_dir = format!("{relative_dir}/forks");
    let cwd = project_dir.to_string_lossy().into_owned();
    let cwd_value = JsString::from(cwd.as_str());
    let relative_dir_value = JsString::from(relative_dir.as_str());
    let mut ts = source();
    let created = call(
        &mut ts,
        json!({"id":1,"mode":"create","cwd":cwd,"dir":relative_dir,
            "sessionId":"relative-source","commands":[{"op":"user","text":"relative root"}]}),
    );
    let source_path = created["state"]["path"].as_str().unwrap().to_owned();
    let expected_dir = std::path::Path::new(&source_path)
        .parent()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let expected_recent = call(&mut ts, json!({"id":2,"mode":"recent","cwd":cwd,"dir":relative_dir}));
    let native_recent = find_most_recent_session(&relative_dir_value, Some(&cwd_value), None).unwrap();
    assert_eq!(serde_json::to_value(native_recent).unwrap(), expected_recent);

    let native_open =
        SessionManager::open(&JsString::from(source_path.as_str()), Some(&relative_dir_value), None).unwrap();
    assert_eq!(native_open.get_session_file().unwrap().to_utf8().unwrap(), source_path);
    assert_eq!(native_open.get_session_dir().to_utf8().unwrap(), expected_dir);

    let expected_continue = call(&mut ts, json!({"id":3,"mode":"continue","cwd":cwd,"dir":relative_dir}));
    let native_continue = SessionManager::continue_recent(&cwd_value, Some(&relative_dir_value)).unwrap();
    assert_eq!(
        native_continue.get_session_file().unwrap().to_utf8().unwrap(),
        expected_continue["state"]["path"].as_str().unwrap()
    );

    let expected_fork = call(
        &mut ts,
        json!({"id":4,"mode":"fork","path":source_path,"cwd":cwd,
            "dir":relative_fork_dir,"sessionId":"source-fork"}),
    );
    let native_fork = SessionManager::fork_from(
        &JsString::from(source_path.as_str()),
        &cwd_value,
        Some(&JsString::from(relative_fork_dir.as_str())),
        Some(NewSessionOptions {
            id: Some("native-fork".into()),
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    let expected_fork_dir = std::path::Path::new(expected_fork["state"]["path"].as_str().unwrap())
        .parent()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(native_fork.get_session_dir().to_utf8().unwrap(), expected_fork_dir);
}

#[cfg(unix)]
#[test]
fn default_session_discovery_follows_directory_links_and_ignores_file_links() {
    use std::os::unix::fs::symlink;

    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let private_root = home.parent().unwrap();
    let sessions_dir = std::path::PathBuf::from(get_sessions_dir().unwrap().to_utf8().unwrap());
    assert!(
        sessions_dir.starts_with(private_root),
        "refusing to modify non-test session root: {}",
        sessions_dir.display()
    );
    fs::create_dir_all(&sessions_dir).unwrap();

    let temp = tempfile::tempdir().unwrap();
    let tag = temp.path().file_name().unwrap().to_string_lossy();
    let linked_target = temp.path().join("linked-sessions");
    let regular_dir = sessions_dir.join(format!("--repin-regular-{tag}--"));
    let linked_alias = sessions_dir.join(format!("--repin-linked-{tag}--"));
    let broken_alias = sessions_dir.join(format!("--repin-broken-{tag}--"));
    let file_alias = sessions_dir.join(format!("--repin-file-{tag}--"));
    let file_target = temp.path().join("file-link-id.jsonl");
    let mut cleanup = SessionRootCleanup::default();
    cleanup
        .files
        .extend([linked_alias.clone(), broken_alias.clone(), file_alias.clone()]);
    cleanup.directories.push(regular_dir.clone());
    fs::create_dir_all(&linked_target).unwrap();
    fs::create_dir_all(&regular_dir).unwrap();
    let project = temp.path().join("project");
    fs::create_dir_all(&project).unwrap();
    let project_path = project.to_str().unwrap();
    write_session_header(&linked_target.join("linked-id.jsonl"), "linked-id", project_path);
    write_session_header(&regular_dir.join("regular-id.jsonl"), "regular-id", project_path);
    write_session_header(&file_target, "file-link-id", project_path);
    symlink(&linked_target, &linked_alias).unwrap();
    symlink(temp.path().join("missing-directory"), &broken_alias).unwrap();
    symlink(&file_target, &file_alias).unwrap();

    let mut ts = source();
    let expected = call(&mut ts, json!({"id":1,"mode":"listAll","cwd":project_path}));
    let expected_sessions = expected["sessions"].as_array().unwrap();
    let linked = expected_sessions
        .iter()
        .find(|session| session["id"] == "linked-id")
        .unwrap();
    assert_eq!(
        linked["path"],
        json!(linked_alias.join("linked-id.jsonl").to_string_lossy())
    );
    assert!(expected_sessions.iter().any(|session| session["id"] == "regular-id"));
    assert!(!expected_sessions.iter().any(|session| session["id"] == "file-link-id"));

    let mut progress = Vec::new();
    let native =
        SessionManager::list_all(None, Some(&mut |loaded, total| progress.push([loaded, total])), None).unwrap();
    assert!(progress.len() >= 2);
    assert_eq!(json!(progress), expected["progress"]);
    let wanted = ["linked-id", "regular-id", "file-link-id"];
    let native_rows = native
        .into_iter()
        .filter(|session| wanted.contains(&session.id.to_utf8().unwrap().as_str()))
        .collect::<Vec<_>>();
    let source_rows = expected_sessions
        .iter()
        .filter(|session| wanted.contains(&session["id"].as_str().unwrap()))
        .cloned()
        .collect::<Vec<_>>();
    assert_session_identities_match(
        "default-root symlink discovery",
        &json!({"sessions":source_rows}),
        &native_rows,
    );
    drop(cleanup);
}

#[test]
fn continue_recent_uses_indexed_cwd_then_falls_back_to_header_like_frozen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_str().unwrap();
    let project_a = format!("{root}/project-a");
    let project_b = format!("{root}/project-b");
    fs::create_dir_all(&project_a).unwrap();
    fs::create_dir_all(&project_b).unwrap();
    let source_dir = format!("{root}/source-sessions");
    let native_dir = format!("{root}/native-sessions");
    fs::create_dir_all(&source_dir).unwrap();
    fs::create_dir_all(&native_dir).unwrap();
    let source_path = write_compaction_summary_session(&source_dir, &project_a);
    let native_path = write_compaction_summary_session(&native_dir, &project_a);

    let source_state_root = format!("{root}/source-state");
    fs::create_dir_all(&source_state_root).unwrap();
    let source_db_path = get_control_db_path(JsString::from(source_state_root.as_str()));
    let native_db_path = get_control_db_path(get_user_state_root().unwrap());
    write_session_metadata(
        &source_db_path,
        &seeded_session_metadata(
            &source_path,
            "compaction-session",
            &project_b,
            8,
            "Indexed request",
            "2026-01-01T00:00:08.000Z",
        ),
    )
    .unwrap();
    write_session_metadata(
        &native_db_path,
        &seeded_session_metadata(
            &native_path,
            "compaction-session",
            &project_b,
            8,
            "Indexed request",
            "2026-01-01T00:00:08.000Z",
        ),
    )
    .unwrap();

    let mut ts = source_with_state_root(&source_state_root);
    let expected_b = call(
        &mut ts,
        json!({"id":1,"mode":"continue","cwd":project_b,"dir":source_dir}),
    );
    let project_b_value = JsString::from(project_b.as_str());
    let native_dir_value = JsString::from(native_dir.as_str());
    let continued_b = SessionManager::continue_recent(&project_b_value, Some(&native_dir_value)).unwrap();
    assert_eq!(
        continued_b.get_session_id().to_utf8().unwrap(),
        expected_b["state"]["header"]["id"]
    );
    assert_eq!(continued_b.get_session_file().unwrap().to_utf8().unwrap(), native_path);
    assert_eq!(continued_b.get_cwd().to_utf8().unwrap(), project_b);

    let expected_a = call(
        &mut ts,
        json!({"id":2,"mode":"continue","cwd":project_a,"dir":source_dir}),
    );
    let project_a_value = JsString::from(project_a.as_str());
    let native_a = SessionManager::continue_recent(&project_a_value, Some(&native_dir_value)).unwrap();
    assert_ne!(expected_a["state"]["header"]["id"], "compaction-session");
    assert_ne!(native_a.get_session_id().to_utf8().unwrap(), "compaction-session");
    assert_eq!(native_a.get_cwd().to_utf8().unwrap(), project_a);

    let source_unindexed_dir = format!("{root}/source-unindexed");
    let native_unindexed_dir = format!("{root}/native-unindexed");
    fs::create_dir_all(&source_unindexed_dir).unwrap();
    fs::create_dir_all(&native_unindexed_dir).unwrap();
    write_compaction_summary_session(&source_unindexed_dir, &project_a);
    write_compaction_summary_session(&native_unindexed_dir, &project_a);
    let expected_header = call(
        &mut ts,
        json!({"id":3,"mode":"continue","cwd":project_a,"dir":source_unindexed_dir}),
    );
    let native_unindexed_value = JsString::from(native_unindexed_dir.as_str());
    let continued_header = SessionManager::continue_recent(&project_a_value, Some(&native_unindexed_value)).unwrap();
    assert_eq!(expected_header["state"]["header"]["id"], "compaction-session");
    assert_eq!(
        continued_header.get_session_id().to_utf8().unwrap(),
        "compaction-session"
    );
}

#[test]
fn continue_recent_uses_indexed_cwd_after_a_cwd_changed_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_str().unwrap();
    let project_a = format!("{root}/project-a");
    let project_b = format!("{root}/project-b");
    fs::create_dir_all(&project_a).unwrap();
    fs::create_dir_all(&project_b).unwrap();
    let source_dir = format!("{root}/source-sessions");
    let native_dir = format!("{root}/native-sessions");
    fs::create_dir_all(&source_dir).unwrap();
    fs::create_dir_all(&native_dir).unwrap();
    let source_path = write_compaction_summary_session(&source_dir, &project_a);
    let native_path = write_compaction_summary_session(&native_dir, &project_a);
    append_cwd_changed_entry(&source_path, &project_a, &project_b);
    append_cwd_changed_entry(&native_path, &project_a, &project_b);

    let source_state_root = format!("{root}/source-state");
    fs::create_dir_all(&source_state_root).unwrap();
    let source_db_path = get_control_db_path(JsString::from(source_state_root.as_str()));
    let native_db_path = get_control_db_path(get_user_state_root().unwrap());
    write_session_metadata(
        &source_db_path,
        &seeded_session_metadata(
            &source_path,
            "compaction-session",
            &project_b,
            8,
            "Indexed request",
            "2026-01-01T00:00:08.000Z",
        ),
    )
    .unwrap();
    write_session_metadata(
        &native_db_path,
        &seeded_session_metadata(
            &native_path,
            "compaction-session",
            &project_b,
            8,
            "Indexed request",
            "2026-01-01T00:00:08.000Z",
        ),
    )
    .unwrap();

    let mut ts = source_with_state_root(&source_state_root);
    let expected = call(
        &mut ts,
        json!({"id":1,"mode":"continue","cwd":project_b,"dir":source_dir}),
    );
    let project_b_value = JsString::from(project_b.as_str());
    let native_dir_value = JsString::from(native_dir.as_str());
    let continued = SessionManager::continue_recent(&project_b_value, Some(&native_dir_value)).unwrap();
    assert_eq!(
        continued.get_session_id().to_utf8().unwrap(),
        expected["state"]["header"]["id"]
    );
    assert_eq!(continued.get_session_file().unwrap().to_utf8().unwrap(), native_path);
    assert_eq!(continued.get_cwd().to_utf8().unwrap(), project_b);
}

#[test]
fn recent_session_reads_indexed_cwd_only_when_a_cwd_filter_is_active() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_str().unwrap();
    let dir = format!("{root}/sessions");
    fs::create_dir_all(&dir).unwrap();
    let path = write_compaction_summary_session(&dir, root);
    let bad_db = format!("{root}/control.sqlite");
    fs::create_dir(&bad_db).unwrap();
    let dir_value = JsString::from(dir.as_str());
    let root_value = JsString::from(root);
    let bad_db_value = JsString::from(bad_db.as_str());

    let mut ts = source();
    let expected_unfiltered = call(
        &mut ts,
        json!({"id":1,"mode":"recent","dir":dir.clone(),"controlDbPath":bad_db.clone()}),
    );
    assert_eq!(expected_unfiltered, json!(path));
    assert_eq!(
        json!(
            pi_coding_agent::core::session_manager::find_most_recent_session(&dir_value, None, Some(&bad_db_value))
                .unwrap()
        ),
        expected_unfiltered
    );

    let expected_filtered = call(
        &mut ts,
        json!({"id":2,"mode":"recent","dir":dir,"cwd":root,"controlDbPath":bad_db}),
    );
    assert_eq!(expected_filtered, Value::Null);
    assert_eq!(
        json!(
            pi_coding_agent::core::session_manager::find_most_recent_session(
                &dir_value,
                Some(&root_value),
                Some(&bad_db_value)
            )
            .unwrap()
        ),
        expected_filtered
    );

    let expected_empty_db = call(
        &mut ts,
        json!({"id":3,"mode":"recent","dir":dir,"cwd":root,"controlDbPath":""}),
    );
    let empty_db = JsString::default();
    assert_eq!(expected_empty_db, json!(path));
    assert_eq!(
        json!(
            pi_coding_agent::core::session_manager::find_most_recent_session(
                &dir_value,
                Some(&root_value),
                Some(&empty_db)
            )
            .unwrap()
        ),
        expected_empty_db
    );
}

#[test]
fn updating_a_reopened_compaction_keeps_summarized_and_inactive_history_like_frozen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_str().unwrap();
    let source_dir = format!("{root}/source");
    let native_dir = format!("{root}/native");
    fs::create_dir_all(&source_dir).unwrap();
    fs::create_dir_all(&native_dir).unwrap();
    let source_path = write_compaction_summary_session(&source_dir, root);
    let native_path = write_compaction_summary_session(&native_dir, root);

    let mut ts = source();
    let expected = call(
        &mut ts,
        json!({"id":1,"mode":"open","path":source_path,"cwd":root,"commands":[
            {"op":"update","target":"compaction","text":"edited summary"}
        ]}),
    );
    let mut manager = SessionManager::open(&native_path.as_str().into(), None, None).unwrap();
    let previous_leaf = manager.get_leaf_id().cloned();
    manager
        .update_compaction_summary(&"compaction".into(), &"edited summary".into())
        .unwrap();

    let source_bytes = expected["state"]["bytes"].as_str().unwrap();
    let native_bytes = fs::read_to_string(&native_path).unwrap();
    let source_records = session_records(source_bytes);
    let native_records = session_records(&native_bytes);
    assert_eq!(source_records.len(), 10);
    assert_eq!(native_records, source_records);
    assert_eq!(manager.get_leaf_id(), previous_leaf.as_ref());
    let updated = manager
        .get_entry(&"compaction".into())
        .unwrap()
        .as_compaction()
        .unwrap();
    assert_eq!(updated.summary, "edited summary");
    assert!(native_records.iter().any(|entry| entry["id"] == "inactive-user"));
}

#[test]
fn append_does_not_recreate_a_removed_transcript_after_open_like_frozen() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let path = created(&mut ts, dir, "removed");
    let mut manager = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    let previous_leaf = manager.get_leaf_id().unwrap().clone();
    let peer = ts.request(&json!({"id":2,"mode":"open","path":path,
        "commands":[{"op":"remove"},{"op":"user","text":"after removal"}]}));
    assert_eq!(peer["ok"], false);
    assert_eq!(peer["error"]["code"], "ENOENT");
    assert_eq!(peer["error"]["syscall"], "stat");
    let actual = manager.append_message(user("after removal")).unwrap_err();
    assert_eq!(native_error(actual), peer["error"]);
    assert_eq!(manager.get_leaf_id(), Some(&previous_leaf));
    assert_eq!(
        manager.get_entries().len(),
        peer["state"]["entries"].as_array().unwrap().len()
    );
    assert!(!std::path::Path::new(&path).exists());
}

#[test]
fn empty_control_db_skips_sandbox_persistence_like_frozen() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let expected = call(
        &mut ts,
        json!({"id":1,"mode":"create","cwd":dir,"dir":dir,"sessionId":"empty-db",
        "commands":[{"op":"db","path":""},{"op":"sandbox"}]}),
    );
    let mut manager = SessionManager::create(&dir.into(), Some(&dir.into()), None).unwrap();
    manager
        .set_metadata_control_db_path(Some(&JsString::default()), SetMetadataControlDbPathOptions::default())
        .unwrap();
    let actual = manager.set_session_sandbox_profile(None).unwrap();
    assert_eq!(json!(actual), expected["results"][1]);
    assert!(!std::path::Path::new(manager.get_session_file().unwrap().to_utf8().unwrap().as_str()).exists());
}

#[test]
fn in_memory_file_switch_rejects_archives_like_frozen() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let path = format!("{dir}/missing.jsonl.zst");
    let mut ts = source();
    let peer = ts.request(&json!({"id":1,"mode":"memory","cwd":dir,"commands":[{"op":"switch","path":path}]}));
    assert_eq!(peer["ok"], false);
    let mut manager = SessionManager::in_memory(Some(&dir.into()), None).unwrap();
    let actual = manager.set_session_file(&path.as_str().into()).unwrap_err();
    assert_eq!(native_error(actual), peer["error"]);
    assert_eq!(manager.get_session_file(), Some(&JsString::from(path)));
}

#[test]
fn filesystem_failures_match_frozen_error_records_and_rollback_append_state() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let path = created(&mut ts, dir, "errors");
    let mut manager = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    let previous_leaf = manager.get_leaf_id().unwrap().clone();
    let peer = ts.request(&json!({"id":2,"mode":"open","path":path,
        "commands":[{"op":"directory"},{"op":"user","text":"failed append"}]}));
    assert_eq!(peer["ok"], false);
    let actual = manager.append_message(user("failed append")).unwrap_err();
    assert_eq!(native_error(actual), peer["error"]);
    assert_eq!(
        manager.get_entries().len(),
        peer["state"]["entries"].as_array().unwrap().len()
    );
    assert_eq!(manager.get_leaf_id(), Some(&previous_leaf));
    assert_eq!(
        manager.get_leaf_entry().unwrap().message().unwrap().as_ref(),
        &user("original")
    );

    let parent_file = format!("{dir}/not-a-directory");
    fs::write(&parent_file, "file").unwrap();
    let blocked_dir = format!("{parent_file}/sessions");
    let peer = ts.request(&json!({"id":3,"mode":"create","cwd":dir,"dir":blocked_dir}));
    let actual = SessionManager::create(&dir.into(), Some(&blocked_dir.into()), None)
        .err()
        .unwrap();
    assert_eq!(native_error(actual), peer["error"]);

    let peer = ts.request(&json!({"id":4,"mode":"load","path":dir}));
    let actual = pi_coding_agent::core::session_manager::load_entries_from_file(&dir.into()).unwrap_err();
    assert_eq!(native_error(actual), peer["error"]);
}

#[test]
fn first_user_message_is_persisted_before_an_assistant_reply_like_frozen() {
    use pi_coding_agent::core::session_manager::NewSessionOptions;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let peer = call(
        &mut ts,
        json!({"id":1,"mode":"create","cwd":dir,"dir":dir,"sessionId":"first-user-source",
            "commands":[{"op":"thinking","text":"high"},{"op":"user","text":"first prompt"}]}),
    );
    let source_bytes = peer["state"]["bytes"].as_str().unwrap();
    let source_records: Vec<Value> = source_bytes
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        source_records
            .iter()
            .map(|entry| entry["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["session", "thinking_level_change", "message"]
    );

    let mut manager = SessionManager::create(
        &dir.into(),
        Some(&dir.into()),
        Some(NewSessionOptions {
            id: Some("first-user-native".into()),
            ..Default::default()
        }),
    )
    .unwrap();
    manager.append_thinking_level_change(&"high".into()).unwrap();
    manager.append_message(user("first prompt")).unwrap();
    let native_path = manager.get_session_file().unwrap().to_utf8().unwrap();
    let native_bytes = fs::read_to_string(native_path).unwrap();
    let native_records: Vec<Value> = native_bytes
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        native_records
            .iter()
            .map(|entry| entry["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["session", "thinking_level_change", "message"]
    );
    assert_eq!(native_records[2]["message"]["content"], "first prompt");
}

#[test]
fn first_user_file_creation_failure_rolls_back_the_unwritten_entry_like_frozen() {
    use pi_coding_agent::core::session_manager::NewSessionOptions;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let peer = ts.request(
        &json!({"id":1,"mode":"create","cwd":dir,"dir":dir,"sessionId":"first-user-failure-source",
        "commands":[{"op":"directory"},{"op":"user","text":"not written"}]}),
    );
    assert_eq!(peer["ok"], false);
    assert_eq!(peer["state"]["entries"], json!([]));
    assert!(peer["state"]["leaf"].is_null());

    let mut manager = SessionManager::create(
        &dir.into(),
        Some(&dir.into()),
        Some(NewSessionOptions {
            id: Some("first-user-failure-native".into()),
            ..Default::default()
        }),
    )
    .unwrap();
    let path = manager.get_session_file().unwrap().to_utf8().unwrap();
    fs::create_dir(&path).unwrap();
    let mut actual = native_error(manager.append_message(user("not written")).unwrap_err());
    let expected = &peer["error"];
    if let (Some(actual_path), Some(expected_path)) = (actual["path"].as_str(), expected["path"].as_str()) {
        let message = actual["message"].as_str().unwrap().replace(actual_path, expected_path);
        actual["message"] = json!(message);
        actual["path"] = expected["path"].clone();
    }
    assert_eq!(actual, *expected);
    assert!(manager.get_entries().is_empty());
    assert!(manager.get_leaf_id().is_none());
}

#[test]
fn append_repairs_complete_and_discards_partial_unterminated_jsonl_tails() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let header = json!({
        "type":"session",
        "version":3,
        "id":"tail-repair",
        "timestamp":"2025-01-01T00:00:00.000Z",
        "cwd":dir
    });
    let previous = json!({
        "type":"message",
        "id":"previous",
        "parentId":null,
        "timestamp":"2025-01-01T00:00:01.000Z",
        "message":{"role":"user","content":"kept","timestamp":1}
    });
    let header_line = serde_json::to_string(&header).unwrap();
    let previous_line = serde_json::to_string(&previous).unwrap();
    let complete_tail = format!("{header_line}\n{previous_line}");
    let partial_tail = format!("{header_line}\n{previous_line}\n{{\"type\":\"message\",\"id\":\"partial");

    let mut ts = source();
    for (index, original) in [(1, complete_tail), (2, partial_tail)] {
        let source_path = format!("{dir}/source-{index}.jsonl");
        fs::write(&source_path, &original).unwrap();
        let source_opened = call(
            &mut ts,
            json!({"id":index,"mode":"open","path":source_path,"commands":[]}),
        );
        assert_eq!(source_opened["state"]["bytes"], original);
        let source_result = call(
            &mut ts,
            json!({"id":index,"mode":"open","path":source_path,
                "commands":[{"op":"user","text":"after tail"}]}),
        );
        let source_bytes = source_result["state"]["bytes"].as_str().unwrap();

        let native_path = format!("{dir}/native-{index}.jsonl");
        fs::write(&native_path, &original).unwrap();
        let opened = SessionManager::open(&native_path.as_str().into(), None, None).unwrap();
        drop(opened);
        assert_eq!(fs::read_to_string(&native_path).unwrap(), original);
        let mut manager = SessionManager::open(&native_path.as_str().into(), None, None).unwrap();
        manager.append_message(user("after tail")).unwrap();
        let native_bytes = fs::read_to_string(&native_path).unwrap();

        for bytes in [source_bytes, native_bytes.as_str()] {
            let lines: Vec<_> = bytes.lines().collect();
            assert_eq!(lines.len(), 3, "unexpected repaired transcript: {bytes:?}");
            let records: Vec<Value> = lines.iter().map(|line| serde_json::from_str(line).unwrap()).collect();
            assert_eq!(records[1]["id"], "previous");
            assert_eq!(records[2]["parentId"], "previous");
            assert_eq!(records[2]["message"]["content"], "after tail");
            assert!(!bytes.contains("partial"));
        }
    }
}

#[test]
fn relocation_keeps_partial_tail_repair_attached_to_moved_file_like_frozen() {
    use pi_coding_agent::core::session_manager::get_default_session_dir;
    use std::io::Write;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let old_cwd = JsString::from(root.join("old-project").to_string_lossy().into_owned());
    let target_cwd = JsString::from(root.join("new-project").to_string_lossy().into_owned());
    let source_agent = JsString::from(root.join("source-agent").to_string_lossy().into_owned());
    let native_agent = JsString::from(root.join("native-agent").to_string_lossy().into_owned());
    fs::create_dir_all(std::path::Path::new(old_cwd.to_utf8().unwrap().as_str())).unwrap();
    fs::create_dir_all(std::path::Path::new(target_cwd.to_utf8().unwrap().as_str())).unwrap();
    let source_dir = get_default_session_dir(&old_cwd, Some(&source_agent)).unwrap();
    let native_dir = get_default_session_dir(&old_cwd, Some(&native_agent)).unwrap();
    let mut ts = source();
    let created = call(
        &mut ts,
        json!({"id":1,"mode":"create","cwd":old_cwd,"dir":source_dir,
            "sessionId":"tail-relocation","commands":[{"op":"user","text":"before relocation"}]}),
    );
    let source_path = created["state"]["path"].as_str().unwrap().to_owned();
    let native_path = std::path::Path::new(native_dir.to_utf8().unwrap().as_str())
        .join(std::path::Path::new(&source_path).file_name().unwrap())
        .to_string_lossy()
        .into_owned();
    fs::copy(&source_path, &native_path).unwrap();
    let partial = b"{\"type\":\"message\",\"id\":\"partial\",\"parentId\":";
    for path in [&source_path, &native_path] {
        fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(partial)
            .unwrap();
    }

    let source_after = call(
        &mut ts,
        json!({"id":2,"mode":"open","path":source_path,"dir":source_dir,
        "commands":[
            {"op":"relocate","text":target_cwd,"path":source_agent},
            {"op":"user","text":"after relocation","timestamp":3}
        ]}),
    );
    let source_bytes = source_after["state"]["bytes"].as_str().unwrap();
    assert!(!source_bytes.contains("partial"));

    let mut native = SessionManager::open(&JsString::from(native_path.as_str()), Some(&native_dir), None).unwrap();
    native.relocate(&target_cwd, Some(&native_agent)).unwrap();
    native.append_message(user_at("after relocation", 3)).unwrap();
    let native_path = native.get_session_file().unwrap().to_utf8().unwrap();
    let native_bytes = fs::read_to_string(&native_path).unwrap();
    assert!(!native_bytes.contains("partial"));

    let parse_records = |bytes: &str| {
        bytes
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let source_records = parse_records(source_bytes);
    let native_records = parse_records(&native_bytes);
    assert_eq!(native_records.len(), source_records.len());
    assert_eq!(
        native_records.last().unwrap()["parentId"],
        source_records.last().unwrap()["parentId"]
    );
    assert_eq!(
        native_records.last().unwrap()["message"]["content"],
        source_records.last().unwrap()["message"]["content"]
    );
}

#[test]
fn stop_persisting_keeps_the_session_path_and_memory_but_stops_transcript_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut manager = SessionManager::create(&dir.into(), Some(&dir.into()), None).unwrap();
    manager.append_message(user("written")).unwrap();
    let path = manager.get_session_file().unwrap().to_utf8().unwrap();
    let before = fs::read(&path).unwrap();

    manager.stop_persisting();
    let id = manager.append_message(user("memory only")).unwrap();

    assert_eq!(manager.get_session_file().unwrap().to_utf8().unwrap(), path);
    assert!(!manager.is_persisted());
    assert_eq!(manager.get_entries().len(), 2);
    assert_eq!(manager.get_leaf_id(), Some(&id));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn branch_restores_summarized_ancestors_when_the_selected_context_is_incomplete() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let path = write_compacted_session(dir, "branch-ancestry");
    let mut ts = source();
    let expected = call(
        &mut ts,
        json!({"id":1,"mode":"open","path":path,"commands":[{"op":"branch","target":"kept-2"}]}),
    );
    let expected_messages = expected["state"]["context"]["messages"].as_array().unwrap();
    assert_eq!(
        message_texts(expected_messages),
        [
            "Original request",
            "Original reply",
            "Retained request",
            "Retained reply"
        ]
    );

    let mut manager = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    assert!(
        !manager
            .get_entries()
            .iter()
            .any(|entry| entry.id() == Some(&"old-1".into()))
    );
    manager.branch(&"kept-2".into()).unwrap();
    let actual_messages = serde_json::to_value(manager.build_session_context().messages).unwrap();
    assert_eq!(
        message_texts(actual_messages.as_array().unwrap()),
        message_texts(expected_messages)
    );
}

#[test]
fn extraction_loads_full_history_when_the_selected_entry_precedes_the_compaction_cutoff() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let path = write_compacted_session(dir, "extract-ancestry");
    let mut ts = source();
    let peer = call(
        &mut ts,
        json!({"id":1,"mode":"open","path":path,"commands":[{"op":"extract","target":"old-2"}]}),
    );
    let source_ids: Vec<&str> = peer["state"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    assert_eq!(source_ids, ["old-1", "old-2"]);

    let mut manager = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    manager.create_branched_session(&"old-2".into()).unwrap();
    let native_ids: Vec<JsString> = manager
        .get_entries()
        .iter()
        .filter_map(|entry| entry.id().cloned())
        .collect();
    assert_eq!(native_ids, vec![JsString::from("old-1"), JsString::from("old-2")]);
}

#[test]
fn selected_forks_load_full_history_only_when_the_source_path_leaves_the_active_slice() {
    use pi_coding_agent::core::session_manager::{ForkEntrySelection, NewSessionOptions};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let path = write_compacted_session(dir, "fork-ancestry");
    let mut ts = source();
    let cases = [
        ("old-2", vec!["old-1", "old-2"]),
        ("kept-2", vec!["old-1", "old-2", "kept-1", "kept-2"]),
        ("after-1", vec!["kept-1", "kept-2", "compaction-1", "after-1"]),
    ];
    for (index, (selected, expected_ids)) in cases.into_iter().enumerate() {
        let source_dir = format!("{dir}/source-forks-{index}");
        let native_dir = format!("{dir}/native-forks-{index}");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&native_dir).unwrap();
        let source_id = format!("source-fork-{index}");
        let native_id = format!("native-fork-{index}");
        let peer = call(
            &mut ts,
            json!({"id":index,"mode":"fork","path":path,"cwd":dir,"dir":source_dir,
                "sessionId":source_id,"from":selected}),
        );
        let manager = SessionManager::fork_from(
            &path.as_str().into(),
            &dir.into(),
            Some(&native_dir.into()),
            Some(NewSessionOptions {
                id: Some(native_id.into()),
                ..Default::default()
            }),
            Some(ForkEntrySelection::From(selected.into())),
        )
        .unwrap();
        let source_ids: Vec<&str> = peer["state"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["id"].as_str().unwrap())
            .collect();
        let native_ids: Vec<JsString> = manager
            .get_entries()
            .iter()
            .filter_map(|entry| entry.id().cloned())
            .collect();
        assert_eq!(
            source_ids.as_slice(),
            expected_ids.as_slice(),
            "source fork from {selected}"
        );
        let expected_native_ids: Vec<JsString> = expected_ids.iter().map(|id| JsString::from(*id)).collect();
        assert_eq!(native_ids, expected_native_ids, "native fork from {selected}");
    }
}

#[test]
fn forks_migrate_legacy_entries_before_writing_the_current_header() {
    use pi_coding_agent::core::session_manager::NewSessionOptions;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let source_path = format!("{dir}/legacy-source.jsonl");
    let records = [
        json!({"type":"session","id":"legacy","timestamp":"2025-01-01T00:00:00Z","cwd":dir}),
        json!({"type":"message","timestamp":"2025-01-01T00:00:01Z","message":{"role":"user","content":"first","timestamp":1}}),
        json!({"type":"message","timestamp":"2025-01-01T00:00:02Z","message":{"role":"user","content":"second","timestamp":2}}),
    ];
    let contents = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&source_path, format!("{contents}\n")).unwrap();
    let source_dir = format!("{dir}/source-legacy-fork");
    let native_dir = format!("{dir}/native-legacy-fork");
    fs::create_dir(&source_dir).unwrap();
    fs::create_dir(&native_dir).unwrap();

    let mut ts = source();
    let peer = call(
        &mut ts,
        json!({"id":1,"mode":"fork","path":source_path,"cwd":dir,"dir":source_dir,"sessionId":"source-legacy-fork"}),
    );
    let native = SessionManager::fork_from(
        &source_path.as_str().into(),
        &dir.into(),
        Some(&native_dir.into()),
        Some(NewSessionOptions {
            id: Some("native-legacy-fork".into()),
            ..Default::default()
        }),
        None,
    )
    .unwrap();
    let source_context = message_texts(peer["state"]["context"]["messages"].as_array().unwrap());
    let native_context = serde_json::to_value(native.build_session_context().messages).unwrap();
    assert_eq!(source_context, ["first", "second"]);
    assert_eq!(message_texts(native_context.as_array().unwrap()), source_context);
    assert!(native.get_entries().iter().all(|entry| entry.id().is_some()));
}

#[test]
fn extracted_compaction_remaps_a_removed_label_boundary() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let path = format!("{dir}/label-boundary.jsonl");
    let records = [
        json!({"type":"session","version":3,"id":"labels","timestamp":"2025-01-01T00:00:00Z","cwd":dir}),
        json!({"type":"message","id":"root","parentId":null,"timestamp":"2025-01-01T00:00:01Z","message":{"role":"user","content":"root","timestamp":1}}),
        json!({"type":"label","id":"label-1","parentId":"root","timestamp":"2025-01-01T00:00:02Z","targetId":"root","label":"bookmark"}),
        json!({"type":"message","id":"kept","parentId":"label-1","timestamp":"2025-01-01T00:00:03Z","message":{"role":"user","content":"kept","timestamp":2}}),
        json!({"type":"compaction","id":"compaction","parentId":"kept","timestamp":"2025-01-01T00:00:04Z","summary":"summary","firstKeptEntryId":"label-1","tokensBefore":1}),
        json!({"type":"message","id":"after","parentId":"compaction","timestamp":"2025-01-01T00:00:05Z","message":{"role":"user","content":"after","timestamp":3}}),
    ];
    let contents = records
        .iter()
        .map(|record| serde_json::to_string(record).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&path, format!("{contents}\n")).unwrap();

    let mut ts = source();
    let peer = call(
        &mut ts,
        json!({"id":1,"mode":"open","path":path,"commands":[{"op":"extract","target":"after"}]}),
    );
    let expected_compaction = peer["state"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["type"] == "compaction")
        .unwrap();
    assert_eq!(expected_compaction["firstKeptEntryId"], "kept");

    let mut manager = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    manager.create_branched_session(&"after".into()).unwrap();
    let compaction = manager
        .get_entries()
        .into_iter()
        .find(|entry| entry.entry_type() == "compaction")
        .unwrap();
    let actual = serde_json::to_value(compaction).unwrap();
    assert_eq!(actual["firstKeptEntryId"], "kept");
}

#[test]
fn branch_summary_uses_the_previous_leaf_as_its_source_like_frozen() {
    use pi_coding_agent::core::session_manager::NewSessionOptions;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let peer = call(
        &mut ts,
        json!({"id":1,"mode":"memory","cwd":dir,"commands":[
            {"op":"user","text":"first"},{"op":"assistant","text":"second"},
            {"op":"user","text":"current leaf"},{"op":"summary","target":"$0","text":"branch summary"}]}),
    );
    let expected_source = peer["state"]["entries"].as_array().unwrap().last().unwrap()["fromId"].clone();
    assert_eq!(expected_source, peer["results"][2]);

    let mut manager = SessionManager::in_memory(Some(&dir.into()), Some(NewSessionOptions::default())).unwrap();
    let branch_from = manager.append_message(user("first")).unwrap();
    manager.append_message(assistant("second")).unwrap();
    let previous_leaf = manager.append_message(user("current leaf")).unwrap();
    let summary = manager
        .branch_with_summary(
            Some(&branch_from),
            &"branch summary".into(),
            Some(json!({"source":"repin"}).into()),
            Some(false),
        )
        .unwrap();
    let actual = serde_json::to_value(manager.get_entry(&summary).unwrap()).unwrap();
    assert_eq!(actual["fromId"], previous_leaf.to_utf8().unwrap());
}

#[cfg(unix)]
#[test]
fn branch_summary_failed_write_preserves_leaf_like_frozen() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().to_string_lossy().into_owned();
    let mut ts = source();
    let source_created = call(
        &mut ts,
        json!({"id":1,"mode":"create","cwd":dir,"dir":dir,"sessionId":"source-branch-failure",
        "commands":[
            {"op":"user","text":"first"},
            {"op":"assistant","text":"reply one"},
            {"op":"user","text":"second"},
            {"op":"assistant","text":"reply two"}
        ]}),
    );
    let source_path = source_created["state"]["path"].as_str().unwrap();
    let source_leaf = source_created["results"][3].clone();
    fs::set_permissions(source_path, fs::Permissions::from_mode(0o444)).unwrap();
    let source_failure = ts.request(&json!({
        "id":2,"mode":"open","path":source_path,"dir":dir,
        "commands":[{"op":"summary","target":source_created["results"][1],"text":"branch summary"}]
    }));
    assert_eq!(source_failure["ok"], false);
    assert_eq!(source_failure["state"]["leaf"], source_leaf);
    fs::set_permissions(source_path, fs::Permissions::from_mode(0o644)).unwrap();

    let dir_value = JsString::from(dir.as_str());
    let mut native = SessionManager::create(&dir_value, Some(&dir_value), None).unwrap();
    let first = native.append_message(user("first")).unwrap();
    native.append_message(assistant("reply one")).unwrap();
    native.append_message(user("second")).unwrap();
    let last = native.append_message(assistant("reply two")).unwrap();
    let native_path = native.get_session_file().unwrap().to_utf8().unwrap();
    fs::set_permissions(&native_path, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(
        native
            .branch_with_summary(Some(&first), &"branch summary".into(), None, None,)
            .is_err()
    );
    assert_eq!(native.get_leaf_id(), Some(&last));
    fs::set_permissions(&native_path, fs::Permissions::from_mode(0o644)).unwrap();

    let next = native.append_message(user("third")).unwrap();
    let next_entry = serde_json::to_value(native.get_entry(&next).unwrap()).unwrap();
    assert_eq!(next_entry["parentId"], last.to_utf8().unwrap());
    let reopened = SessionManager::open(&JsString::from(native_path.as_str()), Some(&dir_value), None).unwrap();
    assert_eq!(reopened.get_entries().len(), 5);
}

#[test]
fn session_ids_that_end_in_transcript_extensions_are_rejected_like_frozen() {
    use pi_coding_agent::core::session_manager::{NewSessionOptions, assert_valid_session_id};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    for (index, id) in ["notes.jsonl", "notes.jsonl.zst"].into_iter().enumerate() {
        let peer = ts.request(&json!({"id":index,"mode":"memory","cwd":dir,"sessionId":id}));
        assert_eq!(peer["ok"], false);
        let error = assert_valid_session_id(&id.into()).unwrap_err();
        assert_eq!(native_error(error), peer["error"]);
        assert!(
            SessionManager::in_memory(
                Some(&dir.into()),
                Some(NewSessionOptions {
                    id: Some(id.into()),
                    ..Default::default()
                }),
            )
            .is_err()
        );
    }
}

#[test]
fn initial_persistence_and_fork_failures_keep_frozen_fs_boundary() {
    use pi_coding_agent::core::session_manager::NewSessionOptions;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let missing = format!("{dir}/explicit.jsonl");
    let mut manager = SessionManager::open(&missing.as_str().into(), None, None).unwrap();
    let peer = ts.request(&json!({"id":1,"mode":"open","path":missing,
        "commands":[{"op":"directory"},{"op":"persist"}]}));
    assert_eq!(peer["ok"], false);
    assert_eq!(native_error(manager.persist_for_recovery().unwrap_err()), peer["error"]);
    fs::remove_dir(&missing).unwrap();

    let path = created(&mut ts, dir, "fork-errors");
    let blocked = format!("{dir}/blocked");
    fs::write(&blocked, "not a directory").unwrap();
    let peer = ts.request(&json!({"id":2,"mode":"fork","path":path,"cwd":dir,"dir":blocked,"sessionId":"forked"}));
    assert_eq!(peer["ok"], false);
    let actual = SessionManager::fork_from(
        &path.as_str().into(),
        &dir.into(),
        Some(&blocked.into()),
        Some(NewSessionOptions {
            id: Some("forked".into()),
            ..Default::default()
        }),
        None,
    )
    .err()
    .unwrap();
    let mut actual = native_error(actual);
    let expected = &peer["error"];
    // The destination file includes a fresh clock; only that generated filename differs.
    if let (Some(a), Some(b)) = (actual["path"].as_str(), expected["path"].as_str()) {
        let message = actual["message"].as_str().unwrap().replace(a, b);
        actual["message"] = json!(message);
        actual["path"] = expected["path"].clone();
    }
    assert_eq!(actual, *expected);
}

#[test]
fn recent_session_uses_frozen_millisecond_ties_and_filename_order() {
    use pi_coding_agent::core::session_manager::find_most_recent_session;
    use std::time::{Duration, UNIX_EPOCH};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    // Create b first so filesystem enumeration is not already alphabetic.
    for (name, nanos) in [("b", 400_000), ("a", 100_000)] {
        let path = created(&mut ts, dir, name);
        let renamed = format!("{dir}/{name}.jsonl");
        fs::rename(path, &renamed).unwrap();
        let file = fs::File::options().write(true).open(&renamed).unwrap();
        let modified = UNIX_EPOCH + Duration::new(1_700_000_000, nanos);
        file.set_times(fs::FileTimes::new().set_modified(modified)).unwrap();
    }
    let expected = call(&mut ts, json!({"id":1,"mode":"recent","dir":dir,"cwd":dir}));
    assert_eq!(expected, json!(format!("{dir}/a.jsonl")));
    assert_eq!(
        json!(find_most_recent_session(&dir.into(), Some(&dir.into()), None).unwrap()),
        expected
    );
    // Node Stats rounds, rather than truncates, before creating Date objects.
    for (name, nanos) in [("b", 1_100_000), ("a", 900_000)] {
        fs::File::options()
            .write(true)
            .open(format!("{dir}/{name}.jsonl"))
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::new(1_700_000_000, nanos)))
            .unwrap();
    }
    let expected = call(&mut ts, json!({"id":2,"mode":"recent","dir":dir,"cwd":dir}));
    assert_eq!(expected, json!(format!("{dir}/a.jsonl")));
    assert_eq!(
        json!(find_most_recent_session(&dir.into(), Some(&dir.into()), None).unwrap()),
        expected
    );
}

#[test]
fn cross_session_goal_lookup_resolves_existing_archive_before_database_read() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let path = created(&mut ts, dir, "archived-goal");
    let db = format!("{dir}/control.sqlite");
    let mut manager = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    manager
        .set_metadata_control_db_path(Some(&db.as_str().into()), SetMetadataControlDbPathOptions::default())
        .unwrap();
    let expected = call(
        &mut ts,
        json!({"id":2,"mode":"open","path":path,"commands":[
        {"op":"db","path":db},{"op":"archiveGoal","text":"{\"task\":\"restore\"}"}]}),
    );
    assert_eq!(expected["results"][1], json!("{\"task\":\"restore\"}"));
    assert_eq!(
        json!(
            manager
                .get_session_goal_json_for_session(&path.as_str().into())
                .unwrap()
        ),
        expected["results"][1]
    );
}

#[test]
fn relocation_keeps_source_file_mode_and_frozen_copy_errors() {
    use pi_coding_agent::core::session_manager::get_default_session_dir;
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_str().unwrap();
    let agent: JsString = format!("{root}/agent").into();
    let old_cwd: JsString = format!("{root}/old").into();
    let new_cwd: JsString = format!("{root}/new").into();
    let dir = get_default_session_dir(&old_cwd, Some(&agent))
        .unwrap()
        .to_utf8()
        .unwrap();
    let mut ts = source();
    let path = created(&mut ts, &dir, "relocate-mode");
    let bytes = fs::read(&path).unwrap();
    // Use the actual project cwd so both managers recognize the default directory.
    let mut header_lines: Vec<Value> = String::from_utf8(bytes)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    header_lines[0]["cwd"] = json!(old_cwd);
    let bytes = header_lines
        .iter()
        .map(|entry| entry.to_string() + "\n")
        .collect::<String>();
    fs::write(&path, &bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let mut manager = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    let expected = call(
        &mut ts,
        json!({"id":1,"mode":"open","path":path,"commands":[{"op":"relocate","text":new_cwd,"path":agent}]}),
    );
    let target = expected["state"]["path"].as_str().unwrap();
    let expected_mode = fs::metadata(target).unwrap().permissions().mode() & 0o777;
    assert_eq!(expected_mode, 0o600);
    fs::remove_file(target).unwrap();
    fs::write(&path, &bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    manager.relocate(&new_cwd, Some(&agent)).unwrap();
    assert_eq!(
        fs::metadata(target).unwrap().permissions().mode() & 0o777,
        expected_mode
    );
    assert_eq!(fs::read_to_string(target).unwrap(), bytes);
    assert!(!std::path::Path::new(&path).exists());
}

#[test]
fn relocation_copy_failure_keeps_original_two_path_error() {
    use pi_coding_agent::core::session_manager::get_default_session_dir;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_str().unwrap();
    let agent: JsString = format!("{root}/agent").into();
    let old_cwd: JsString = format!("{root}/old").into();
    let new_cwd: JsString = format!("{root}/new").into();
    let dir = get_default_session_dir(&old_cwd, Some(&agent)).unwrap();
    let mut ts = source();
    let created = call(
        &mut ts,
        json!({"id":1,"mode":"create","cwd":old_cwd,"dir":dir,"sessionId":"copy-errors","commands":[{"op":"persist"}]}),
    );
    let path = created["state"]["path"].as_str().unwrap();
    let mut manager = SessionManager::open(&path.into(), None, None).unwrap();
    let peer = ts.request(&json!({"id":2,"mode":"open","path":path,"commands":[{"op":"directory"},{"op":"relocate","text":new_cwd,"path":agent}]}));
    assert_eq!(peer["ok"], false);
    let actual = manager.relocate(&new_cwd, Some(&agent)).unwrap_err();
    assert_eq!(native_error(actual), peer["error"]);
}

#[test]
fn reciprocal_legacy_file_migration_rewrites_exact_frozen_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    for version in [1, 2] {
        let created = call(
            &mut ts,
            json!({"id":1,"mode":"create","cwd":dir,"dir":dir,"sessionId":format!("legacy{version}"),"commands":[
            {"op":"user","text":"legacy user 😀"},{"op":"thinking","text":"high"},
            {"op":"custom","text":"legacy state"},{"op":"legacy","text":version.to_string()}]}),
        );
        let path = created["state"]["path"].as_str().unwrap();
        let original = fs::read(path).unwrap();
        let imported = String::from_utf8(original.clone())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect::<Vec<Value>>();
        let expected = call(&mut ts, json!({"id":2,"mode":"open","path":path}));
        fs::write(path, original).unwrap();
        let manager = SessionManager::open(&path.into(), None, None).unwrap();
        assert_reciprocal_state(snapshot(&manager), expected["state"].clone(), &imported);
        let read = call(&mut ts, json!({"id":3,"mode":"open","path":path}));
        assert_eq!(snapshot(&manager), read["state"]);
        assert_eq!(manager.get_header().unwrap().version(), Some(3.0));
    }
}

fn info_value(info: pi_coding_agent::core::session_manager::SessionInfo) -> Value {
    let mut value = json!({"path":info.path,"id":info.id,"cwd":info.cwd,
        "created":pi_js_compat::date::to_iso_string(info.created as i64),
        "modified":pi_js_compat::date::to_iso_string(info.modified as i64),
        "messageCount":info.message_count,"firstMessage":info.first_message});
    if let Some(parent) = info.parent_session_path {
        value["parentSessionPath"] = json!(parent);
    }
    if let Some(name) = info.name {
        value["name"] = json!(name);
    }
    if let Some(archived) = info.is_archived {
        value["isArchived"] = json!(archived);
    }
    value
}

#[test]
fn reciprocal_session_info_listing_progress_and_continue_use_persisted_records() {
    use pi_coding_agent::core::session_manager::build_session_info;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let frozen = call(
        &mut ts,
        json!({"id":1,"mode":"create","cwd":dir,"dir":dir,"sessionId":"listed-first","commands":[{"op":"user","text":"Fix the parser\u{2028}and the lexer\u{2029}"},{"op":"assistant","text":"frozen response"},{"op":"persist"}]}),
    );
    let first = frozen["state"]["path"].as_str().unwrap().to_owned();
    let mut native = SessionManager::create(
        &dir.into(),
        Some(&dir.into()),
        Some(pi_coding_agent::core::session_manager::NewSessionOptions {
            id: Some("listed-native".into()),
            ..Default::default()
        }),
    )
    .unwrap();
    native
        .append_message(user("Fix the parser\u{2028}and the lexer\u{2029}😀"))
        .unwrap();
    native.append_message(assistant("native response")).unwrap();
    fs::write(format!("{dir}/invalid.jsonl"), "not JSON\n").unwrap();
    for path in [&first, &native.get_session_file().unwrap().to_utf8().unwrap()] {
        let expected = call(&mut ts, json!({"id":1,"mode":"info","path":path}));
        assert_eq!(info_value(build_session_info(&path.as_str().into()).unwrap()), expected);
    }
    for all in [false, true] {
        let expected = call(
            &mut ts,
            json!({"id":2,"mode":if all {"listAll"} else {"list"},"cwd":dir,"dir":dir}),
        );
        let mut progress = Vec::new();
        let mut on_progress = |loaded, total| progress.push(json!([loaded, total]));
        let actual = if all {
            SessionManager::list_all(Some(&dir.into()), Some(&mut on_progress), None)
        } else {
            SessionManager::list(&dir.into(), Some(&dir.into()), Some(&mut on_progress), None)
        }
        .unwrap();
        assert_eq!(
            json!({"sessions":actual.into_iter().map(info_value).collect::<Vec<_>>(),"progress":progress}),
            expected
        );
    }
    let expected = call(&mut ts, json!({"id":3,"mode":"continue","cwd":dir,"dir":dir}));
    let resumed = SessionManager::continue_recent(&dir.into(), Some(&dir.into())).unwrap();
    assert_eq!(snapshot(&resumed), expected["state"]);
}

#[test]
fn path_conversion_preserves_frozen_native_error_identity() {
    let mut ts = source();
    for path in ["file:///tmp/encoded%2Fseparator", "file://remote/tmp/session"] {
        let expected = ts.request(&json!({"id":1,"mode":"create","cwd":"/tmp","dir":path}));
        assert_eq!(expected["ok"], false);
        let actual = SessionManager::create(&"/tmp".into(), Some(&path.into()), None)
            .err()
            .unwrap();
        assert_eq!(native_error(actual), expected["error"]);
        let expected = ts.request(&json!({"id":2,"mode":"recent","cwd":"/tmp","dir":path}));
        let actual =
            pi_coding_agent::core::session_manager::find_most_recent_session(&path.into(), None, None).unwrap_err();
        assert_eq!(native_error(actual), expected["error"]);
    }
}

#[test]
fn default_directory_helper_skips_existing_paths_like_frozen() {
    use pi_coding_agent::core::session_manager::{get_default_session_dir, get_default_session_dir_path};
    let tmp = tempfile::tempdir().unwrap();
    let agent = tmp.path().to_str().unwrap();
    let path = get_default_session_dir_path(&"/project".into(), &agent.into()).unwrap();
    let path_text = path.to_utf8().unwrap();
    fs::create_dir_all(std::path::Path::new(&path_text).parent().unwrap()).unwrap();
    fs::write(&path_text, "existing file").unwrap();
    let mut ts = source();
    let expected = call(&mut ts, json!({"id":1,"mode":"default","cwd":"/project","dir":agent}));
    assert_eq!(
        json!(get_default_session_dir(&"/project".into(), Some(&agent.into())).unwrap()),
        expected
    );
    assert_eq!(fs::read_to_string(&path_text).unwrap(), "existing file");
}

fn assistant(text: &str) -> AgentMessage {
    serde_json::from_value(json!({"role":"assistant","content":[{"type":"text","text":text}],
        "api":"anthropic-messages","provider":"anthropic","model":"fixture",
        "usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,
        "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
        "stopReason":"stop","timestamp":2}))
    .unwrap()
}

fn snapshot(manager: &SessionManager) -> Value {
    let path = manager.get_session_file().map(|path| path.to_utf8().unwrap());
    let context = manager.build_session_context();
    let context = json!({"messages": context.messages, "thinkingLevel":context.thinking_level,
        "model":context.model.map(|model| json!({"provider":model.provider,"modelId":model.model_id}))});
    json!({"path":path, "header":manager.get_header(), "entries":manager.get_entries(),
        "tree":manager.get_tree(), "context":context,
        "contextEntries":manager.build_context_entries(), "cwd":manager.get_cwd(),
        "leaf":manager.get_leaf_id(), "name":manager.get_session_name(),
        "nameState":manager.has_session_name_state(), "persisted":manager.is_persisted(),
        "bytes":path.and_then(|path| fs::read_to_string(path).ok())})
}

// Only clocks/IDs allocated by each implementation differ. Imported bytes, all
// field order, references, values and omitted fields must remain exact.
fn assert_reciprocal_state(mut actual: Value, mut expected: Value, imported: &[Value]) {
    let imported_ids: Vec<&Value> = imported.iter().map(|record| &record["id"]).collect();
    let actual_records: Vec<Value> = std::iter::once(actual["header"].clone())
        .chain(actual["entries"].as_array().unwrap().iter().cloned())
        .collect();
    let expected_records: Vec<Value> = std::iter::once(expected["header"].clone())
        .chain(expected["entries"].as_array().unwrap().iter().cloned())
        .collect();
    assert_eq!(actual_records.len(), expected_records.len());
    let mut replacements = Vec::new();
    for (native, source) in actual_records.iter().zip(&expected_records) {
        if imported_ids.contains(&&source["id"]) {
            continue;
        }
        for record in [native, source] {
            let id = record["id"].as_str().unwrap();
            assert!(id.len() == 8 || (id.len() == 36 && &id[14..15] == "7"), "{id}");
            assert!(pi_js_compat::date::date_parse(record["timestamp"].as_str().unwrap()).is_finite());
        }
        replacements.push((source["id"].clone(), native["id"].clone()));
    }
    let native_path = actual["path"].as_str().unwrap().to_owned();
    let source_path = expected["path"].as_str().unwrap().to_owned();
    // Paths generated from timestamp/id must use the corresponding header fields.
    for (state, path) in [(&actual, &native_path), (&expected, &source_path)] {
        if !imported_ids.contains(&&state["header"]["id"]) {
            let stamp = state["header"]["timestamp"].as_str().unwrap().replace([':', '.'], "-");
            let suffix = format!("{stamp}_{}.jsonl", state["header"]["id"].as_str().unwrap());
            assert!(path.ends_with(&suffix), "{path}");
        }
    }
    replacements.push((json!(source_path), json!(native_path)));
    // Compare actual wire strings, substituting only generated fields in place;
    // no sort, re-serialization, or broad output canonicalization is used.
    let mut source_bytes = expected["bytes"].as_str().unwrap().to_owned();
    let mut native_bytes = actual["bytes"].as_str().unwrap().to_owned();
    for (native, source) in actual_records.iter().zip(&expected_records) {
        if imported_ids.contains(&&source["id"]) {
            continue;
        }
        for (bytes, record) in [(&mut source_bytes, source), (&mut native_bytes, native)] {
            let token = format!("\"timestamp\":{}", record["timestamp"]);
            *bytes = bytes.replace(&token, "\"timestamp\":\"<generated-clock>\"");
        }
    }
    for (from, to) in &replacements {
        source_bytes = source_bytes.replace(&from.to_string(), &to.to_string());
    }
    assert_eq!(native_bytes, source_bytes, "reciprocal JSONL byte contract");
    actual.as_object_mut().unwrap().remove("bytes");
    expected.as_object_mut().unwrap().remove("bytes");
    for (state, records) in [(&mut actual, &actual_records), (&mut expected, &expected_records)] {
        let clocks = records
            .iter()
            .filter(|record| !imported_ids.contains(&&record["id"]))
            .flat_map(|record| {
                [
                    record["timestamp"].clone(),
                    json!(pi_js_compat::date::date_parse(record["timestamp"].as_str().unwrap()) as i64),
                ]
            })
            .collect::<Vec<_>>();
        normalize_generated_clocks(state, &imported_ids, &clocks);
    }
    replace_generated_values(&mut expected, &replacements);
    assert_values(&actual, &expected, "state");
}

fn normalize_generated_clocks(value: &mut Value, imported: &[&Value], clocks: &[Value]) {
    match value {
        Value::Object(object) => {
            let generated = object.get("id").is_some_and(|id| !imported.contains(&id));
            if generated && object.contains_key("timestamp") {
                object.insert("timestamp".into(), json!("<generated-clock>"));
            }
            if object.get("labelTimestamp").is_some_and(|value| clocks.contains(value)) {
                object.insert("labelTimestamp".into(), json!("<generated-clock>"));
            }
            let projected_summary = object
                .get("role")
                .is_some_and(|role| role == "compactionSummary" || role == "branchSummary" || role == "custom");
            if projected_summary && object.get("timestamp").is_some_and(|value| clocks.contains(value)) {
                object.insert("timestamp".into(), json!("<generated-clock>"));
            }
            for value in object.values_mut() {
                normalize_generated_clocks(value, imported, clocks);
            }
        }
        Value::Array(array) => {
            for value in array {
                normalize_generated_clocks(value, imported, clocks);
            }
        }
        _ => {}
    }
}

fn replace_generated_values(value: &mut Value, pairs: &[(Value, Value)]) {
    if let Some((_, target)) = pairs.iter().find(|(source, _)| value == source) {
        *value = target.clone();
        return;
    }
    match value {
        Value::Object(object) => {
            for value in object.values_mut() {
                replace_generated_values(value, pairs);
            }
        }
        Value::Array(array) => {
            for value in array {
                replace_generated_values(value, pairs);
            }
        }
        _ => {}
    }
}

fn assert_values(actual: &Value, expected: &Value, path: &str) {
    match (actual, expected) {
        (Value::Object(a), Value::Object(b)) => {
            assert_eq!(a.len(), b.len(), "{path}: keys {:?} vs {:?}", a.keys(), b.keys());
            for (key, value) in a {
                assert_values(value, &b[key], &format!("{path}.{key}"));
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            assert_eq!(a.len(), b.len(), "{path}");
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                assert_values(a, b, &format!("{path}[{i}]"));
            }
        }
        _ => assert_eq!(actual, expected, "{path}"),
    }
}

#[test]
fn reciprocal_lifecycle_preserves_all_entry_bytes_tree_labels_and_context() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_str().unwrap();
    let mut ts = source();
    let path = created(&mut ts, dir, "lifecycle");
    let initial = fs::read(&path).unwrap();
    let imported: Vec<Value> = String::from_utf8(initial.clone())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let root = imported[1]["id"].as_str().unwrap();
    let commands = json!([
        {"op":"thinking","text":"high"}, {"op":"model","text":"fixture"},
        {"op":"assistant","text":"First response 😀"},
        {"op":"label","target":root,"text":"bookmark"},
        {"op":"custom","text":"state 漢字"},
        {"op":"branch","target":root},
        {"op":"summary","target":root,"text":"abandoned branch"},
        {"op":"user","text":"retained user"},
        {"op":"compaction","target":"$7","text":"summary"},
        {"op":"update","target":"$8","text":"  edited summary  "},
        {"op":"label","target":"$7","text":"keep"},
        {"op":"label","target":root},
        {"op":"assistant","text":"After compaction"}
    ]);
    let expected = call(&mut ts, json!({"id":2,"mode":"open","path":path,"commands":commands}));
    fs::write(&path, &initial).unwrap();
    let mut manager = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    let kept = append_lifecycle_fixture(&mut manager, root);
    assert_reciprocal_state(snapshot(&manager), expected["state"].clone(), &imported);
    // Both implementations read each other's physical bytes, not an in-memory projection.
    let native_bytes = fs::read(&path).unwrap();
    let read_back = call(&mut ts, json!({"id":3,"mode":"open","path":path}));
    let reopened = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    assert_eq!(snapshot(&reopened), read_back["state"]);
    assert_eq!(fs::read(&path).unwrap(), native_bytes);

    let extracted = call(
        &mut ts,
        json!({"id":6,"mode":"open","path":path,"commands":[{"op":"extract","target":reopened.get_leaf_id()}]}),
    );
    let mut extracted_native = SessionManager::open(&path.as_str().into(), None, None).unwrap();
    extracted_native
        .create_branched_session(reopened.get_leaf_id().unwrap())
        .unwrap();
    let extracted_imports = reopened
        .get_entries()
        .iter()
        .map(|entry| serde_json::to_value(entry).unwrap())
        .collect::<Vec<_>>();
    assert_reciprocal_state(
        snapshot(&extracted_native),
        extracted["state"].clone(),
        &extracted_imports,
    );
    let read = call(
        &mut ts,
        json!({"id":7,"mode":"open","path":extracted_native.get_session_file()}),
    );
    assert_eq!(
        snapshot(&SessionManager::open(extracted_native.get_session_file().unwrap(), None, None).unwrap()),
        read["state"]
    );

    assert_reciprocal_forks(&mut ts, &path, dir, &kept, &reopened);
}

fn assert_reciprocal_forks(
    ts: &mut oracle::TsOracle,
    path: &str,
    dir: &str,
    kept: &JsString,
    reopened: &SessionManager,
) {
    use pi_coding_agent::core::session_manager::NewSessionOptions;
    // Full, empty, and selected forks are read by the other implementation.
    for (selection, source_selection) in [
        (None, Value::Null),
        (
            Some(pi_coding_agent::core::session_manager::ForkEntrySelection::None),
            Value::Null,
        ),
        (
            Some(pi_coding_agent::core::session_manager::ForkEntrySelection::From(
                kept.clone(),
            )),
            json!(kept),
        ),
    ] {
        let options = Some(NewSessionOptions {
            id: Some("forked".into()),
            ..Default::default()
        });
        let native =
            SessionManager::fork_from(&path.into(), &dir.into(), Some(&dir.into()), options, selection.clone())
                .unwrap();
        let native_state = snapshot(&native);
        let native_file = native.get_session_file().unwrap().to_utf8().unwrap();
        let native_bytes = fs::read(&native_file).unwrap();
        fs::remove_file(&native_file).unwrap();
        let mut request = json!({"id":4,"mode":"fork","path":path,"cwd":dir,"dir":dir,"sessionId":"forked"});
        if selection.is_some() {
            request["from"] = source_selection;
        }
        let peer = call(ts, request);
        let mut imported = reopened
            .get_entries()
            .iter()
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect::<Vec<_>>();
        // A fixed supplied session id still has an independently allocated clock.
        imported.push(json!({"id":"forked"}));
        let mut actual = native_state;
        let mut expected = peer["state"].clone();
        actual["header"]["timestamp"] = expected["header"]["timestamp"].clone();
        let native_stamp = native.get_header().unwrap().timestamp().to_utf8().unwrap();
        let source_stamp = expected["header"]["timestamp"].as_str().unwrap();
        actual["bytes"] = json!(actual["bytes"].as_str().unwrap().replace(&native_stamp, source_stamp));
        actual["path"] = expected["path"].clone();
        assert_reciprocal_state(actual, expected.take(), &imported);
        fs::write(&native_file, &native_bytes).unwrap();
        let read = call(ts, json!({"id":5,"mode":"open","path":native.get_session_file()}));
        assert_eq!(
            snapshot(&SessionManager::open(native.get_session_file().unwrap(), None, None).unwrap()),
            read["state"]
        );
        fs::remove_file(&native_file).unwrap();
        let peer_file = peer["state"]["path"].as_str().unwrap();
        if peer_file != native_file {
            fs::remove_file(peer_file).unwrap();
        }
    }
}

fn append_lifecycle_fixture(manager: &mut SessionManager, root: &str) -> JsString {
    use pi_coding_agent::core::session_manager::CompactionAppendOptions;
    manager.append_thinking_level_change(&"high".into()).unwrap();
    manager
        .append_model_change(&"anthropic".into(), &"fixture".into())
        .unwrap();
    manager.append_message(assistant("First response 😀")).unwrap();
    manager
        .append_label_change(&root.into(), Some(&"bookmark".into()))
        .unwrap();
    manager
        .append_custom_entry(
            &"state".into(),
            Some(json!({"text":"state 漢字","nested":{"n":2}}).into()),
        )
        .unwrap();
    manager.branch(&root.into()).unwrap();
    manager
        .branch_with_summary(
            Some(&root.into()),
            &"abandoned branch".into(),
            Some(json!({"source":"repin"}).into()),
            Some(false),
        )
        .unwrap();
    let kept = manager.append_message(user("retained user")).unwrap();
    let compaction = manager
        .append_compaction(
            &"summary".into(),
            &kept,
            123.0,
            CompactionAppendOptions {
                details: Some(json!({"source":"repin"}).into()),
                from_hook: Some(false),
                duration_ms: Some(42.0),
                ..Default::default()
            },
        )
        .unwrap();
    manager
        .update_compaction_summary(&compaction, &"  edited summary  ".into())
        .unwrap();
    manager.append_label_change(&kept, Some(&"keep".into())).unwrap();
    manager.append_label_change(&root.into(), None).unwrap();
    manager.append_message(assistant("After compaction")).unwrap();
    kept
}
