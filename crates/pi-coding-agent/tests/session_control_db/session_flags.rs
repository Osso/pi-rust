//! Per-session capability flags (computer use, local network, browser use, WARP access, server control, keep open) share one
//! storage rule set: sub-agents inherit a main session's flag, and the flag follows relocation and
//! goes away with the session.

use super::*;
use pi_coding_agent::core::session_control_db::{
    DEFAULT_KEEP_OPEN_SESSION_ID, SessionCapability, list_session_capability, move_project_capability,
    read_session_capability, remove_sessions_metadata, seed_default_keep_open, write_project_capability,
    write_session_capability,
};

const FLAGS: [SessionCapability; 6] = [
    SessionCapability::ComputerUse,
    SessionCapability::LocalNetwork,
    SessionCapability::BrowserUse,
    SessionCapability::WarpAccess,
    SessionCapability::ServerControl,
    SessionCapability::KeepOpen,
];

fn subagent(session_path: &str, id: &str, parent: &str) -> WritableSessionMetadata {
    let mut child = metadata(session_path, id, None);
    child.is_subagent = Some(true);
    child.parent_session_path = Some(parent.into());
    child
}

fn enabled(db: &str, flag: SessionCapability, session_path: &str) -> bool {
    read_session_capability(db, flag, session_path).expect("read flag")
}

fn flagged_paths(db: &str, flag: SessionCapability) -> Vec<String> {
    list_session_capability(db, flag)
        .expect("list flag")
        .into_iter()
        .map(|session| session.session_path.to_utf8_lossy())
        .collect()
}

fn write(db: &str, flag: SessionCapability, path: &str, id: &str, on: bool) {
    write_session_capability(db, flag, path, id, on).unwrap();
}

#[test]
fn default_keep_open_seeds_the_supervisor_once_and_respects_a_later_disable() {
    let (_directory, db) = temp_db();
    write_session_metadata(
        db.as_str(),
        &metadata("/supervisor.jsonl", DEFAULT_KEEP_OPEN_SESSION_ID, None),
    )
    .unwrap();
    seed_default_keep_open(db.as_str(), DEFAULT_KEEP_OPEN_SESSION_ID).unwrap();
    assert!(enabled(db.as_str(), SessionCapability::KeepOpen, "/supervisor.jsonl"));
    write(
        db.as_str(),
        SessionCapability::KeepOpen,
        "/supervisor.jsonl",
        DEFAULT_KEEP_OPEN_SESSION_ID,
        false,
    );
    seed_default_keep_open(db.as_str(), DEFAULT_KEEP_OPEN_SESSION_ID).unwrap();
    assert!(!enabled(db.as_str(), SessionCapability::KeepOpen, "/supervisor.jsonl"));
}

#[test]
fn flag_of_a_main_session_reaches_its_subagents_at_any_depth_but_not_forks() {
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
    let on = |flag| {
        all.iter()
            .filter(|path| enabled(&db, flag, path))
            .copied()
            .collect::<Vec<_>>()
    };
    for flag in FLAGS {
        assert!(on(flag).is_empty(), "{flag:?} is off by default");

        write(&db, flag, "/main.jsonl", "main", true);
        assert_eq!(
            on(flag),
            ["/main.jsonl", "/child.jsonl", "/grandchild.jsonl"],
            "{flag:?}"
        );
        assert_eq!(flagged_paths(&db, flag), ["/main.jsonl"], "sub-agents have no own row");
        let listed = list_session_capability(db.as_str(), flag).unwrap();
        assert_eq!(listed[0].session_id, "main");
        assert!(!listed[0].updated_at.is_empty());
        let others = FLAGS.iter().filter(|other| **other != flag);
        assert!(
            others.clone().all(|other| on(*other).is_empty()),
            "{flag:?} does not turn on another flag"
        );

        write(&db, flag, "/main.jsonl", "main", false);
        assert!(on(flag).is_empty(), "{flag:?} off again");
        assert!(flagged_paths(&db, flag).is_empty());

        write(&db, flag, "/child.jsonl", "child", true);
        assert_eq!(
            on(flag),
            ["/child.jsonl", "/grandchild.jsonl"],
            "a sub-agent's {flag:?} flag covers only its subtree"
        );
        write(&db, flag, "/child.jsonl", "child", false);
    }
}

