//! Live post-pin archive-list delta: command responses and real shared storage.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use indexmap::IndexMap;
use pi_coding_agent::cli::server_worker::list_visible_session_ids_among;
use pi_coding_agent::core::session_archive_storage::archive_persisted_session;
use pi_coding_agent::core::session_control_db::{
    ResumeSessionMetadataOptions, RuntimeMailboxListenerRecord, list_active_main_session_ids,
    list_resume_session_metadata, read_runtime_mailbox_listener, retain_control_db_connection,
};
use serde::Serialize;

use super::{
    EnvironmentGuard, JsString, OsString, RuntimeMailboxAddress, SERVER_ENVIRONMENT_LOCK, Value, WorkerSetup,
    WritableSessionMetadata, format_iso_millis, get_control_db_path, json, oracle, read_session_metadata,
    register_runtime_mailbox_listener, run_command, source_request, stringify_lossless, worker_state,
    write_session_metadata,
};

const FIRST_TIME: &str = "2026-01-01T00:00:00.000Z";
const SECOND_TIME: &str = "2026-01-02T00:00:00.000Z";
const THIRD_TIME: &str = "2026-01-03T00:00:00.000Z";
const FOURTH_TIME: &str = "2026-01-04T00:00:00.000Z";

#[derive(Serialize)]
struct Seed {
    metadata: WritableSessionMetadata,
    transcript: String,
    archive: bool,
}

impl Seed {
    fn new(root: &Path, file: &str, id: &str, message: &str, time: &str) -> Self {
        let path = root.join("sessions").join(format!("{file}.jsonl"));
        let mut entries = vec![json!({"type":"session","version":3,"id":id,"timestamp":time,"cwd":root})];
        if !message.is_empty() {
            entries.push(json!({"type":"message","id":"e1","parentId":null,"timestamp":time,
                "message":{"role":"user","content":message,"timestamp":1}}));
        }
        Self {
            metadata: WritableSessionMetadata {
                session_path: path.to_str().unwrap().into(),
                id: id.into(),
                cwd: root.to_str().unwrap().into(),
                name: None,
                parent_session_path: None,
                archived_at: None,
                is_archived: Some(false),
                is_subagent: Some(false),
                subagent_name: None,
                model_provider: None,
                model_id: None,
                thinking_level: None,
                created_at: time.into(),
                modified_at: time.into(),
                message_count: (entries.len() - 1) as i64,
                first_message: message.into(),
            },
            transcript: entries.into_iter().map(|entry| format!("{entry}\n")).collect(),
            archive: false,
        }
    }

    fn archived(mut self) -> Self {
        self.archive = true;
        self
    }

    fn subagent(mut self) -> Self {
        self.metadata.is_subagent = Some(true);
        self.metadata.parent_session_path = Some("/fixture/parent.jsonl".into());
        self
    }

    fn plain_path(&self) -> PathBuf {
        self.metadata.session_path.to_utf8_lossy().into()
    }

    fn path(&self) -> PathBuf {
        if self.archive {
            self.plain_path().with_extension("jsonl.zst")
        } else {
            self.plain_path()
        }
    }
}

struct ArchiveFixture {
    root: tempfile::TempDir,
    db: JsString,
    env: Vec<(String, String)>,
    source: oracle::TsOracle,
}

