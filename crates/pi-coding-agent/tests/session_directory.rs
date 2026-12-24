//! Port of `packages/coding-agent/test/session-directory.test.ts`.

use pi_js_compat::js_json::JsString;
use std::sync::Arc;

use pi_coding_agent::core::session_control_db::WritableSessionMetadata;
use pi_coding_agent::core::session_control_db::{
    RuntimeMailboxAddress, get_control_db_path, list_active_session_metadata_by_id, list_runtime_mailbox_listeners,
    read_session_health, register_runtime_mailbox_listener, retain_control_db_connection, write_session_goal,
    write_session_health, write_session_metadata,
};
use pi_coding_agent::core::session_directory::{SessionDirectoryOptions, list_sessions, read_session_directory_entry};
use pi_coding_agent::core::session_health::{SessionCheckStatus, SessionLiveStatus, empty_session_health};
use tempfile::TempDir;

struct Fixture {
    _temp_dir: TempDir,
    control_db_path: String,
}

impl Fixture {
    fn new() -> Self {
        let temp_dir = tempfile::tempdir().expect("temp dir");
        let control_db_path =
            get_control_db_path(pi_js_compat::node_fs::decode_node_path((temp_dir.path()).as_os_str()))
                .to_utf8()
                .expect("fixture control path is scalar");
        Self {
            _temp_dir: temp_dir,
            control_db_path,
        }
    }

    fn write_session(&self, id: &str, overrides: SessionOverrides<'_>) {
        let session_path = overrides
            .session_path
            .map_or_else(|| format!("/sessions/{id}.jsonl"), str::to_owned);
        write_session_metadata(
            &self.control_db_path,
            &WritableSessionMetadata {
                session_path: session_path.clone().into(),
                id: id.to_owned().into(),
                cwd: overrides.cwd.unwrap_or("/repo/default").to_owned().into(),
                name: overrides.name.map(JsString::from),
                parent_session_path: None,
                archived_at: overrides.archived_at.map(str::to_owned),
                is_archived: None,
                is_subagent: overrides.is_subagent,
                subagent_name: None,
                model_provider: None,
                model_id: None,
                thinking_level: None,
                created_at: "2026-01-01T00:00:00.000Z".to_owned().into(),
                modified_at: overrides
                    .modified_at
                    .unwrap_or("2026-01-01T00:10:00.000Z")
                    .to_owned()
                    .into(),
                message_count: 1,
                first_message: "hello".to_owned().into(),
            },
        )
        .expect("write metadata");
        if let Some(goal) = overrides.goal {
            write_session_goal(
                &self.control_db_path,
                &session_path,
                Some(&format!("{{\"objective\":\"{goal}\"}}").into()),
            )
            .expect("write goal");
        }
    }

    fn register_listener(&self, session_id: &str, pid: u32, session_path: Option<&str>) {
        register_runtime_mailbox_listener(
            &self.control_db_path,
            &RuntimeMailboxAddress {
                agent_id: None,
                session_id: session_id.to_owned().into(),
            },
            pid,
            session_path.map(JsString::from).as_ref(),
            Default::default(),
        )
        .expect("register listener");
    }
}

#[derive(Default)]
struct SessionOverrides<'a> {
    is_subagent: Option<bool>,
    archived_at: Option<&'a str>,
    name: Option<&'a str>,
    cwd: Option<&'a str>,
    goal: Option<&'a str>,
    session_path: Option<&'a str>,
    modified_at: Option<&'a str>,
}

fn fixed_now() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is after the Unix epoch");
    i64::try_from(elapsed.as_millis()).expect("timestamp fits in i64")
}

fn eleven_minutes_from_now() -> i64 {
    fixed_now() + 11 * 60 * 1000
}

fn always_alive() -> Arc<dyn Fn(u32) -> bool + Send + Sync> {
    Arc::new(|_| true)
}

fn never_alive() -> Arc<dyn Fn(u32) -> bool + Send + Sync> {
    Arc::new(|_| false)
}

