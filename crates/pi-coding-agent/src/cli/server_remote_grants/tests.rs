use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use pi_js_compat::base64::buffer_from_base64;
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Grantee, RemoteGrantStore};
use crate::test_oracle::TsOracle;
use crate::utils::iso_time::format_iso_millis;

const FIXTURE_GRANTOR: &str = "fixture-grantor";
const HELD_SESSION: &str = "session_1.held";
const TS_SLOT: &str = "typescript-issue";
const RUST_SLOT: &str = "rust-issue";

struct Fixture {
    source: TsOracle,
    store: RemoteGrantStore,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = private_tempdir();
        let source = TsOracle::spawn_with_environment(
            "remote-grant-storage-oracle.mts",
            "packages/coding-agent/src/cli/server-remote-grants.ts",
            &[
                ("PI_APPROVED_DELTA", "1".into()),
                ("PI_CODING_AGENT_DIR", root.path().as_os_str().into()),
            ],
        );
        let store = RemoteGrantStore::new(root.path());
        Self { source, store, root }
    }

    fn held_path(&self, session: &str) -> PathBuf {
        self.root.path().join("remote-grants").join(format!("{session}.json"))
    }

    fn issued_path(&self, hash: &str) -> PathBuf {
        self.root
            .path()
            .join("remote-grants-issued")
            .join(format!("{hash}.json"))
    }

    fn source_store(&mut self, session: &str, host: &str, token: &str) {
        let request = json!({"op":"storeHeld","sessionId":session,"grantorHostId":host,"token":token});
        assert_eq!(self.source.request(&request), true);
    }

    fn source_held_matches(&mut self, session: &str, host: &str, token: &str) -> bool {
        let request = json!({"op":"heldMatches","sessionId":session,"grantorHostId":host,"token":token});
        self.source.request(&request) == true
    }

    fn source_issue(&mut self, grantee: &Grantee, slot: &str) -> JsString {
        let request = json!({"op":"issue","grantee":pair_json(grantee),"slot":slot});
        assert_eq!(self.source.request(&request), true);
        self.store
            .read_held_remote_grant(slot, &FIXTURE_GRANTOR.into())
            .unwrap()
            .expect("Rust must read the token stored by TypeScript")
    }

    fn native_issue(&self, grantee: &Grantee, slot: &str) -> JsString {
        let token = self.store.issue_remote_grant(grantee).unwrap();
        self.store
            .store_held_remote_grant(slot, &FIXTURE_GRANTOR.into(), &token)
            .unwrap();
        token
    }

    fn source_is_issued(&mut self, slot: &str) -> bool {
        self.source.request(&json!({"op":"isIssued","slot":slot})) == true
    }

    fn compare_listings(&mut self) -> Value {
        let actual = self.store.list_issued_remote_grants().unwrap();
        let native: Value = serde_json::from_str(&serde_json::to_string(&actual).unwrap()).unwrap();
        let source = self.source.request(&json!({"op":"list"}));
        assert_eq!(native, source);
        native
    }
}

fn pair(host: &str, session: &str) -> Grantee {
    Grantee {
        host_id: host.into(),
        session_id: session.into(),
    }
}

fn pair_json(grantee: &Grantee) -> Value {
    json!({"hostId": grantee.host_id.to_utf8().unwrap(), "sessionId": grantee.session_id.to_utf8().unwrap()})
}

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

fn check_issued_record(fixture: &Fixture, grantee: &Grantee, token: &JsString) {
    let ascii = token.to_utf8().unwrap();
    assert_eq!(ascii.len(), 43);
    assert!(
        ascii
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
    );
    assert_eq!(buffer_from_base64(token).len(), 32);
    let hash = format!("{:x}", Sha256::digest(ascii.as_bytes()));
    assert!(fixture.store.find_issued_remote_grant_hash(Some(token)).as_deref() == Some(hash.as_str()));
    assert!(fixture.store.is_issued_remote_grant_hash(&hash));

    let path = fixture.issued_path(&hash);
    assert_private_record(&path);
    let raw = fs::read_to_string(&path).unwrap();
    let record: Value = serde_json::from_str(&raw).expect("issued record must be JSON");
    let created = record["createdAt"]
        .as_str()
        .expect("issued record must have a timestamp");
    let stamp = created.parse::<jiff::Timestamp>().unwrap();
    assert_eq!(created, format_iso_millis(stamp.as_millisecond()));
    let mut expected = pair_json(grantee);
    expected["createdAt"] = json!(created);
    let expected = format!("{}\n", serde_json::to_string_pretty(&expected).unwrap());
    assert!(raw == expected, "issued record must contain only canonical metadata");
}

