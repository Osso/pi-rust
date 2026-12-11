//! The per-session computer use flag: sub-agents inherit a main session's flag, and the flag
//! follows relocation and goes away with the session.

use super::*;
use pi_coding_agent::core::session_control_db::{
    list_session_computer_use, read_session_computer_use, remove_sessions_metadata, write_session_computer_use,
};

fn subagent(session_path: &str, id: &str, parent: &str) -> WritableSessionMetadata {
    let mut child = metadata(session_path, id, None);
    child.is_subagent = Some(true);
    child.parent_session_path = Some(parent.into());
    child
}

fn enabled(db: &str, session_path: &str) -> bool {
    read_session_computer_use(db, session_path).expect("read computer use")
}

fn flagged_paths(db: &str) -> Vec<String> {
    list_session_computer_use(db)
        .expect("list computer use")
        .into_iter()
        .map(|session| session.session_path.to_utf8_lossy())
        .collect()
}

#[test]
fn computer_use_of_a_main_session_reaches_its_subagents_at_any_depth_but_not_forks() {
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

    write_session_computer_use(db.as_str(), "/main.jsonl", "main", true).unwrap();
    let on: Vec<_> = all.iter().filter(|path| enabled(&db, path)).copied().collect();
    assert_eq!(on, ["/main.jsonl", "/child.jsonl", "/grandchild.jsonl"]);
    assert_eq!(flagged_paths(&db), ["/main.jsonl"], "sub-agents have no own row");
    let listed = list_session_computer_use(db.as_str()).unwrap();
    assert_eq!(listed[0].session_id, "main");
    assert!(!listed[0].updated_at.is_empty());

    write_session_computer_use(db.as_str(), "/main.jsonl", "main", false).unwrap();
    assert!(all.iter().all(|path| !enabled(&db, path)), "off again");
    assert!(flagged_paths(&db).is_empty());

    write_session_computer_use(db.as_str(), "/child.jsonl", "child", true).unwrap();
    let on: Vec<_> = all.iter().filter(|path| enabled(&db, path)).copied().collect();
    assert_eq!(
        on,
        ["/child.jsonl", "/grandchild.jsonl"],
        "a sub-agent's flag covers only its subtree"
    );
}

#[test]
fn computer_use_needs_the_sessions_identity() {
    let (_directory, db) = temp_db();
    write_session_metadata(db.as_str(), &metadata("/main.jsonl", "main", None)).unwrap();
    let mismatch = write_session_computer_use(db.as_str(), "/main.jsonl", "other", true).expect_err("wrong id");
    assert!(
        mismatch.message().to_utf8_lossy().contains("identity mismatch"),
        "{mismatch:?}"
    );
    let missing = write_session_computer_use(db.as_str(), "/missing.jsonl", "missing", true).expect_err("no row");
    assert!(
        missing.message().to_utf8_lossy().contains("metadata is missing"),
        "{missing:?}"
    );
    assert!(flagged_paths(&db).is_empty());
}

#[test]
fn computer_use_follows_relocation_and_is_removed_with_the_session() {
    let (_directory, db) = temp_db();
    for (path, id) in [("/a.jsonl", "a"), ("/b.jsonl", "b"), ("/c.jsonl", "c")] {
        write_session_metadata(db.as_str(), &metadata(path, id, None)).unwrap();
        write_session_computer_use(db.as_str(), path, id, true).unwrap();
    }

    relocate_session_control_data(db.as_str(), "/a.jsonl", "/archive/a.jsonl.zst").unwrap();
    assert!(enabled(&db, "/archive/a.jsonl.zst"));
    assert!(!enabled(&db, "/a.jsonl"));

    remove_sessions_metadata(db.as_str(), &["/b.jsonl".into()]).unwrap();
    remove_deleted_sessions_control_data(db.as_str(), &["/c.jsonl".into()]).unwrap();
    assert_eq!(flagged_paths(&db), ["/archive/a.jsonl.zst"]);
}
