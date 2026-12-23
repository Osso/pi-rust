use super::with_control_db;
use pi_js_compat::js_json::JsString;
use rusqlite::Connection;

/// The table of a removed feature held copies of keys. The value must also leave the free pages
/// and the write-ahead log.
#[test]
fn opening_the_database_removes_the_unused_table_and_overwrites_its_data() {
    const VALUE: &str = "parent-request-secret-7f3a90c1";
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("control.sqlite");
    let db: JsString = path.to_str().unwrap().into();
    with_control_db(&db, |_| Ok(())).unwrap();
    let old = Connection::open(&path).unwrap();
    old.execute_batch(&format!(
        "CREATE TABLE parent_requests (id TEXT PRIMARY KEY, body TEXT);
         INSERT INTO parent_requests VALUES ('small', '{VALUE}'), ('large', '{}{VALUE}');",
        "x".repeat(20_000)
    ))
    .unwrap();
    // Another process keeps the database open, so closing a connection does not remove the log.
    let holds_value = || {
        ["control.sqlite", "control.sqlite-wal"].iter().any(|name| {
            let bytes = std::fs::read(directory.path().join(name)).unwrap_or_default();
            bytes.windows(VALUE.len()).any(|window| window == VALUE.as_bytes())
        })
    };
    assert!(holds_value());

    with_control_db(&db, |_| Ok(())).unwrap();

    let tables: i64 = old
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'parent_requests'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tables, 0);
    assert!(!holds_value());
}