#[test]
fn flag_needs_the_sessions_identity() {
    let (_directory, db) = temp_db();
    write_session_metadata(db.as_str(), &metadata("/main.jsonl", "main", None)).unwrap();
    for flag in FLAGS {
        let mismatch = write_session_capability(db.as_str(), flag, "/main.jsonl", "other", true).expect_err("wrong id");
        assert!(
            mismatch.message().to_utf8_lossy().contains("identity mismatch"),
            "{mismatch:?}"
        );
        let missing =
            write_session_capability(db.as_str(), flag, "/missing.jsonl", "missing", true).expect_err("no row");
        assert!(
            missing.message().to_utf8_lossy().contains("metadata is missing"),
            "{missing:?}"
        );
        assert!(flagged_paths(&db, flag).is_empty());
    }
}

#[test]
fn flag_follows_relocation_and_is_removed_with_the_session() {
    let (_directory, db) = temp_db();
    for (path, id) in [("/a.jsonl", "a"), ("/b.jsonl", "b"), ("/c.jsonl", "c")] {
        write_session_metadata(db.as_str(), &metadata(path, id, None)).unwrap();
        for flag in FLAGS {
            write(&db, flag, path, id, true);
        }
    }

    relocate_session_control_data(db.as_str(), "/a.jsonl", "/archive/a.jsonl.zst").unwrap();
    remove_sessions_metadata(db.as_str(), &["/b.jsonl".into()]).unwrap();
    remove_deleted_sessions_control_data(db.as_str(), &["/c.jsonl".into()]).unwrap();
    for flag in FLAGS {
        assert!(enabled(&db, flag, "/archive/a.jsonl.zst"), "{flag:?}");
        assert!(!enabled(&db, flag, "/a.jsonl"), "{flag:?}");
        assert_eq!(flagged_paths(&db, flag), ["/archive/a.jsonl.zst"], "{flag:?}");
    }
}

#[test]
fn project_flag_moves_only_from_an_archived_row_with_the_same_id() {
    let (_directory, db) = temp_db();
    let db_path: JsString = db.as_str().into();
    write_session_metadata(db.as_str(), &metadata("/host/old.jsonl", "main", None)).unwrap();
    archive_session(db.as_str(), "/host/old.jsonl").unwrap();
    write_session_metadata(db.as_str(), &metadata("/host/plain.jsonl", "plain", None)).unwrap();
    for flag in FLAGS {
        let project = |path: &str, id: &str| {
            write_project_capability(&db_path, flag, &path.into(), &id.into(), true).unwrap();
        };
        let mv = |path: &str, id: &str| move_project_capability(&db_path, flag, &path.into(), &id.into()).unwrap();
        project("/host/old.jsonl", "main");

        mv("/host/wrong.jsonl", "other");
        assert_eq!(
            flagged_paths(&db, flag),
            ["/host/old.jsonl"],
            "a different ID does not move the flag"
        );

        mv("/host/live.jsonl", "main");
        assert_eq!(flagged_paths(&db, flag), ["/host/live.jsonl"]);
        assert!(enabled(&db, flag, "/host/live.jsonl"));

        mv("/host/again.jsonl", "main");
        assert_eq!(
            flagged_paths(&db, flag),
            ["/host/live.jsonl"],
            "the archived flag is not applied again"
        );

        project("/host/plain.jsonl", "plain");
        mv("/host/plain-new.jsonl", "plain");
        assert!(
            flagged_paths(&db, flag).contains(&"/host/plain.jsonl".to_owned()),
            "a live (not archived) {flag:?} row does not move"
        );
    }
}

#[test]
fn a_database_without_a_flag_table_gains_it_on_open() {
    let (_directory, db) = temp_db();
    write_session_metadata(db.as_str(), &metadata("/main.jsonl", "main", None)).unwrap();
    write(&db, SessionCapability::ComputerUse, "/main.jsonl", "main", true);
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute_batch(
            "DROP TABLE IF EXISTS session_local_network; DROP TABLE IF EXISTS session_browser_use;
             DROP TABLE IF EXISTS session_warp_access; DROP TABLE IF EXISTS session_server_control;",
        )
        .unwrap();
    drop(connection);

    for flag in &FLAGS[1..] {
        assert!(
            !enabled(&db, *flag, "/main.jsonl"),
            "the recreated {flag:?} table is empty"
        );
    }

    let connection = rusqlite::Connection::open(&db).unwrap();
    for table in [
        "session_local_network",
        "session_browser_use",
        "session_warp_access",
        "session_server_control",
    ] {
        let found: Option<String> = connection
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?",
                [table],
                |row| row.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(found.as_deref(), Some(table));
    }
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 15, "additive tables, no schema version bump");
    drop(connection);
    assert_eq!(
        flagged_paths(&db, SessionCapability::ComputerUse),
        ["/main.jsonl"],
        "existing rows survive"
    );
}
