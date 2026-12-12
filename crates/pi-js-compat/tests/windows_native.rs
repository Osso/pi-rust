#![cfg(windows)]

use pi_js_compat::collator::locale_compare_utf16;
use pi_js_compat::js_json::JsString;
use pi_js_compat::node_fs::{mkdtemp, node_error_code};
use pi_js_compat::node_os::{homedir, tmpdir};
use std::cmp::Ordering::Less;
use std::path::PathBuf;

#[test]
fn native_profile_temp_and_file_errors_use_windows_paths() {
    let profile = std::env::var("USERPROFILE").unwrap();
    assert_eq!(homedir().unwrap(), JsString::from(profile));
    let temp = PathBuf::from(tmpdir().to_utf8().unwrap());
    assert_eq!(temp, std::env::temp_dir());
    let prefix = temp.join("pi-native-");
    let directory = mkdtemp(&prefix.to_str().unwrap().into()).unwrap();
    let directory = PathBuf::from(directory.to_utf8().unwrap());
    let missing = std::fs::read(directory.join("absent").join("child")).unwrap_err();
    let exists = std::fs::create_dir(&directory).unwrap_err();
    std::fs::remove_dir(directory).unwrap();
    assert_eq!(node_error_code(&missing), "ENOENT");
    assert_eq!(node_error_code(&exists), "EEXIST");
}

#[test]
fn raw_surrogates_do_not_alias_private_use_or_replacement_characters() {
    for pair in [0xd800, 0xdfff, 0xe000, 0xe001, 0xfffd].windows(2) {
        assert_eq!(locale_compare_utf16(&pair[..1], &pair[1..]), Less);
    }
    assert_eq!(locale_compare_utf16(&[0xd800, 0xdc00], &[0xd800]), Less);
    assert_eq!(locale_compare_utf16(&[0xd800], &[0xe000, 0xe000]), Less);
}