#[test]
fn held_grants_round_trip_with_exact_bytes_and_atomic_replacement() {
    let mut fixture = Fixture::new();
    fixture.source_store(HELD_SESSION, "last", "throwaway-old");
    fixture.source_store(HELD_SESSION, "10", "throwaway-ten");
    fixture.source_store(HELD_SESSION, "alpha", "throwaway-alpha");
    let path = fixture.held_path(HELD_SESSION);
    assert_private_record(&path);
    let mut before = File::open(&path).unwrap();
    assert!(
        fixture
            .store
            .read_held_remote_grant(HELD_SESSION, &"10".into())
            .unwrap()
            == Some("throwaway-ten".into())
    );

    fixture
        .store
        .store_held_remote_grant(HELD_SESSION, &"2".into(), &"two\n🦀".into())
        .unwrap();
    fixture
        .store
        .store_held_remote_grant(HELD_SESSION, &"last".into(), &"throwaway-new".into())
        .unwrap();
    assert!(fixture.source_held_matches(HELD_SESSION, "2", "two\n🦀"));
    assert!(fixture.source_held_matches(HELD_SESSION, "last", "throwaway-new"));
    assert_private_record(&path);
    let mut original = String::new();
    before.read_to_string(&mut original).unwrap();
    assert!(
        original
            == concat!(
                "{\n  \"10\": \"throwaway-ten\",\n  \"last\": \"throwaway-old\",\n",
                "  \"alpha\": \"throwaway-alpha\"\n}\n",
            )
    );
    let expected = concat!(
        "{\n  \"2\": \"two\\n🦀\",\n  \"10\": \"throwaway-ten\",\n  \"last\": \"throwaway-new\",\n",
        "  \"alpha\": \"throwaway-alpha\"\n}\n",
    );
    assert!(fs::read_to_string(path).unwrap() == expected);

    let request = json!({"op":"copyHeld","from":HELD_SESSION,"to":"source-copy"});
    assert_eq!(fixture.source.request(&request), true);
    assert!(fs::read_to_string(fixture.held_path("source-copy")).unwrap() == expected);
    fixture.source_store("native-copy", "discard", "throwaway-discarded");
    fixture
        .store
        .copy_held_remote_grants("source-copy", "native-copy")
        .unwrap();
    assert!(fs::read_to_string(fixture.held_path("native-copy")).unwrap() == expected);
    assert!(fixture.source_held_matches("native-copy", "last", "throwaway-new"));
    assert_eq!(
        fs::read_dir(fixture.held_path("native-copy").parent().unwrap())
            .unwrap()
            .count(),
        3
    );
}

#[test]
fn issued_grants_round_trip_with_exact_metadata_and_per_token_rollback() {
    let mut fixture = Fixture::new();
    assert_eq!(fixture.compare_listings(), json!([]));
    assert!(fixture.store.find_issued_remote_grant_hash(None).is_none());
    assert!(fixture.store.find_issued_remote_grant_hash(Some(&"".into())).is_none());
    let grantee = pair("host-北", "session-1");
    let source = fixture.source_issue(&grantee, TS_SLOT);
    let native = fixture.native_issue(&grantee, RUST_SLOT);
    assert!(
        source != native,
        "two issuances to the same pair must yield distinct tokens"
    );
    check_issued_record(&fixture, &grantee, &source);
    check_issued_record(&fixture, &grantee, &native);
    assert!(fixture.source_is_issued(RUST_SLOT));
    assert_eq!(fixture.compare_listings().as_array().unwrap().len(), 2);

    for _ in 0..2 {
        assert_eq!(
            fixture.source.request(&json!({"op":"revokeToken","slot":RUST_SLOT})),
            true
        );
    }
    assert!(fixture.store.find_issued_remote_grant_hash(Some(&native)).is_none());
    assert!(fixture.source_is_issued(TS_SLOT));
    assert_eq!(fixture.compare_listings().as_array().unwrap().len(), 1);
    for _ in 0..2 {
        fixture.store.revoke_remote_grant_token(&source).unwrap();
    }
    assert!(!fixture.source_is_issued(TS_SLOT));
    assert_eq!(fixture.compare_listings(), json!([]));
    assert!(
        fixture
            .store
            .read_held_remote_grant(TS_SLOT, &FIXTURE_GRANTOR.into())
            .unwrap()
            == Some(source)
    );
}