impl ArchiveFixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("agent");
        std::fs::create_dir(&agent).unwrap();
        let env = vec![
            (
                pi_coding_agent::config::env_state_dir(),
                root.path().display().to_string(),
            ),
            (pi_coding_agent::config::env_agent_dir(), agent.display().to_string()),
        ];
        let mut source_env = env
            .iter()
            .map(|(k, v)| (k.as_str(), OsString::from(v)))
            .collect::<Vec<_>>();
        source_env.push(("PI_APPROVED_DELTA", "1".into()));
        let source = oracle::TsOracle::spawn_with_environment(
            "archive-list-oracle.mts",
            "packages/coding-agent/src/cli/server-session-admin.ts",
            &source_env,
        );
        let db = get_control_db_path(root.path().to_str().unwrap());
        Self { root, db, env, source }
    }

    fn row(&self, file: &str, id: &str, message: &str, time: &str) -> Seed {
        Seed::new(self.root.path(), file, id, message, time)
    }

    fn seed_source(&mut self, rows: &[Seed]) {
        let actual = source_request(&mut self.source, &json!({"op":"seed","rows":rows}));
        let paths = rows.iter().map(Seed::path).collect::<Vec<_>>();
        assert_eq!(actual.to_serde().unwrap(), json!(paths));
    }

    fn seed_native(&self, rows: &[Seed]) {
        let _retained = retain_control_db_connection(&self.db).unwrap();
        for row in rows {
            let path = row.plain_path();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &row.transcript).unwrap();
            write_session_metadata(&self.db, &row.metadata).unwrap();
            if row.archive {
                let archived = archive_persisted_session(&self.db, &row.metadata.session_path).unwrap();
                assert_eq!(archived.to_utf8_lossy(), row.path().to_str().unwrap());
            }
        }
    }

    fn source_command(&mut self, frame: &Value) -> String {
        stringify_lossless(&source_request(
            &mut self.source,
            &json!({"op":"command","frame":frame}),
        ))
    }

    async fn native_command(&self, frame: Value) -> String {
        let _env = EnvironmentGuard::new(&self.env);
        run_command(frame, None).await
    }

    async fn compare_command(&mut self, frame: Value) -> Value {
        let expected = self.source_command(&frame);
        let actual = self.native_command(frame.clone()).await;
        assert_eq!(actual, expected, "approved delta command: {frame}");
        serde_json::from_str(&actual).unwrap()
    }

    fn assert_metadata(&mut self, path: &Path) -> Value {
        let expected = source_request(&mut self.source, &json!({"op":"metadata","path":path}));
        let actual = serde_json::to_value(read_session_metadata(&self.db, path.to_str().unwrap()).unwrap()).unwrap();
        assert_eq!(actual, expected.to_serde().unwrap());
        actual
    }

    fn register_stale_listener(&self, row: &Seed) -> RuntimeMailboxAddress {
        let address = RuntimeMailboxAddress {
            session_id: row.metadata.id.clone(),
            agent_id: None,
        };
        register_runtime_mailbox_listener(
            &self.db,
            &address,
            2_000_000_000,
            Some(&row.metadata.session_path),
            Default::default(),
        )
        .unwrap();
        assert!(self.listener(&address).is_some());
        address
    }

    fn listener(&self, address: &RuntimeMailboxAddress) -> Option<RuntimeMailboxListenerRecord> {
        read_runtime_mailbox_listener(&self.db, address).unwrap()
    }
}

fn list_frame() -> Value {
    json!({"id":"list-archive","type":"list_archived_sessions"})
}

fn unarchive_frame(id: &str) -> Value {
    json!({"id":"restore-archive","type":"unarchive_session","sessionId":id})
}

fn response(result: &Value) -> &Value {
    &result["responses"][0]
}

fn session_paths(result: &Value) -> Vec<PathBuf> {
    let reply = response(result);
    assert_eq!(reply["success"], true);
    reply["data"]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| PathBuf::from(entry["sessionPath"].as_str().unwrap()))
        .collect()
}

#[tokio::test]
async fn archive_list_delta_empty_candidates_skip_unrelated_reconciliation() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let mut fixture = ArchiveFixture::new();
    let active = fixture.row("active", "active", "unrelated active", FIRST_TIME);
    let address = {
        fixture.seed_native(std::slice::from_ref(&active));
        fixture.register_stale_listener(&active)
    };
    let before = fixture.listener(&address);
    assert!(session_paths(&fixture.compare_command(list_frame()).await).is_empty());
    assert_eq!(
        fixture.listener(&address),
        before,
        "listing no archived candidates must not retire an unrelated mailbox listener"
    );
}

