//! Tests exercise idle archiving across real filesystem and control DB boundaries.
use super::*;
use crate::core::runtime_process::{ProcessIdentity, read_process_identity};
use crate::core::session_control_db::serialize_process_identity;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const SESSION: &str = "{\"type\":\"session\",\"version\":3,\"id\":\"boundary\",\"cwd\":\"/fixture\",\"timestamp\":\"2020-01-01T00:00:00.000Z\"}\n";

fn create_fixture(root: &Path) -> (JsString, JsString) {
    let path = JsString::from(root.join("case.jsonl").to_str().unwrap());
    let db = JsString::from(root.join("control.db").to_str().unwrap());
    fs::write(encode_node_utf8(&path), SESSION).unwrap();
    assert!(index_transcript(&db, &path, &|| Ok(())).unwrap());
    (db, path)
}

#[test]
fn compromised_claim_stops_after_compression_without_publication() {
    let root = tempfile::tempdir().unwrap();
    let agent = root.path().join("agent");
    let directory = agent.join("sessions/project");
    fs::create_dir_all(&directory).unwrap();
    let file = directory.join("case.jsonl");
    fs::write(&file, SESSION).unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    File::open(&file)
        .unwrap()
        .set_times(FileTimes::new().set_accessed(old).set_modified(old))
        .unwrap();
    let path = JsString::from(file.to_str().unwrap());
    let db = JsString::from(root.path().join("control.db").to_str().unwrap());
    assert!(index_transcript(&db, &path, &|| Ok(())).unwrap());
    let sessions = JsString::from(agent.join("sessions").to_str().unwrap());
    let options = IdleSessionArchiveOptions {
        agent_dir: Some(JsString::from(agent.to_str().unwrap())),
        now: Some(1_800_000_000_000.0),
        current_session_path: None,
    };
    let checks = Arc::new(AtomicUsize::new(0));
    let check_state = Arc::clone(&checks);
    let check = move || {
        if check_state.fetch_add(1, Ordering::SeqCst) >= 1 {
            return Err(compromised_claim_error(
                "Unable to update lock within the stale threshold",
                Some(root.path().join("sessions.lock")),
            ));
        }
        Ok(())
    };

    let error = archive_pass(&db, &sessions, &options, &check).unwrap_err();
    let value = error.thrown_value().value().to_serde().unwrap();
    assert_eq!(value["code"], "ECOMPROMISED");
    assert_eq!(value["message"], "Unable to update lock within the stale threshold");
    assert!(checks.load(Ordering::SeqCst) >= 2);
    assert_eq!(fs::read(&file).unwrap(), SESSION.as_bytes());
    assert!(!directory.join("case.jsonl.zst").exists());
    assert!(
        fs::read_dir(&directory).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".archive-temp-"))
    );
    assert_eq!(
        read_session_metadata(&db, &path).unwrap().unwrap().is_archived,
        Some(false)
    );
}

#[test]
fn published_archive_removes_the_plain_history_search_copy() {
    let root = tempfile::tempdir().unwrap();
    let (db, path) = create_fixture(root.path());
    let copy = root.path().join("case.jsonl.history-search");
    let temporary = root.path().join("case.jsonl.archive-temp-test");
    fs::write(&copy, "copied conversation").unwrap();
    compress_transcript(&path, &temporary.to_str().unwrap().into(), 0o600).unwrap();
    publish_archive(&db, &path, &temporary.to_str().unwrap().into()).unwrap();
    assert!(!copy.exists());
    assert!(!root.path().join("case.jsonl").exists());
    let archived = root.path().join("case.jsonl.zst");
    assert_eq!(
        zstd::stream::decode_all(File::open(archived).unwrap()).unwrap(),
        SESSION.as_bytes()
    );
}

#[test]
fn publication_rechecks_real_file_identity_and_live_reference_after_snapshot() {
    for mutation in ["unchanged", "open", "append", "rewrite", "replace", "mtime", "removed"] {
        let root = tempfile::tempdir().unwrap();
        let (db, path) = create_fixture(root.path());
        let disk_path = encode_node_utf8(&path);
        let before = fs::symlink_metadata(&disk_path).unwrap();
        let mut descriptor = None;
        match mutation {
            "unchanged" => {}
            "open" => descriptor = Some(File::open(&disk_path).unwrap()),
            "append" => {
                use std::io::Write;
                OpenOptions::new()
                    .append(true)
                    .open(&disk_path)
                    .unwrap()
                    .write_all(b"append")
                    .unwrap();
            }
            "rewrite" => fs::write(&disk_path, SESSION.replace("fixture", "changed")).unwrap(),
            "replace" => {
                fs::rename(&disk_path, root.path().join("old-inode")).unwrap();
                fs::write(&disk_path, SESSION).unwrap();
            }
            "mtime" => File::open(&disk_path)
                .unwrap()
                .set_modified(SystemTime::UNIX_EPOCH)
                .unwrap(),
            "removed" => fs::remove_file(&disk_path).unwrap(),
            _ => unreachable!(),
        }
        let outcome = can_publish(&db, &path, &before);
        if mutation == "removed" {
            let error = outcome.unwrap_err().thrown_value().value().to_serde().unwrap();
            assert_eq!(error["code"], "ENOENT");
            assert_eq!(error["syscall"], "realpath");
            assert_eq!(error["path"], disk_path);
        } else {
            assert_eq!(outcome.unwrap(), mutation == "unchanged", "{mutation}");
        }
        drop(descriptor);
    }
}