fn options(now_ms: i64) -> SessionDirectoryOptions {
    SessionDirectoryOptions {
        now_ms: Some(now_ms),
        include_ended: None,
        include_subagents: None,
        is_runtime_process_alive: None,
    }
}

#[cfg(target_os = "linux")]
#[test]
fn same_pid_in_another_namespace_lives_only_until_heartbeat_expires() {
    use pi_coding_agent::core::session_directory::find_other_session_writer;
    use std::os::unix::fs::MetadataExt;
    let fixture = Fixture::new();
    let db = JsString::from(&fixture.control_db_path);
    let pid = std::process::id();
    let namespace = std::fs::metadata("/proc/self/ns/pid").unwrap().ino();
    for id in ["foreign", "local"] {
        fixture.write_session(id, Default::default());
    }
    fixture.register_listener("foreign", pid, None);
    rusqlite::Connection::open(&fixture.control_db_path).unwrap().execute(
        "UPDATE runtime_mailbox_listeners SET runtime_instance_id = json_set(runtime_instance_id, '$.pidNamespace', ?)",
        [namespace + 1],
    ).unwrap();
    fixture.register_listener("local", pid, None);
    let live = list_sessions(&db, &options(fixed_now())).unwrap();
    assert_eq!(live.len(), 2);
    assert!(live.iter().all(|entry| entry.eligible_to_receive));
    let writer = find_other_session_writer(&db, &"foreign".into(), &options(fixed_now())).unwrap();
    assert_eq!(writer, Some(pid));
    list_sessions(&db, &options(eleven_minutes_from_now())).unwrap();
    let listeners = list_runtime_mailbox_listeners(&db).unwrap();
    assert_eq!(listeners.len(), 1);
    assert_eq!(listeners[0].session_id, "local");
}

#[test]
fn lists_sessions_with_purpose_metadata_and_live_pid_health() {
    let fixture = Fixture::new();
    fixture.write_session(
        "session-a",
        SessionOverrides {
            name: Some("Alpha"),
            goal: Some("ship feature"),
            cwd: Some("/repo/a"),
            ..Default::default()
        },
    );
    fixture.register_listener("session-a", std::process::id(), None);

    let sessions =
        list_sessions(&JsString::from(&fixture.control_db_path), &options(fixed_now())).expect("list sessions");

    assert_eq!(sessions.len(), 1);
    let entry = &sessions[0];
    assert_eq!(entry.session_id, "session-a");
    assert_eq!(entry.name.clone(), Some(JsString::from("Alpha")));
    assert_eq!(entry.goal.clone(), Some(JsString::from("ship feature")));
    assert_eq!(entry.cwd.clone(), Some(JsString::from("/repo/a")));
    assert_eq!(entry.pid, Some(std::process::id()));
    assert_eq!(entry.check_status, SessionCheckStatus::Ok);
    assert!(entry.eligible_to_receive);
    assert_eq!(entry.agent_generation, 1);
}

/// A heartbeat refreshed between the directory's clock read and its listener read must not look
/// future-dated: frozen reported the live session ended in that window (approved fix 2026-12-05).
#[test]
fn concurrent_heartbeat_refreshes_never_end_a_live_session() {
    let fixture = Fixture::new();
    fixture.write_session("session-live", SessionOverrides::default());
    fixture.register_listener("session-live", std::process::id(), None);
    let control_db_path = JsString::from(&fixture.control_db_path);
    let wall_clock = SessionDirectoryOptions {
        now_ms: None,
        include_ended: None,
        include_subagents: None,
        is_runtime_process_alive: None,
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while std::time::Instant::now() < deadline {
                fixture.register_listener("session-live", std::process::id(), None);
            }
        });
        while std::time::Instant::now() < deadline {
            let sessions = list_sessions(&control_db_path, &wall_clock).expect("list sessions");
            assert_eq!(sessions[0].status, SessionLiveStatus::Running, "{:?}", sessions[0]);
        }
    });
}