#[test]
fn pair_revocation_removes_all_issuances_but_preserves_neighboring_pairs() {
    let mut fixture = Fixture::new();
    let grantee = pair("host-a", "session-a");
    fixture.native_issue(&pair("host-a", "session-b"), "other-session");
    fixture.source_issue(&pair("host-b", "session-a"), "other-host");
    let neighbors = fixture.compare_listings();
    fixture.source_issue(&grantee, TS_SLOT);
    fixture.native_issue(&grantee, RUST_SLOT);
    assert_eq!(fixture.compare_listings().as_array().unwrap().len(), 4);
    fixture.store.revoke_remote_grants(&grantee).unwrap();
    assert_eq!(fixture.compare_listings(), neighbors);
    assert!(!fixture.source_is_issued(TS_SLOT));
    assert!(!fixture.source_is_issued(RUST_SLOT));
    assert!(fixture.held_path(TS_SLOT).is_file());
    assert!(fixture.held_path(RUST_SLOT).is_file());

    fixture.source_issue(&grantee, TS_SLOT);
    let native = fixture.native_issue(&grantee, RUST_SLOT);
    let request = json!({"op":"revokePair","grantee":pair_json(&grantee)});
    assert_eq!(fixture.source.request(&request), true);
    assert_eq!(fixture.compare_listings(), neighbors);
    assert!(fixture.store.find_issued_remote_grant_hash(Some(&native)).is_none());
    assert!(fixture.held_path(TS_SLOT).is_file());
    assert!(fixture.held_path(RUST_SLOT).is_file());
}

#[test]
fn legacy_aggregate_and_scratch_files_are_not_grants() {
    let mut fixture = Fixture::new();
    let legacy = "throwaway-legacy-token";
    let hash = format!("{:x}", Sha256::digest(legacy.as_bytes()));
    let grantee = pair("host-a", "session-a");
    let legacy_path = fixture.root.path().join("remote-grants-issued.json");
    let metadata = json!({"hostId":"host-a","sessionId":"session-a","createdAt":"2026-12-01T00:00:00.000Z"});
    let prior_format = json!({(hash.clone()):metadata});
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&legacy_path)
        .unwrap()
        .write_all(prior_format.to_string().as_bytes())
        .unwrap();
    fixture.source_store(TS_SLOT, FIXTURE_GRANTOR, legacy);
    assert!(
        fixture
            .store
            .find_issued_remote_grant_hash(Some(&legacy.into()))
            .is_none()
    );
    assert!(!fixture.source_is_issued(TS_SLOT));
    fixture.store.revoke_remote_grants(&grantee).unwrap();
    assert!(legacy_path.is_file());
    let dir = fixture.issued_path(&hash).parent().unwrap().to_owned();
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    fs::write(dir.join("interrupted.json.tmp"), "incomplete record").unwrap();
    assert_eq!(fixture.compare_listings(), json!([]));
    fixture.store.revoke_remote_grants(&grantee).unwrap();
    assert_eq!(
        fs::read(dir.join("interrupted.json.tmp")).unwrap(),
        b"incomplete record"
    );
}

#[test]
fn listing_only_returns_metadata_and_corrupt_records_do_not_echo_contents() {
    let fixture = Fixture::new();
    let token = fixture.native_issue(&pair("host-a", "session-a"), RUST_SLOT);
    let hash = fixture.store.find_issued_remote_grant_hash(Some(&token)).unwrap();
    let path = fixture.issued_path(&hash);
    assert_private_record(&path);
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let expected = record.clone();
    record["token"] = json!("throwaway-foreign-secret");
    record["hash"] = json!("throwaway-foreign-hash");
    fs::write(&path, record.to_string()).unwrap();
    let listed = fixture.store.list_issued_remote_grants().unwrap();
    let listed: Value = serde_json::from_str(&serde_json::to_string(&listed).unwrap()).unwrap();
    assert!(
        listed == json!([expected]),
        "listing exposed data outside the metadata schema"
    );
    fs::write(&path, "throwaway-foreign-secret:").unwrap();
    let error = fixture.store.list_issued_remote_grants().unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(!error.to_string().contains("throwaway-foreign-secret"));
    assert!(!error.to_string().contains(&hash));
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
