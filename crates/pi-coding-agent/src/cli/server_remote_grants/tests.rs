use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use super::{Grantee, RemoteGrantStore};
use pi_js_compat::base64::buffer_from_base64;
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn private_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn assert_private_record(path: &Path) {
    assert_eq!(mode(path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);
}

#[test]
fn held_path_validation_and_failed_replacement_leave_storage_intact() {
    let root = private_tempdir();
    let store = RemoteGrantStore::new(root.path());
    let host = "host-a".into();
    let token = "throwaway-guarded".into();
    assert!(store.read_held_remote_grant("../outside", &host).unwrap().is_none());
    store.copy_held_remote_grants("missing", "../outside").unwrap();
    store.copy_held_remote_grants("../outside", "unused").unwrap();
    let error = store.store_held_remote_grant("../outside", &host, &token).unwrap_err();
    assert_eq!(error.to_string(), "Invalid session ID for a remote grant: ../outside");
    assert!(!root.path().join("remote-grants").exists());

    store.store_held_remote_grant("from", &host, &token).unwrap();
    assert!(store.copy_held_remote_grants("from", "../outside").is_err());
    let dir = root.path().join("remote-grants");
    assert_private_record(&dir.join("from.json"));
    let destination = dir.join("blocked.json");
    fs::create_dir(&destination).unwrap();
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(destination.join("keep"))
        .unwrap();
    assert!(store.copy_held_remote_grants("from", "blocked").is_err());
    assert!(destination.join("keep").exists());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
    assert!(store.read_held_remote_grant("from", &host).unwrap() == Some(token));
}

#[test]
fn held_grants_round_trip_with_exact_bytes_and_atomic_replacement() {
    let root = private_tempdir();
    let store = RemoteGrantStore::new(root.path());
    let path = root.path().join("remote-grants/from.json");
    fs::create_dir(path.parent().unwrap()).unwrap();
    let initial = "{\n  \"10\": \"ten\",\n  \"last\": \"old\",\n  \"alpha\": \"alpha\"\n}\n";
    fs::write(&path, initial).unwrap();
    assert_eq!(
        store.read_held_remote_grant("from", &"10".into()).unwrap(),
        Some("ten".into())
    );
    let mut original = File::open(&path).unwrap();
    store
        .store_held_remote_grant("from", &"2".into(), &"two\n🦀".into())
        .unwrap();
    store
        .store_held_remote_grant("from", &"last".into(), &"new".into())
        .unwrap();
    let expected = "{\n  \"2\": \"two\\n🦀\",\n  \"10\": \"ten\",\n  \"last\": \"new\",\n  \"alpha\": \"alpha\"\n}\n";
    let mut previous_bytes = String::new();
    original.read_to_string(&mut previous_bytes).unwrap();
    assert_eq!(previous_bytes, initial);
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    store
        .store_held_remote_grant("to", &"discard".into(), &"token".into())
        .unwrap();
    store.copy_held_remote_grants("from", "to").unwrap();
    store.copy_held_remote_grants("missing", "to").unwrap();
    let target = path.with_file_name("to.json");
    assert_eq!(fs::read_to_string(&target).unwrap(), expected);
    assert_eq!(store.read_held_remote_grant("to", &"discard".into()).unwrap(), None);
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
}

fn pair(host: &str, session: &str) -> Grantee {
    Grantee {
        host_id: host.into(),
        session_id: session.into(),
    }
}

fn check_issued_record(root: &Path, store: &RemoteGrantStore, grantee: &Grantee, token: &JsString) -> Value {
    let ascii = token.to_utf8().unwrap();
    assert_eq!(ascii.len(), 43);
    assert!(
        ascii
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
    );
    assert_eq!(buffer_from_base64(token).len(), 32);
    let hash = format!("{:x}", Sha256::digest(ascii.as_bytes()));
    assert_eq!(
        store.find_issued_remote_grant_hash(Some(token)).as_deref(),
        Some(hash.as_str())
    );
    assert!(store.is_issued_remote_grant_hash(&hash));
    let path = root.join("remote-grants-issued").join(format!("{hash}.json"));
    assert_private_record(&path);
    let raw = fs::read_to_string(path).unwrap();
    let record: Value = serde_json::from_str(&raw).unwrap();
    let created = record["createdAt"].as_str().unwrap();
    let stamp = created.parse::<jiff::Timestamp>().unwrap();
    assert_eq!(
        created,
        crate::utils::iso_time::format_iso_millis(stamp.as_millisecond())
    );
    assert_eq!(
        raw,
        format!(
            "{{\n  \"hostId\": {},\n  \"sessionId\": {},\n  \"createdAt\": {}\n}}\n",
            json!(grantee.host_id),
            json!(grantee.session_id),
            json!(created)
        )
    );
    record
}

#[test]
fn issued_grants_have_private_metadata_and_exact_token_revocation() {
    let root = private_tempdir();
    let store = RemoteGrantStore::new(root.path());
    assert!(store.list_issued_remote_grants().unwrap().is_empty());
    let grantee = pair("host-北", "session-a");
    let first = store.issue_remote_grant(&grantee).unwrap();
    let second = store.issue_remote_grant(&grantee).unwrap();
    assert_ne!(first, second);
    let first_record = check_issued_record(root.path(), &store, &grantee, &first);
    let second_record = check_issued_record(root.path(), &store, &grantee, &second);
    let mut expected = vec![
        (store.find_issued_remote_grant_hash(Some(&first)).unwrap(), first_record),
        (
            store.find_issued_remote_grant_hash(Some(&second)).unwrap(),
            second_record.clone(),
        ),
    ];
    expected.sort_by(|left, right| left.0.cmp(&right.0));
    assert_eq!(
        serde_json::to_value(store.list_issued_remote_grants().unwrap()).unwrap(),
        json!(expected.into_iter().map(|(_, record)| record).collect::<Vec<_>>())
    );
    store
        .store_held_remote_grant("held", &"fixture".into(), &first)
        .unwrap();
    for _ in 0..2 {
        store.revoke_remote_grant_token(&first).unwrap();
    }
    assert!(store.find_issued_remote_grant_hash(Some(&first)).is_none());
    assert_eq!(
        serde_json::to_value(store.list_issued_remote_grants().unwrap()).unwrap(),
        json!([second_record])
    );
    assert_eq!(
        store.read_held_remote_grant("held", &"fixture".into()).unwrap(),
        Some(first)
    );
}

#[test]
fn pair_revocation_preserves_other_hosts_sessions_and_held_tokens() {
    let root = private_tempdir();
    let store = RemoteGrantStore::new(root.path());
    let target = pair("host-a", "session-a");
    let same_host = store.issue_remote_grant(&pair("host-a", "session-b")).unwrap();
    let same_session = store.issue_remote_grant(&pair("host-b", "session-a")).unwrap();
    let first = store.issue_remote_grant(&target).unwrap();
    let second = store.issue_remote_grant(&target).unwrap();
    store.store_held_remote_grant("held", &"host-a".into(), &first).unwrap();
    for _ in 0..2 {
        store.revoke_remote_grants(&target).unwrap();
    }
    for token in [&first, &second] {
        assert!(store.find_issued_remote_grant_hash(Some(token)).is_none());
    }
    for token in [&same_host, &same_session] {
        assert!(store.find_issued_remote_grant_hash(Some(token)).is_some());
    }
    assert_eq!(store.list_issued_remote_grants().unwrap().len(), 2);
    assert_eq!(
        store.read_held_remote_grant("held", &"host-a".into()).unwrap(),
        Some(first)
    );
}

#[test]
fn issued_listing_ignores_legacy_and_scratch_files_and_hides_extra_fields() {
    let root = private_tempdir();
    let store = RemoteGrantStore::new(root.path());
    let legacy = root.path().join("remote-grants-issued.json");
    fs::write(&legacy, "invalid obsolete aggregate").unwrap();
    assert!(store.list_issued_remote_grants().unwrap().is_empty());
    let token = store.issue_remote_grant(&pair("host-a", "session-a")).unwrap();
    let hash = store.find_issued_remote_grant_hash(Some(&token)).unwrap();
    let dir = root.path().join("remote-grants-issued");
    let scratch = dir.join("interrupted.json.tmp");
    fs::write(&scratch, "incomplete record").unwrap();
    let path = dir.join(format!("{hash}.json"));
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let expected = record.clone();
    record["token"] = json!("throwaway-foreign-secret");
    record["hash"] = json!("throwaway-foreign-hash");
    fs::write(&path, record.to_string()).unwrap();
    assert_eq!(
        serde_json::to_value(store.list_issued_remote_grants().unwrap()).unwrap(),
        json!([expected])
    );
    fs::write(&path, "throwaway-foreign-secret:").unwrap();
    let error = store.list_issued_remote_grants().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(error.to_string(), "Invalid JSON in a remote grant record");
    store.revoke_remote_grant_token(&token).unwrap();
    store.revoke_remote_grants(&pair("host-a", "session-a")).unwrap();
    assert_eq!(fs::read_to_string(legacy).unwrap(), "invalid obsolete aggregate");
    assert_eq!(fs::read_to_string(scratch).unwrap(), "incomplete record");
}