#[test]
fn does_not_claim_listener_ownership_while_listing_another_live_process() {
    let fixture = Fixture::new();
    fixture.write_session("session-owned", SessionOverrides::default());
    fixture.register_listener("session-owned", 111, Some("/sessions/session-owned.jsonl"));

    let mut list_options = options(fixed_now());
    list_options.is_runtime_process_alive = Some(always_alive());
    list_sessions(&JsString::from(&fixture.control_db_path), &list_options).expect("list sessions");

    let listeners = list_runtime_mailbox_listeners(&fixture.control_db_path).expect("listeners");
    assert_eq!(listeners.len(), 1);
    assert_eq!(listeners[0].session_id, "session-owned");
    assert_eq!(listeners[0].pid, 111);
    assert_eq!(
        listeners[0].session_path.as_deref(),
        Some("/sessions/session-owned.jsonl")
    );
    let health = read_session_health(&fixture.control_db_path, &JsString::from("session-owned"))
        .expect("health")
        .expect("row");
    assert_eq!(health.pid, Some(111));
    assert_eq!(health.check_status, SessionCheckStatus::Ok);
}

#[test]
fn keeps_sticky_dead_sessions_skipped_until_generation_advances() {
    let fixture = Fixture::new();
    fixture.write_session("session-dead", SessionOverrides::default());
    let mut health = empty_session_health("session-dead", "2026-01-01T00:00:00.000Z");
    health.agent_generation = 1;
    health.pid = Some(999_999);
    health.check_status = SessionCheckStatus::Dead;
    health.checked_generation = Some(1);
    health.last_checked_at = Some("2026-01-01T00:01:00.000Z".to_owned());
    write_session_health(&fixture.control_db_path, &health).expect("write health");

    let first = list_sessions(&JsString::from(&fixture.control_db_path), &options(fixed_now())).expect("first list");
    assert_eq!(first[0].check_status, SessionCheckStatus::Dead);
    assert!(!first[0].eligible_to_receive);

    fixture.register_listener("session-dead", std::process::id(), None);
    let after_restart =
        list_sessions(&JsString::from(&fixture.control_db_path), &options(fixed_now())).expect("second list");
    assert_eq!(after_restart[0].check_status, SessionCheckStatus::Ok);
    assert!(after_restart[0].eligible_to_receive);
    assert_eq!(after_restart[0].agent_generation, 2);
}

#[test]
fn does_not_revive_an_unbound_historical_session_from_a_reused_live_pid() {
    let fixture = Fixture::new();
    fixture.write_session("session-historical", SessionOverrides::default());
    let mut health = empty_session_health("session-historical", "2026-01-01T00:00:00.000Z");
    health.agent_generation = 1;
    health.pid = Some(std::process::id());
    health.last_active_at = Some("2026-01-01T00:00:00.000Z".to_owned());
    health.last_checked_at = Some("2026-01-01T00:00:00.000Z".to_owned());
    health.check_status = SessionCheckStatus::Ok;
    health.checked_generation = Some(1);
    write_session_health(&fixture.control_db_path, &health).expect("write health");

    let mut list_options = options(eleven_minutes_from_now());
    list_options.is_runtime_process_alive = Some(always_alive());
    let sessions = list_sessions(&JsString::from(&fixture.control_db_path), &list_options).expect("list");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].pid, None);
    assert_eq!(sessions[0].status, SessionLiveStatus::Ended);
    assert_eq!(sessions[0].check_status, SessionCheckStatus::Dead);
    assert!(!sessions[0].eligible_to_receive);
}

#[test]
fn expires_a_fresh_binding_when_its_pid_no_longer_belongs_to_a_pi_runtime() {
    let fixture = Fixture::new();
    fixture.write_session("session-fresh-reused-pid", SessionOverrides::default());
    fixture.register_listener("session-fresh-reused-pid", std::process::id(), None);

    let mut list_options = options(fixed_now());
    list_options.is_runtime_process_alive = Some(never_alive());
    let sessions = list_sessions(&JsString::from(&fixture.control_db_path), &list_options).expect("list");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].pid, None);
    assert_eq!(sessions[0].status, SessionLiveStatus::Ended);
    assert_eq!(sessions[0].check_status, SessionCheckStatus::Dead);
    assert!(
        list_runtime_mailbox_listeners(&fixture.control_db_path)
            .expect("listeners")
            .is_empty()
    );
}