#[tokio::test]
async fn archive_list_delta_filters_eligibility_before_active_visibility() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let mut fixture = ArchiveFixture::new();
    let unrelated = fixture.row("unrelated", "unrelated", "unrelated active", FIRST_TIME);
    fixture.seed_native(std::slice::from_ref(&unrelated));
    let address = fixture.register_stale_listener(&unrelated);
    let subagent_archive = fixture
        .row("main-archive", "subagent", "main archive", SECOND_TIME)
        .archived();
    let expected_path = subagent_archive.path();
    fixture.seed_source(&[
        fixture.row("empty-archive", "unrelated", "", THIRD_TIME).archived(),
        fixture.row("resident-active", "supervisor", "resident active", FIRST_TIME),
        fixture
            .row("resident-archive", "supervisor", "resident archive", FOURTH_TIME)
            .archived(),
        fixture
            .row("subagent-active", "subagent", "active subagent", FIRST_TIME)
            .subagent(),
        subagent_archive,
        fixture
            .row("archived-subagent", "hidden-child", "archived subagent", FOURTH_TIME)
            .subagent()
            .archived(),
    ]);
    let before = fixture.listener(&address);
    let missing = fixture.compare_command(unarchive_frame("unrelated")).await;
    assert_eq!(response(&missing)["error"]["code"], "not_found");
    assert_eq!(
        fixture.listener(&address),
        before,
        "refusing an ineligible archive must not retire an unrelated listener"
    );
    let listed = fixture.compare_command(list_frame()).await;
    assert_eq!(session_paths(&listed), [expected_path]);
    assert_eq!(
        fixture.listener(&address),
        before,
        "no eligible archive intersects an active main ID"
    );
}

#[tokio::test]
async fn archive_list_delta_visible_duplicates_and_newest_restore_bidirectionally() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let mut fixture = ArchiveFixture::new();
    let visible = fixture.row("visible-active", "visible", "visible active copy", FOURTH_TIME);
    let empty = fixture.row("empty-active", "empty", "", FOURTH_TIME);
    let hidden = fixture
        .row("visible-archive", "visible", "hidden archive", THIRD_TIME)
        .archived();
    let newest = fixture
        .row("newer-archive", "empty", "newer archive", SECOND_TIME)
        .archived();
    let older = fixture
        .row("older-archive", "empty", "older archive", FIRST_TIME)
        .archived();
    let visible_path = visible.path();
    let hidden_path = hidden.path();
    let archived_path = newest.path();
    let restored_path = newest.plain_path();
    let restored_transcript = newest.transcript.clone();
    let older_path = older.path();
    fixture.seed_source(&[visible, empty, hidden, newest, older]);

    let active_list = fixture
        .compare_command(json!({"id":"active","type":"list_sessions"}))
        .await;
    assert_eq!(session_paths(&active_list), [visible_path]);
    let listed = fixture.compare_command(list_frame()).await;
    assert_eq!(session_paths(&listed).as_slice(), std::slice::from_ref(&archived_path));
    assert_eq!(
        response(&listed)["data"]["sessions"][0]["firstMessage"],
        "newer archive"
    );
    let hidden_restore = fixture.compare_command(unarchive_frame("visible")).await;
    assert_eq!(response(&hidden_restore)["error"]["code"], "not_found");
    assert!(hidden_path.exists());

    let native = fixture.native_command(unarchive_frame("empty")).await;
    let native_result: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response(&native_result)["success"], true);
    assert_eq!(std::fs::read_to_string(&restored_path).unwrap(), restored_transcript);
    assert!(!archived_path.exists());
    assert_eq!(fixture.assert_metadata(&restored_path)["isArchived"], false);
    assert_eq!(fixture.assert_metadata(&archived_path), Value::Null);

    // The native writer archives the same transcript again. The approved TS command
    // must now read the native index, restore it, and return the same wire response.
    archive_persisted_session(&fixture.db, &JsString::from(restored_path.to_str().unwrap())).unwrap();
    assert_eq!(fixture.assert_metadata(&archived_path)["isArchived"], true);
    let listed_again = fixture.compare_command(list_frame()).await;
    assert_eq!(
        session_paths(&listed_again).as_slice(),
        std::slice::from_ref(&archived_path)
    );
    let source = fixture.source_command(&unarchive_frame("empty"));
    assert_eq!(native, source);
    assert_eq!(std::fs::read_to_string(&restored_path).unwrap(), restored_transcript);
    assert!(!archived_path.exists());
    assert_eq!(fixture.assert_metadata(&restored_path)["isArchived"], false);
    assert!(older_path.exists());
    assert_eq!(fixture.assert_metadata(&older_path)["isArchived"], true);
}