#[test]
fn publication_requeries_real_database_guards_added_after_snapshot() {
    for guard in ["health", "listener", "owner", "child"] {
        let root = tempfile::tempdir().unwrap();
        let (db, path) = create_fixture(root.path());
        let before = fs::symlink_metadata(encode_node_utf8(&path)).unwrap();
        let connection = Connection::open(encode_node_utf8(&db)).unwrap();
        match guard {
            "health" => connection.execute("INSERT INTO session_health(session_id,agent_generation,pid,check_status,updated_at) VALUES('boundary',1,?,'ok','fixture')", [std::process::id()]).unwrap(),
            "listener" => connection.execute("INSERT INTO runtime_mailbox_listeners(recipient_session_id,recipient_agent_id_key,pid,session_path,session_path_asserted_at,updated_at) VALUES('boundary','',?,?,'fixture','fixture')", rusqlite::params![std::process::id(), path]).unwrap(),
            "owner" => connection.execute("INSERT INTO multi_agent_runtime_owners(session_path,agent_id,process_identity) VALUES(?,'child',?)", rusqlite::params![path, serialize_process_identity(&read_process_identity(std::process::id()).unwrap())]).unwrap(),
            "child" => connection.execute("INSERT INTO multi_agent_agents(session_path,agent_id,data,updated_at) VALUES(?,'child','{}','fixture')", [&path]).unwrap(),
            _ => unreachable!(),
        };
        drop(connection);
        assert!(!can_publish(&db, &path, &before).unwrap(), "{guard}");
    }
}