#[test]
fn expires_a_stale_binding_when_its_pid_no_longer_belongs_to_a_pi_runtime() {
    let fixture = Fixture::new();
    fixture.write_session("session-stale", SessionOverrides::default());
    fixture.register_listener("session-stale", std::process::id(), None);

    let mut list_options = options(eleven_minutes_from_now());
    list_options.is_runtime_process_alive = Some(never_alive());
    let sessions = list_sessions(&JsString::from(&fixture.control_db_path), &list_options).expect("list");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].pid, None);
    assert_eq!(sessions[0].status, SessionLiveStatus::Ended);
    assert_eq!(sessions[0].check_status, SessionCheckStatus::Dead);
    assert!(
        list_runtime_mailbox_listeners(&fixture.control_db_path)
            .expect("listeners")
            .is_empty()
    );
}

#[test]
fn rejects_a_future_dated_heartbeat_when_its_pid_is_not_a_pi_runtime() {
    let fixture = Fixture::new();
    fixture.write_session("session-future", SessionOverrides::default());
    fixture.register_listener("session-future", std::process::id(), None);

    let mut list_options = options(fixed_now());
    list_options.is_runtime_process_alive = Some(never_alive());
    let sessions = list_sessions(&JsString::from(&fixture.control_db_path), &list_options).expect("list");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].pid, None);
    assert_eq!(sessions[0].status, SessionLiveStatus::Ended);
    assert_eq!(sessions[0].check_status, SessionCheckStatus::Dead);
    assert!(!sessions[0].eligible_to_receive);
    assert!(
        list_runtime_mailbox_listeners(&fixture.control_db_path)
            .expect("listeners")
            .is_empty()
    );
}

#[test]
fn does_not_abort_a_stale_supervisor_store_while_its_process_is_still_alive() {
    let fixture = Fixture::new();
    fixture.write_session("session-stale-live", SessionOverrides::default());
    fixture.register_listener("session-stale-live", std::process::id(), None);

    let sessions = list_sessions(
        &JsString::from(&fixture.control_db_path),
        &options(eleven_minutes_from_now()),
    )
    .expect("list");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].pid, Some(std::process::id()));
    assert_eq!(sessions[0].status, SessionLiveStatus::Ended);
    assert_eq!(sessions[0].check_status, SessionCheckStatus::Timeout);
    assert!(!sessions[0].eligible_to_receive);
    assert_eq!(
        list_runtime_mailbox_listeners(&fixture.control_db_path)
            .expect("listeners")
            .len(),
        1
    );
}

#[test]
fn retires_stale_listeners_while_listing() {
    let fixture = Fixture::new();
    fixture.write_session("session-stale", SessionOverrides::default());
    fixture.write_session("session-live", SessionOverrides::default());
    fixture.register_listener("session-stale", std::process::id(), None);
    fixture.register_listener("session-live", std::process::id() + 1, None);

    let mut list_options = options(eleven_minutes_from_now());
    let live_pid = std::process::id() + 1;
    list_options.is_runtime_process_alive = Some(Arc::new(move |pid| pid == live_pid));
    list_sessions(&JsString::from(&fixture.control_db_path), &list_options).expect("list");

    let stale = read_session_health(&fixture.control_db_path, &JsString::from("session-stale"))
        .expect("health")
        .expect("row");
    assert_eq!(stale.pid, None);
}

