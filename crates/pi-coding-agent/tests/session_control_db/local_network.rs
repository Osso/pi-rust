//! The per-session local network flag: sub-agents inherit a main session's flag, and the flag
//! follows relocation and goes away with the session.

use super::*;
use pi_coding_agent::core::session_control_db::{
    list_session_computer_use, list_session_local_network, move_project_local_network, read_session_local_network,
    remove_sessions_metadata, write_project_local_network, write_session_local_network,
};

fn subagent(session_path: &str, id: &str, parent: &str) -> WritableSessionMetadata {
    let mut child = metadata(session_path, id, None);
    child.is_subagent = Some(true);
    child.parent_session_path = Some(parent.into());
    child
}

fn enabled(db: &str, session_path: &str) -> bool {
    read_session_local_network(db, session_path).expect("read local network")
}

fn flagged_paths(db: &str) -> Vec<String> {
    list_session_local_network(db)
        .expect("list local network")
        .into_iter()
        .map(|session| session.session_path.to_utf8_lossy())
        .collect()
}

#[test]
fn local_network_of_a_main_session_reaches_its_subagents_at_any_depth_but_not_forks() {
    let (_directory, db) = temp_db();
    write_session_metadata(db.as_str(), &metadata("/main.jsonl", "main", None)).unwrap();
    write_session_metadata(db.as_str(), &subagent("/child.jsonl", "child", "/main.jsonl")).unwrap();
    write_session_metadata(
        db.as_str(),
        &subagent("/grandchild.jsonl", "grandchild", "/child.jsonl"),
    )
    .unwrap();
    let mut fork = metadata("/fork.jsonl", "fork", None);
    fork.parent_session_path = Some("/main.jsonl".into());
    write_session_metadata(db.as_str(), &fork).unwrap();
    write_session_metadata(db.as_str(), &metadata("/other.jsonl", "other", None)).unwrap();
    let all = [
        "/main.jsonl",
        "/child.jsonl",
        "/grandchild.jsonl",
        "/fork.jsonl",
        "/other.jsonl",
    ];
    assert!(all.iter().all(|path| !enabled(&db, path)), "off by default");

    write_session_local_network(db.as_str(), "/main.jsonl", "main", true).unwrap();
    let on: Vec<_> = all.iter().filter(|path| enabled(&db, path)).copied().collect();
    assert_eq!(on, ["/main.jsonl", "/child.jsonl", "/grandchild.jsonl"]);
    assert_eq!(flagged_paths(&db), ["/main.jsonl"], "sub-agents have no own row");
    let listed = list_session_local_network(db.as_str()).unwrap();
    assert_eq!(listed[0].session_id, "main");
    assert!(!listed[0].updated_at.is_empty());

    write_session_local_network(db.as_str(), "/main.jsonl", "main", false).unwrap();
    assert!(all.iter().all(|path| !enabled(&db, path)), "off again");
    assert!(flagged_paths(&db).is_empty());

    write_session_local_network(db.as_str(), "/child.jsonl", "child", true).unwrap();
    let on: Vec<_> = all.iter().filter(|path| enabled(&db, path)).copied().collect();
    assert_eq!(
        on,
        ["/child.jsonl", "/grandchild.jsonl"],
        "a sub-agent's flag covers only its subtree"
    );
}

#[test]
fn local_network_needs_the_sessions_identity() {
    let (_directory, db) = temp_db();
    write_session_metadata(db.as_str(), &metadata("/main.jsonl", "main", None)).unwrap();
    let mismatch = write_session_local_network(db.as_str(), "/main.jsonl", "other", true).expect_err("wrong id");
    assert!(
        mismatch.message().to_utf8_lossy().contains("identity mismatch"),
        "{mismatch:?}"
    );
    let missing = write_session_local_network(db.as_str(), "/missing.jsonl", "missing", true).expect_err("no row");
    assert!(
        missing.message().to_utf8_lossy().contains("metadata is missing"),
        "{missing:?}"
    );
    assert!(flagged_paths(&db).is_empty());
}