#[tokio::test]
async fn archive_list_delta_caps_only_the_list_after_eligibility_and_deduplication() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let mut fixture = ArchiveFixture::new();
    let mut rows = (0..501)
        .map(|index| {
            let id = format!("archive-{index:03}");
            let modified = format_iso_millis(1_767_225_600_000 + index * 1_000);
            fixture.row(&id, &id, &id, &modified).archived()
        })
        .collect::<Vec<_>>();
    let oldest = rows[0].plain_path();
    let oldest_archive = rows[0].path();
    let newest = fixture
        .row("newest-duplicate", "archive-500", "newest duplicate", FOURTH_TIME)
        .archived();
    let newest_path = newest.path();
    rows.extend([
        newest,
        fixture.row("empty-archive", "empty", "", FOURTH_TIME).archived(),
        fixture
            .row("resident-archive", "architect", "resident", FOURTH_TIME)
            .archived(),
    ]);
    fixture.seed_native(&rows);
    let listed = fixture.compare_command(list_frame()).await;
    let paths = session_paths(&listed);
    assert_eq!(paths.len(), 500);
    assert_eq!(paths[0], newest_path);
    assert_eq!(paths[499], rows[1].path());
    assert!(!paths.contains(&oldest_archive));
    assert!(!paths.contains(&rows[500].path()));

    let native = fixture.native_command(unarchive_frame("archive-000")).await;
    let restored: Value = serde_json::from_str(&native).unwrap();
    assert_eq!(response(&restored)["success"], true);
    assert_eq!(response(&restored)["data"]["session"]["sessionPath"], json!(oldest));
    assert_eq!(std::fs::read_to_string(&oldest).unwrap(), rows[0].transcript);
    assert!(!oldest_archive.exists());
    assert_eq!(fixture.assert_metadata(&oldest)["isArchived"], false);
    archive_persisted_session(&fixture.db, &JsString::from(oldest.to_str().unwrap())).unwrap();
    let source = fixture.source_command(&unarchive_frame("archive-000"));
    assert_eq!(native, source);
    assert!(!oldest_archive.exists());
    assert_eq!(fixture.assert_metadata(&oldest)["isArchived"], false);
}