#[test]
fn excludes_ended_sessions_when_include_ended_is_false() {
    let fixture = Fixture::new();
    fixture.write_session("session-ended", SessionOverrides::default());
    let mut health = empty_session_health("session-ended", "2026-01-01T00:00:00.000Z");
    health.agent_generation = 1;
    health.check_status = SessionCheckStatus::Dead;
    health.checked_generation = Some(1);
    health.last_checked_at = Some("2026-01-01T00:01:00.000Z".to_owned());
    write_session_health(&fixture.control_db_path, &health).expect("write health");

    let mut list_options = options(fixed_now());
    list_options.include_ended = Some(false);
    assert!(
        list_sessions(&JsString::from(&fixture.control_db_path), &list_options)
            .expect("list")
            .is_empty()
    );
}

#[test]
fn keeps_global_inventory_on_the_current_main_session_binding() {
    let fixture = Fixture::new();
    fixture.write_session(
        "session-historical",
        SessionOverrides {
            cwd: Some("/repo/historical"),
            ..Default::default()
        },
    );
    fixture.write_session(
        "session-current",
        SessionOverrides {
            cwd: Some("/repo/current"),
            ..Default::default()
        },
    );
    fixture.register_listener("session-historical", std::process::id(), None);
    fixture.register_listener("session-current", std::process::id(), None);

    let mut list_options = options(fixed_now());
    list_options.include_ended = Some(false);
    let sessions = list_sessions(&JsString::from(&fixture.control_db_path), &list_options).expect("list");
    let ids: Vec<_> = sessions.iter().map(|entry| entry.session_id.clone()).collect();
    assert_eq!(ids, vec!["session-current"]);
    let health = read_session_health(&fixture.control_db_path, &JsString::from("session-historical"))
        .expect("health")
        .expect("row");
    assert_eq!(health.pid, None);
    assert_eq!(health.check_status, SessionCheckStatus::Dead);
}

#[test]
fn uses_session_path_as_the_deterministic_tie_break_for_duplicate_metadata() {
    let fixture = Fixture::new();
    fixture.write_session(
        "session-live",
        SessionOverrides {
            cwd: Some("/repo/historical"),
            session_path: Some("/sessions/a-historical.jsonl"),
            modified_at: Some("2026-01-01T00:11:00.000Z"),
            ..Default::default()
        },
    );
    fixture.write_session(
        "session-live",
        SessionOverrides {
            cwd: Some("/repo/current"),
            session_path: Some("/sessions/z-current.jsonl"),
            modified_at: Some("2026-01-01T00:11:00.000Z"),
            ..Default::default()
        },
    );
    fixture.register_listener("session-live", std::process::id(), None);

    let mut list_options = options(fixed_now());
    list_options.include_ended = Some(false);
    let sessions = list_sessions(&JsString::from(&fixture.control_db_path), &list_options).expect("list");

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, "session-live");
    assert_eq!(sessions[0].session_path, "/sessions/z-current.jsonl");
    assert_eq!(sessions[0].cwd.clone(), Some(JsString::from("/repo/current")));
}

