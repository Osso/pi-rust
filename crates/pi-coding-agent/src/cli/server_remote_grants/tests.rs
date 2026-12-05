use std::fs::{self, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use super::RemoteGrantStore;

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