#[tokio::test]
async fn archive_list_delta_index_queries_cross_read_both_writers() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let mut fixture = ArchiveFixture::new();
    fixture.seed_source(&[
        fixture.row("main-a", "main", "active main", FIRST_TIME),
        fixture.row("empty-active", "empty", "", FIRST_TIME),
        fixture
            .row("active-child", "child", "active child", SECOND_TIME)
            .subagent(),
        fixture
            .row("scope/a", "archive", "first archive", FIRST_TIME)
            .archived(),
    ]);
    let newer = fixture
        .row("scope/z", "archive", "newer archive", SECOND_TIME)
        .archived();
    let newest = fixture
        .row("outside", "outside", "outside prefix", THIRD_TIME)
        .archived();
    let expected_unscoped = vec![
        newest.path(),
        newer.path(),
        fixture.root.path().join("sessions/scope/a.jsonl.zst"),
    ];
    fixture.seed_native(&[
        fixture.row("main-b", "main", "duplicate active main", SECOND_TIME),
        fixture.row("resident", "supervisor", "resident", FIRST_TIME),
        fixture
            .row("archived-child", "archived-child", "archived child", FOURTH_TIME)
            .subagent()
            .archived(),
        newer,
        newest,
    ]);

    let mut native = list_active_main_session_ids(&fixture.db).unwrap();
    native.sort();
    let source = source_request(&mut fixture.source, &json!({"op":"activeIds"}));
    assert_eq!(serde_json::to_value(&native).unwrap(), source.to_serde().unwrap());
    assert_eq!(native, ["empty", "main", "main", "supervisor"]);

    let mut options = ResumeSessionMetadataOptions {
        archived: true,
        cwd: None,
        session_path_prefix: None,
    };
    assert_resume_query(&mut fixture, &options, &expected_unscoped);
    options.cwd = Some(fixture.root.path().to_str().unwrap().into());
    options.session_path_prefix = Some(fixture.root.path().join("sessions/scope/").to_str().unwrap().into());
    assert_resume_query(&mut fixture, &options, &expected_unscoped[1..]);
    options.cwd = Some("/not-the-fixture-cwd".into());
    assert_resume_query(&mut fixture, &options, &[]);
}

fn assert_resume_query(fixture: &mut ArchiveFixture, options: &ResumeSessionMetadataOptions, expected: &[PathBuf]) {
    let native = list_resume_session_metadata(&fixture.db, options).unwrap();
    let source = source_request(&mut fixture.source, &json!({"op":"resume","options":options}));
    assert_eq!(serde_json::to_value(&native).unwrap(), source.to_serde().unwrap());
    let paths = native
        .iter()
        .map(|row| PathBuf::from(row.session_path.to_utf8_lossy()))
        .collect::<Vec<_>>();
    assert_eq!(paths, expected);
}

#[tokio::test]
async fn archive_list_delta_intersection_uses_normal_worker_visibility_and_reconciles() {
    let _lock = SERVER_ENVIRONMENT_LOCK.lock().await;
    let mut fixture = ArchiveFixture::new();
    let unrelated = fixture.row("unrelated", "unrelated", "unrelated active", FIRST_TIME);
    fixture.seed_native(std::slice::from_ref(&unrelated));
    fixture.seed_native(&[
        fixture.row("resumable", "resumable", "resumable", FIRST_TIME),
        fixture.row("empty-ended", "empty-ended", "", FIRST_TIME),
        fixture.row("owned", "owned", "", FIRST_TIME),
        fixture.row("tool", "tool", "tool session", FIRST_TIME),
        fixture.row("child", "child", "child", FIRST_TIME).subagent(),
    ]);
    let candidates: HashSet<JsString> = ["resumable", "empty-ended", "owned", "tool", "child", "missing"]
        .into_iter()
        .map(JsString::from)
        .collect();
    let workers = [("owned", false), ("tool", true)]
        .into_iter()
        .map(|(id, tool)| {
            let mut worker = worker_state(WorkerSetup::ManagedRunning);
            worker.session_id = id.into();
            worker.tool_session = tool;
            (JsString::from(id), Arc::new(Mutex::new(worker)))
        })
        .collect::<IndexMap<_, _>>();
    let address = fixture.register_stale_listener(&unrelated);
    let native = list_visible_session_ids_among(&fixture.db, &workers, &candidates).unwrap();
    assert!(
        fixture.listener(&address).is_none(),
        "an intersecting candidate still uses normal runtime reconciliation"
    );
    fixture.register_stale_listener(&unrelated);
    let source = source_request(
        &mut fixture.source,
        &json!({
            "op":"visibleIds", "candidates":candidates,
            "workers":[{"sessionId":"owned","toolSession":false},{"sessionId":"tool","toolSession":true}],
        }),
    );
    assert!(fixture.listener(&address).is_none());
    let mut native = native.into_iter().collect::<Vec<_>>();
    native.sort();
    assert_eq!(serde_json::to_value(&native).unwrap(), source.to_serde().unwrap());
    assert_eq!(native, ["owned", "resumable"]);
}