#[test]
fn exact_directory_metadata_ignores_name_prefix_and_archived_collisions() {
    let fixture = Fixture::new();
    fixture.write_session(
        "target",
        SessionOverrides {
            session_path: Some("/sessions/a.jsonl"),
            ..Default::default()
        },
    );
    fixture.write_session(
        "target",
        SessionOverrides {
            session_path: Some("/sessions/z.jsonl"),
            is_subagent: Some(true),
            modified_at: Some("2026-01-01T00:11:00.000Z"),
            ..Default::default()
        },
    );
    fixture.write_session(
        "target",
        SessionOverrides {
            session_path: Some("/sessions/zz.jsonl"),
            archived_at: Some("2026-01-01T00:12:00.000Z"),
            ..Default::default()
        },
    );
    fixture.write_session(
        "target-extra",
        SessionOverrides {
            name: Some("target"),
            ..Default::default()
        },
    );
    let db = JsString::from(&fixture.control_db_path);
    let rows = list_active_session_metadata_by_id(&db, &"target".into()).unwrap();
    assert_eq!(
        rows.iter().map(|row| row.session_path.clone()).collect::<Vec<_>>(),
        vec!["/sessions/z.jsonl", "/sessions/a.jsonl"]
    );
    assert_eq!(rows[0].is_subagent, Some(true));
    assert!(
        list_active_session_metadata_by_id(&db, &"tar".into())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn exact_directory_entry_reconciles_target_and_competing_pid_only() {
    let fixture = Fixture::new();
    for id in ["target", "older", "unrelated"] {
        fixture.write_session(id, SessionOverrides::default());
    }
    let pid = std::process::id();
    fixture.register_listener("target", pid, None);
    fixture.register_listener("unrelated", pid + 1, None);
    let db = JsString::from(&fixture.control_db_path);
    let conn = rusqlite::Connection::open(&fixture.control_db_path).unwrap();
    conn.execute("INSERT INTO runtime_mailbox_listeners (recipient_session_id, recipient_agent_id_key, pid, updated_at) VALUES ('older', '', ?, '2025-12-31T23:59:00.000Z')", [pid]).unwrap();
    let mut unrelated = empty_session_health("unrelated", "2026-01-01T00:00:00.000Z");
    unrelated.pid = Some(pid + 1);
    unrelated.agent_generation = 1;
    unrelated.check_status = SessionCheckStatus::Ok;
    unrelated.checked_generation = Some(1);
    write_session_health(&db, &unrelated).unwrap();
    let read = |id: &str, now| {
        let rows = list_active_session_metadata_by_id(&db, &id.into()).unwrap();
        let mut opts = options(now);
        opts.is_runtime_process_alive = Some(Arc::new(move |candidate| candidate == pid));
        read_session_directory_entry(&db, &rows[0], &opts).unwrap()
    };
    let older = read("older", fixed_now());
    assert_eq!(older.pid, None);
    assert!(
        list_runtime_mailbox_listeners(&db)
            .unwrap()
            .iter()
            .all(|row| row.session_id != "older")
    );
    let target = read("target", fixed_now());
    assert_eq!(target.pid, Some(pid));
    assert_eq!(target.check_status, SessionCheckStatus::Ok);
    assert!(target.eligible_to_receive);
    let stale = read("target", eleven_minutes_from_now());
    assert_eq!(stale.check_status, SessionCheckStatus::Timeout);
    assert_eq!(stale.agent_generation, 1);
    assert!(!stale.eligible_to_receive);
    assert_eq!(read_session_health(&db, &"unrelated".into()).unwrap(), Some(unrelated));
    assert!(
        list_runtime_mailbox_listeners(&db)
            .unwrap()
            .iter()
            .any(|row| row.session_id == "unrelated")
    );
}

#[test]
fn exact_directory_entry_retires_dead_main_but_ignores_child_only_listener() {
    let fixture = Fixture::new();
    let db = JsString::from(&fixture.control_db_path);
    fixture.write_session(
        "child",
        SessionOverrides {
            is_subagent: Some(true),
            ..Default::default()
        },
    );
    fixture.write_session("dead", SessionOverrides::default());
    let child = RuntimeMailboxAddress {
        session_id: "child".into(),
        agent_id: Some("agent-1".into()),
    };
    register_runtime_mailbox_listener(&db, &child, std::process::id(), None, Default::default()).unwrap();
    fixture.register_listener("dead", 2_147_483_647, None);
    let mut opts = options(fixed_now());
    opts.is_runtime_process_alive = Some(never_alive());
    let read = |id: &str| {
        let rows = list_active_session_metadata_by_id(&db, &id.into()).unwrap();
        read_session_directory_entry(&db, &rows[0], &opts).unwrap()
    };
    let entry = read("child");
    assert_eq!(entry.status, SessionLiveStatus::Ended);
    assert_eq!(entry.check_status, SessionCheckStatus::Never);
    assert!(!entry.eligible_to_receive);
    let dead = read("dead");
    assert_eq!(dead.check_status, SessionCheckStatus::Dead);
    assert!(!dead.eligible_to_receive);
    let remaining = list_runtime_mailbox_listeners(&db).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].session_id, child.session_id);
    assert_eq!(remaining[0].agent_id, child.agent_id);
}

