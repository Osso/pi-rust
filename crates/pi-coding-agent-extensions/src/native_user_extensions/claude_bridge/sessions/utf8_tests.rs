use super::*;
#[test]
fn association_replaces_invalid_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::at(dir.path().join("claude"), dir.path().join("agent"));
    let key = JsString::from("pi-session");
    let path = store.association_path(&key).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        b"{\"cwd\":\"/project\",\"sessionId\":\"before\xe2\x82after\xff\",\"retained\":true}",
    )
    .unwrap();
    assert_eq!(
        store.recorded(&key, Path::new("/project")).unwrap(),
        Some("before\u{fffd}after\u{fffd}".into())
    );
}