#[test]
fn local_network_follows_relocation_and_is_removed_with_the_session() {
    let (_directory, db) = temp_db();
    for (path, id) in [("/a.jsonl", "a"), ("/b.jsonl", "b"), ("/c.jsonl", "c")] {
        write_session_metadata(db.as_str(), &metadata(path, id, None)).unwrap();
        write_session_local_network(db.as_str(), path, id, true).unwrap();
    }

    relocate_session_control_data(db.as_str(), "/a.jsonl", "/archive/a.jsonl.zst").unwrap();
    assert!(enabled(&db, "/archive/a.jsonl.zst"));
    assert!(!enabled(&db, "/a.jsonl"));

    remove_sessions_metadata(db.as_str(), &["/b.jsonl".into()]).unwrap();
    remove_deleted_sessions_control_data(db.as_str(), &["/c.jsonl".into()]).unwrap();
    assert_eq!(flagged_paths(&db), ["/archive/a.jsonl.zst"]);
}

#[test]
fn project_local_network_moves_only_from_an_archived_row_with_the_same_id() {
    let (_directory, db) = temp_db();
    write_session_metadata(db.as_str(), &metadata("/host/old.jsonl", "main", None)).unwrap();
    archive_session(db.as_str(), "/host/old.jsonl").unwrap();
    write_project_local_network(&db.as_str().into(), &"/host/old.jsonl".into(), &"main".into(), true).unwrap();

    move_project_local_network(&db.as_str().into(), &"/host/wrong.jsonl".into(), &"other".into()).unwrap();
    assert_eq!(
        flagged_paths(&db),
        ["/host/old.jsonl"],
        "a different ID does not move the flag"
    );

    move_project_local_network(&db.as_str().into(), &"/host/live.jsonl".into(), &"main".into()).unwrap();
    assert_eq!(flagged_paths(&db), ["/host/live.jsonl"]);
    assert!(enabled(&db, "/host/live.jsonl"));

    move_project_local_network(&db.as_str().into(), &"/host/again.jsonl".into(), &"main".into()).unwrap();
    assert_eq!(
        flagged_paths(&db),
        ["/host/live.jsonl"],
        "the archived flag is not applied again"
    );

    write_session_metadata(db.as_str(), &metadata("/host/plain.jsonl", "plain", None)).unwrap();
    write_project_local_network(&db.as_str().into(), &"/host/plain.jsonl".into(), &"plain".into(), true).unwrap();
    move_project_local_network(&db.as_str().into(), &"/host/plain-new.jsonl".into(), &"plain".into()).unwrap();
    assert!(
        flagged_paths(&db).contains(&"/host/plain.jsonl".to_owned()),
        "a live (not archived) row does not move"
    );
}

#[test]
fn a_database_without_the_local_network_table_gains_it_on_open() {
    let (_directory, db) = temp_db();
    write_session_metadata(db.as_str(), &metadata("/main.jsonl", "main", None)).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute(
            "INSERT INTO session_computer_use (session_path, session_id, updated_at) VALUES (?, ?, ?)",
            rusqlite::params!["/main.jsonl", "main", "2026-12-15T00:00:00.000Z"],
        )
        .unwrap();
    connection
        .execute_batch("DROP TABLE IF EXISTS session_local_network;")
        .unwrap();
    drop(connection);

    assert!(!enabled(&db, "/main.jsonl"), "the recreated table is empty");

    let connection = rusqlite::Connection::open(&db).unwrap();
    let table: Option<String> = connection
        .query_row(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'session_local_network'",
            [],
            |row| row.get(0),
        )
        .optional()
        .unwrap();
    assert_eq!(table.as_deref(), Some("session_local_network"));
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 15, "additive table, no schema version bump");
    drop(connection);
    assert_eq!(
        list_session_computer_use(db.as_str()).unwrap().len(),
        1,
        "existing rows survive"
    );
}