#[test]
fn exact_directory_retirement_only_reserves_a_pid_after_successful_probe() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let fixture = Fixture::new();
    fixture.write_session("older", SessionOverrides::default());
    let pid = std::process::id();
    fixture.register_listener("current", pid, None);
    let conn = rusqlite::Connection::open(&fixture.control_db_path).unwrap();
    conn.execute("INSERT INTO runtime_mailbox_listeners (recipient_session_id, recipient_agent_id_key, pid, updated_at) VALUES ('older', '', ?, '2025-12-31T23:59:00.000Z')", [pid]).unwrap();
    let db = JsString::from(&fixture.control_db_path);
    let metadata = list_active_session_metadata_by_id(&db, &"older".into()).unwrap();
    let calls = AtomicUsize::new(0);
    let mut opts = options(fixed_now());
    opts.is_runtime_process_alive = Some(Arc::new(move |_| calls.fetch_add(1, Ordering::Relaxed) != 0));
    let entry = read_session_directory_entry(&db, &metadata[0], &opts).unwrap();
    assert_eq!(entry.pid, Some(pid));
    assert_eq!(entry.check_status, SessionCheckStatus::Timeout);
}

#[cfg(target_os = "linux")]
fn thread_read_bytes() -> u64 {
    std::fs::read_to_string("/proc/thread-self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .unwrap()
        .parse()
        .unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn listing_main_sessions_does_not_read_sub_agent_health_or_listeners() {
    let fixture = Fixture::new();
    let _retained = retain_control_db_connection(&fixture.control_db_path).unwrap();
    fixture.write_session("main", SessionOverrides::default());
    fixture.register_listener("main", 4242, None);
    // More rows than SQLite keeps in memory.
    rusqlite::Connection::open(&fixture.control_db_path)
        .unwrap()
        .execute_batch(
            "WITH RECURSIVE agents(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM agents WHERE n<20000)
             INSERT INTO session_health (session_id, agent_generation, check_status, updated_at)
             SELECT printf('%0100d', n), 1, 'dead', '2026-01-01T00:00:00.000Z' FROM agents;
             WITH RECURSIVE agents(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM agents WHERE n<20000)
             INSERT INTO runtime_mailbox_listeners
                 (recipient_session_id, recipient_agent_id_key, pid, updated_at)
             SELECT printf('%0100d', n), 'agent', 1, '2026-01-01T00:00:00.000Z' FROM agents;",
        )
        .unwrap();
    let db = JsString::from(fixture.control_db_path.as_str());
    let mut listing = options(fixed_now());
    listing.is_runtime_process_alive = Some(always_alive());
    list_sessions(&db, &listing).unwrap();

    let before = thread_read_bytes();
    let entries = list_sessions(&db, &listing).unwrap();
    let bytes = thread_read_bytes() - before;

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].pid, Some(4242));
    assert!(
        bytes < 256 * 1024,
        "listing one main session read the sub-agent rows: {bytes} bytes"
    );
}

#[test]
fn listing_main_sessions_keeps_the_health_history_of_a_running_tool_session() {
    let fixture = Fixture::new();
    fixture.write_session("tool", SessionOverrides::default());
    rusqlite::Connection::open(&fixture.control_db_path)
        .unwrap()
        .execute("UPDATE session_metadata SET tool_session = 1", [])
        .unwrap();
    fixture.register_listener("tool", 4242, None);
    let mut health = empty_session_health("tool", "2026-01-01T00:00:00.000Z");
    health.agent_generation = 7;
    write_session_health(&fixture.control_db_path, &health).unwrap();
    let db = JsString::from(fixture.control_db_path.as_str());
    let mut listing = options(fixed_now());
    listing.is_runtime_process_alive = Some(always_alive());

    assert!(list_sessions(&db, &listing).unwrap().is_empty());

    let health = read_session_health(&db, &JsString::from("tool")).unwrap().unwrap();
    assert_eq!((health.pid, health.agent_generation), (Some(4242), 8));
}