#[test]
fn completed_child_runtime_owner_protects_archive_only_while_identity_is_live() {
    let live = read_process_identity(std::process::id()).unwrap();
    let dead = ProcessIdentity {
        pid: i32::MAX as u32,
        ..live.clone()
    };
    assert!(read_process_identity(dead.pid).is_err());
    let reused = ProcessIdentity {
        start_time_ticks: live.start_time_ticks + 1,
        ..live.clone()
    };
    for (identity, protected) in [(dead, false), (reused, false), (live, true)] {
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path().join("sessions");
        let directory = sessions.join("project");
        fs::create_dir_all(&directory).unwrap();
        let (db, path) = create_fixture(&directory);
        let disk_path = encode_node_utf8(&path);
        File::open(&disk_path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        let connection = Connection::open(encode_node_utf8(&db)).unwrap();
        connection.execute("INSERT INTO session_health(session_id,agent_generation,pid,check_status,updated_at) VALUES('boundary',1,NULL,'dead','fixture')", []).unwrap();
        connection.execute("INSERT INTO multi_agent_agents(session_path,agent_id,data,updated_at) VALUES(?,'child','{\"lifecycle\":\"completed\"}','fixture')", [&path]).unwrap();
        connection.execute("INSERT INTO multi_agent_runtime_owners(session_path,agent_id,process_identity,owner_session_id) VALUES(?,'child',?,'boundary')", rusqlite::params![path, serialize_process_identity(&identity)]).unwrap();
        drop(connection);

        assert_eq!(
            read_live_session_paths(&db).unwrap().contains(&path),
            protected,
            "{identity:?}"
        );
        let result = archive_pass(
            &db,
            &JsString::from(sessions.to_str().unwrap()),
            &IdleSessionArchiveOptions {
                now: Some(1_800_000_000_000.0),
                ..Default::default()
            },
            &|| Ok(()),
        )
        .unwrap();
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        let archive = path.clone() + ".zst";
        assert_eq!(exists_sync(&path), protected);
        assert_eq!(exists_sync(&archive), !protected);
        let expected_path = if protected { &path } else { &archive };
        let metadata = read_session_metadata(&db, expected_path).unwrap().unwrap();
        assert_eq!(metadata.is_archived, Some(!protected));
        assert_eq!(result.archived_paths, if protected { vec![] } else { vec![archive] });
    }
}

#[test]
fn hard_link_publication_collision_preserves_both_files_and_metadata() {
    let root = tempfile::tempdir().unwrap();
    let (db, path) = create_fixture(root.path());
    let temp = path.clone() + ".archive-temp-fixture";
    let target = path.clone() + ".zst";
    fs::write(encode_node_utf8(&temp), b"new archive").unwrap();
    fs::write(encode_node_utf8(&target), b"other pass").unwrap();
    let error = publish_archive(&db, &path, &temp).unwrap_err();
    assert_eq!(
        error.message,
        pi_js_compat::js_format!("EEXIST: file already exists, link '{}' -> '{}'", temp, target)
    );
    assert_eq!(fs::read(encode_node_utf8(&target)).unwrap(), b"other pass");
    assert_eq!(fs::read(encode_node_utf8(&path)).unwrap(), SESSION.as_bytes());
    assert_eq!(
        read_session_metadata(&db, &path).unwrap().unwrap().is_archived,
        Some(false)
    );
}

#[test]
fn unlink_failure_unarchives_metadata_and_removes_published_target() {
    let root = tempfile::tempdir().unwrap();
    let (db, path) = create_fixture(root.path());
    let temp = path.clone() + ".archive-temp-fixture";
    let target = path.clone() + ".zst";
    fs::write(encode_node_utf8(&temp), b"archive").unwrap();
    fs::remove_file(encode_node_utf8(&path)).unwrap();
    fs::create_dir(encode_node_utf8(&path)).unwrap();
    let error = publish_archive(&db, &path, &temp).unwrap_err();
    assert_eq!(
        error.message,
        pi_js_compat::js_format!("EISDIR: illegal operation on a directory, unlink '{}'", path)
    );
    assert!(!exists_sync(&target));
    assert!(exists_sync(&temp));
    assert_eq!(
        read_session_metadata(&db, &path).unwrap().unwrap().is_archived,
        Some(false)
    );
    assert!(read_session_metadata(&db, &target).unwrap().is_none());
}

#[test]
fn archive_pass_removes_temp_files_abandoned_by_a_killed_archive_or_restore() {
    let root = tempfile::tempdir().unwrap();
    let agent = root.path().join("agent");
    let directory = agent.join("sessions/project");
    fs::create_dir_all(&directory).unwrap();
    let now = SystemTime::now();
    let set_mtime = |path: &Path, time: SystemTime| {
        File::open(path)
            .unwrap()
            .set_times(FileTimes::new().set_accessed(time).set_modified(time))
            .unwrap();
    };
    let abandoned = directory.join("killed.jsonl.archive-temp-0b1c");
    fs::write(&abandoned, b"").unwrap();
    set_mtime(&abandoned, now - Duration::from_secs(2 * 60 * 60));
    let in_progress = directory.join("restoring.jsonl.archive-temp-9f2e");
    fs::write(&in_progress, b"partial").unwrap();
    set_mtime(&in_progress, now - Duration::from_secs(60));
    let old_but_open = directory.join("held.jsonl.archive-temp-77aa");
    fs::write(&old_but_open, b"held").unwrap();
    set_mtime(&old_but_open, now - Duration::from_secs(2 * 60 * 60));
    let holder = File::open(&old_but_open).unwrap();
    let unrelated = directory.join("notes.archive-temp-1");
    fs::write(&unrelated, b"keep").unwrap();
    set_mtime(&unrelated, now - Duration::from_secs(2 * 60 * 60));
    let db = JsString::from(root.path().join("control.db").to_str().unwrap());
    let seed = directory.join("seed.jsonl");
    fs::write(&seed, SESSION).unwrap();
    assert!(index_transcript(&db, &JsString::from(seed.to_str().unwrap()), &|| Ok(())).unwrap());
    let sessions = JsString::from(agent.join("sessions").to_str().unwrap());
    let options = IdleSessionArchiveOptions {
        agent_dir: Some(JsString::from(agent.to_str().unwrap())),
        now: None,
        current_session_path: None,
    };

    let result = archive_pass(&db, &sessions, &options, &|| Ok(())).unwrap();

    assert_eq!(result.errors, Vec::<JsString>::new());
    assert!(!abandoned.exists(), "an old temp file nobody holds is removed");
    assert!(
        in_progress.exists(),
        "a recent temp file may belong to a running restore"
    );
    assert!(old_but_open.exists(), "a temp file a process holds open stays");
    assert!(unrelated.exists(), "only transcript temp files are removed");
    drop(holder);
}

#[test]
fn archive_pass_skips_young_transcripts_without_reading_their_metadata() {
    let root = tempfile::tempdir().unwrap();
    let agent = root.path().join("agent");
    let directory = agent.join("sessions/project");
    fs::create_dir_all(&directory).unwrap();
    let young = directory.join("young.jsonl");
    fs::write(&young, SESSION).unwrap();
    let db = JsString::from(root.path().join("control.db").to_str().unwrap());
    let young_path = JsString::from(young.to_str().unwrap());
    assert!(index_transcript(&db, &young_path, &|| Ok(())).unwrap());
    // An unreadable metadata row makes any read of this transcript's metadata fail.
    rusqlite::Connection::open(encode_node_utf8(&db))
        .unwrap()
        .execute(
            "UPDATE session_metadata SET message_count = 'unreadable' WHERE session_path = ?",
            [young.to_str().unwrap()],
        )
        .unwrap();
    assert!(read_session_metadata(&db, &young_path).is_err());
    let sessions = JsString::from(agent.join("sessions").to_str().unwrap());
    let options = IdleSessionArchiveOptions {
        agent_dir: Some(JsString::from(agent.to_str().unwrap())),
        now: None,
        current_session_path: None,
    };

    let result = archive_pass(&db, &sessions, &options, &|| Ok(())).unwrap();

    assert_eq!(result.errors, Vec::<JsString>::new());
    assert_eq!(result.archived_paths, Vec::<JsString>::new());
    assert_eq!(fs::read_to_string(&young).unwrap(), SESSION);
}
