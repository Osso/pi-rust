use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::read_session_metadata;
use serde_json::json;
#[test]
fn native_and_frozen_control_db_open_drop_legacy_reminders_table() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("control.sqlite").display().to_string();
    let create_legacy_reminders = || {
        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.execute_batch(
            "CREATE TABLE reminders (id INTEGER PRIMARY KEY, title TEXT NOT NULL);
             INSERT INTO reminders(title) VALUES ('old reminder');",
        )
        .unwrap();
    };
    let reminders_table_exists = || {
        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'reminders'",
            [],
            |_| Ok(()),
        )
        .is_ok()
    };

    create_legacy_reminders();
    read_session_metadata(&db, "/absent").unwrap();
    assert!(
        !reminders_table_exists(),
        "native control DB initialization must remove the retired table"
    );

    create_legacy_reminders();
    let mut ts = crate::shared_oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let response = ts.request(&serde_json::json!({
        "id": 1,
        "steps": [{"op": "call", "args": ["readSessionMetadata", [db, "/absent"]]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
    drop(ts);
    assert!(
        !reminders_table_exists(),
        "frozen control DB initialization must remove the retired table"
    );
}

#[test]
fn fresh_schema_adds_frozen_migration_columns_in_both_initialization_orders() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("control.sqlite").display().to_string();
    read_session_metadata(&db, "/absent").unwrap();
    let raw = rusqlite::Connection::open(&db).unwrap();
    for (table, column) in [
        ("incoming_messages", "target_session_id"),
        ("supervisor_requests", "reply_to_json"),
        ("session_metadata", "name_revision"),
    ] {
        let sql = format!("PRAGMA table_info({table})");
        let columns = raw
            .prepare(&sql)
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(columns.iter().any(|name| name == column), "{table} lacks {column}");
    }
    drop(raw);

    let mut ts = crate::shared_oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    for (table, column) in [
        ("incoming_messages", "target_session_id"),
        ("supervisor_requests", "reply_to_json"),
        ("session_metadata", "name_revision"),
    ] {
        let rows = ts.request(&serde_json::json!({
            "id": 1,
            "steps": [{"op": "fixtureSql", "args": [db, format!("PRAGMA table_info({table})"), []]}]
        }));
        assert_eq!(rows["output"][0]["ok"], true, "{rows}");
        let names = rows["output"][0]["value"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row["name"].as_str())
            .collect::<Vec<_>>();
        assert!(names.contains(&column), "frozen {table} lacks {column}: {names:?}");
    }
}

#[test]
fn name_revision_is_added_to_existing_v15_databases_in_both_runtimes() {
    let legacy_schema = "
        CREATE TABLE session_metadata (
            session_path TEXT PRIMARY KEY,
            id TEXT NOT NULL,
            cwd TEXT NOT NULL,
            name TEXT,
            parent_session_path TEXT,
            archived_at TEXT,
            goal_json TEXT,
            is_subagent INTEGER NOT NULL DEFAULT 0,
            subagent_name TEXT,
            model_provider TEXT,
            model_id TEXT,
            thinking_level TEXT,
            created_at TEXT NOT NULL,
            modified_at TEXT NOT NULL,
            message_count INTEGER NOT NULL,
            first_message TEXT NOT NULL,
            updated_at TEXT NOT NULL
        );
        INSERT INTO session_metadata (
            session_path, id, cwd, name, created_at, modified_at, message_count, first_message, updated_at
        ) VALUES (
            '/fixture/s', 's', '/repo', 'Legacy name',
            '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 0, '', '2026-01-01T00:00:00.000Z'
        );
        PRAGMA user_version = 15;
    ";
    let create_legacy_database = |path: &str| {
        let raw = rusqlite::Connection::open(path).unwrap();
        raw.execute_batch(legacy_schema).unwrap();
    };
    let read_revision = |path: &str| {
        let raw = rusqlite::Connection::open(path).unwrap();
        raw.query_row(
            "SELECT name_revision FROM session_metadata WHERE session_path = '/fixture/s'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };

    let rust_dir = tempfile::tempdir().unwrap();
    let rust_db = rust_dir.path().join("control.sqlite").display().to_string();
    create_legacy_database(&rust_db);
    let rust_row = read_session_metadata(&rust_db, "/fixture/s").unwrap().unwrap();
    assert_eq!(rust_row.name.as_ref(), Some(&"Legacy name".into()));
    assert_eq!(read_revision(&rust_db), 0);

    let ts_dir = tempfile::tempdir().unwrap();
    let ts_db = ts_dir.path().join("control.sqlite").display().to_string();
    create_legacy_database(&ts_db);
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let response = ts.request(&json!({
        "id": 1,
        "steps": [{"op": "call", "args": ["readSessionMetadata", [ts_db, "/fixture/s"]]}]
    }));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
    assert_eq!(response["output"][0]["value"]["name"], "Legacy name");
    assert_eq!(read_revision(&ts_db), 0);
}

#[test]
fn concurrent_processes_initialize_shared_control_databases_without_column_races() {
    let tmp = tempfile::tempdir().unwrap();
    let start_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        + 500;
    let executable = std::env::current_exe().unwrap();
    let mut children = Vec::new();
    for _ in 0..6 {
        children.push(
            std::process::Command::new(&executable)
                .args([
                    "--exact",
                    "repin_control_schema::concurrent_migration_opener_process_helper",
                    "--nocapture",
                ])
                .env("PI_CONTROL_MIGRATION_OPENER_DIR", tmp.path())
                .env("PI_CONTROL_MIGRATION_OPENER_START_AT", start_at.to_string())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    for child in children {
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "concurrent opener failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn concurrent_migration_opener_process_helper() {
    let Ok(directory) = std::env::var("PI_CONTROL_MIGRATION_OPENER_DIR") else {
        return;
    };
    let start_at = std::env::var("PI_CONTROL_MIGRATION_OPENER_START_AT")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    while (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64)
        < start_at
    {}
    for index in 0..20 {
        let path = format!("{directory}/control-{index}.sqlite");
        read_session_metadata(&path, "/absent")
            .unwrap_or_else(|error| panic!("control DB open failed for {path}: {error}"));
    }
}

#[test]
fn rust_schema_provides_frozen_birth_origin_and_recovery_contracts_before_ts_initializes() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("control.sqlite").display().to_string();
    read_session_metadata(&db, "/absent").unwrap();
    let raw = rusqlite::Connection::open(&db).unwrap();
    (|db: &rusqlite::Connection| -> Result<(),rusqlite::Error> {
        db.execute("INSERT INTO multi_agent_mailbox_messages(session_path,message_id,data,updated_at) VALUES('/fixture/s','m','{\"id\":\"m\"}','now')", [])?;
        let birth: Option<String> = db.query_row("SELECT json_extract(data,'$.createdAt') FROM multi_agent_mailbox_messages",[],|r|r.get(0))?;
        assert!(birth.is_some(),"frozen INSERT trigger must assign birth before TS opens");
        db.execute("INSERT INTO shared_channel_messages(sender_session_id,body,created_at,origin_host,origin_id) VALUES('s','b','now','peer',1)",[])?;
        assert!(db.execute("INSERT INTO shared_channel_messages(sender_session_id,body,created_at,origin_host,origin_id) VALUES('s','b','now','peer',1)",[]).is_err());
        db.execute("INSERT INTO codex_restriction_recovery_claims VALUES('request','now')",[])?;
        assert!(db.execute("INSERT INTO codex_restriction_recovery_claims VALUES('request','now')",[]).is_err());
        Ok(())
    })(&raw).unwrap();
    drop(raw);
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let response = ts.request(&json!({"id":1,"steps":[{"op":"call","args":["readSessionMetadata",[db,"/absent"]]}]}));
    assert_eq!(response["output"][0]["ok"], true, "{response}");
}
