use pi_js_compat::js_json::JsString;
use pi_js_compat::node_fs::{
    exists_sync, mkdtemp, node_errno_description, node_errno_name, node_error_code, node_fs_dest_error, node_fs_error,
    node_fs_error_record, node_read_error,
};
use serde_json::json;
use std::fs;
use std::io;
use std::path::PathBuf;

#[test]
fn eio_messages_omit_the_path_for_pathless_close() {
    for (syscall, path, expected) in [
        ("close", "", json!({"message": "EIO: i/o error, close", "path": null})),
        (
            "open",
            "fixture",
            json!({"message": "EIO: i/o error, open 'fixture'", "path": "fixture"}),
        ),
    ] {
        let record = node_fs_error_record(&io::Error::from_raw_os_error(5), syscall, &path.into());
        assert_eq!(json!({"message":record.message,"path":record.path}), expected);
    }
}

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("remove isolated filesystem fixture");
    }
}

#[test]
fn exists_sync_checks_node_encoded_paths_and_follows_symlinks() {
    let prefix = std::env::temp_dir().join("pi-exists-sync-");
    let root = mkdtemp(&JsString::from(prefix.to_str().unwrap())).unwrap();
    let fixture = Fixture(PathBuf::from(root.to_utf8().unwrap()));
    fs::write(fixture.0.join("file-\u{fffd}"), "fixture").unwrap();
    std::os::unix::fs::symlink("file-\u{fffd}", fixture.0.join("link")).unwrap();
    std::os::unix::fs::symlink("missing", fixture.0.join("dangling")).unwrap();

    for (path, expected) in [
        (root.clone(), true),
        (root.clone() + "/file-\u{fffd}", true),
        (root.clone() + "/file-" + JsString::from_utf16(vec![0xd800]), true),
        (root.clone() + "/link", true),
        (root.clone() + "/missing", false),
        (root.clone() + "/dangling", false),
        (root + "/file-\u{fffd}\0", false),
    ] {
        assert_eq!(exists_sync(&path), expected, "{path:?}");
    }
}

#[test]
fn console_messages_escape_paths_and_format_spawnargs() {
    let full_row = "    'x', 'x', 'x', 'x', 'x', 'x', 'x', 'x', 'x', 'x', 'x', 'x',\n";
    let folded_spawnargs = format!(
        "'cargo',\n  spawnargs: [\n{}    'x', 'x', 'x', 'x',\n    ... 1 more item\n  ]",
        full_row.repeat(8)
    );
    let cases = [
        ("plain", None, "'plain'"),
        ("single'quote", None, r#""single'quote""#),
        ("both'\"quotes", None, r#"`both'"quotes`"#),
        ("all'\"`quotes\n\t\u{0}\u{1b}", None, r#"'all\'"`quotes\n\t\x00\x1B'"#),
        (
            "cargo",
            Some(vec!["test".into(), "-p".into(), "pi-evals".into()]),
            "'cargo',\n  spawnargs: [ 'test', '-p', 'pi-evals' ]",
        ),
        ("cargo", Some(vec!["x".into(); 101]), folded_spawnargs.as_str()),
    ];
    for (path, args, path_and_args) in cases {
        let record = node_fs_error_record(&io::Error::from_raw_os_error(2), "mkdir", &path.into());
        let expected = format!(
            "Error: ENOENT: no such file or directory, mkdir '{path}' {{\n  errno: -2,\n  code: 'ENOENT',\n  syscall: 'mkdir',\n  path: {path_and_args}\n}}\n"
        );
        assert_eq!(record.console_message(args.as_deref()) + "\n", JsString::from(expected));
    }
}

#[test]
fn constructed_error_kinds_keep_existing_messages_without_invented_errno() {
    for (kind, code, description) in [
        (io::ErrorKind::NotFound, "ENOENT", "no such file or directory"),
        (io::ErrorKind::PermissionDenied, "EACCES", "permission denied"),
        (
            io::ErrorKind::IsADirectory,
            "EISDIR",
            "illegal operation on a directory",
        ),
        (io::ErrorKind::NotADirectory, "ENOTDIR", "not a directory"),
        (io::ErrorKind::AlreadyExists, "EEXIST", "file already exists"),
        (io::ErrorKind::InvalidInput, "EINVAL", "invalid argument"),
        (io::ErrorKind::DirectoryNotEmpty, "ENOTEMPTY", "directory not empty"),
        (io::ErrorKind::Other, "EIO", "custom detail"),
    ] {
        let error = io::Error::new(kind, "custom detail");
        let record = node_fs_error_record(&error, "open", &"fixture".into());
        assert_eq!(record.errno, None);
        assert_eq!(record.path.as_ref(), Some(&JsString::from("fixture")));
        assert_eq!(
            record.message,
            JsString::from(format!("{code}: {description}, open 'fixture'"))
        );
        assert_eq!(record.code, code);
        assert_eq!(node_error_code(&error), code);
        if kind == io::ErrorKind::IsADirectory {
            assert_eq!(
                node_read_error(&error, &"fixture".into()),
                "EISDIR: illegal operation on a directory, read 'fixture'"
            );
        }
    }
}

#[test]
fn errno_names_and_text_file_busy_description_match_libuv() {
    for (errno, name) in [
        (2, "ENOENT"),
        (13, "EACCES"),
        (20, "ENOTDIR"),
        (21, "EISDIR"),
        (26, "ETXTBSY"),
        (40, "ELOOP"),
    ] {
        assert_eq!(node_errno_name(errno), Some(name));
        assert_eq!(node_error_code(&io::Error::from_raw_os_error(errno)), name);
    }
    for errno in [-1, 4096] {
        assert_eq!(node_errno_name(errno), None);
    }
    let error = io::Error::from_raw_os_error(26);
    assert_eq!(
        node_fs_error(&error, "open", &"busy".into()),
        JsString::from("ETXTBSY: text file is busy, open 'busy'")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn errno_outside_the_libuv_table_is_named_by_the_os() {
    // EDQUOT (122): libuv has no name for it; the live failure printed "Unknown system error -122".
    let error = io::Error::from_raw_os_error(122);
    assert_eq!(node_error_code(&error), "EDQUOT");
    assert_eq!(
        node_fs_error(&error, "open", &"settings.json".into()),
        JsString::from("EDQUOT: quota exceeded, open 'settings.json'")
    );
    assert_eq!(node_errno_description(4000), "Unknown system error -4000");
}

#[test]
fn removed_current_directory_error_has_node_message_and_pathless_own_fields() {
    let error = io::Error::from_raw_os_error(2);
    let record = node_fs_error_record(&error, "uv_cwd", &JsString::default());
    assert_eq!(record.name, "Error");
    assert_eq!(record.errno, Some(-2));
    assert_eq!(record.code, "ENOENT");
    assert_eq!(record.syscall, "uv_cwd");
    assert_eq!(record.path, None);
    assert_eq!(
        record.message,
        "ENOENT: process.cwd failed with error no such file or directory, the current working directory was likely removed without changing the working directory, uv_cwd"
    );
}

#[test]
fn filesystem_error_console_escapes_vertical_tab_in_the_path_field() {
    let directory = std::env::temp_dir().join(format!("pi-node-vt-{}", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let fixture = Fixture(directory);
    let file = fixture.0.join("vertical\u{b}tab");
    fs::write(&file, "fixture").unwrap();
    let error = fs::create_dir(&file).unwrap_err();
    let record = node_fs_error_record(&error, "mkdir", &file.to_str().unwrap().into());
    let directory = fixture.0.to_str().unwrap();
    let expected = format!(
        "Error: EEXIST: file already exists, mkdir '{directory}/vertical\u{b}tab' {{\n  errno: -17,\n  code: 'EEXIST',\n  syscall: 'mkdir',\n  path: '{directory}/vertical\\x0Btab'\n}}\n"
    );
    assert_eq!(record.console_message(None) + "\n", JsString::from(expected));
}

#[test]
fn rename_and_copyfile_errors_show_both_paths() {
    let root = std::env::temp_dir().join(format!("pi-node-fs-dest-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let source = root.join("missing ' source");
    let dest = root.join("dest");
    for syscall in ["rename", "copyfile"] {
        let error = match syscall {
            "rename" => fs::rename(&source, &dest).unwrap_err(),
            _ => fs::copy(&source, &dest).map(|_| ()).unwrap_err(),
        };
        let expected = format!(
            "ENOENT: no such file or directory, {syscall} '{}' -> '{}'",
            source.display(),
            dest.display()
        );
        let actual = node_fs_dest_error(
            &error,
            syscall,
            &JsString::from(source.to_str().unwrap()),
            &JsString::from(dest.to_str().unwrap()),
        );
        assert_eq!(actual.to_utf8().unwrap(), expected);
    }
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn mkdtemp_creates_distinct_private_directories_with_exact_prefix() {
    use std::os::unix::fs::PermissionsExt;
    let root = mkdtemp(&std::env::temp_dir().join("pi-mkdtemp-").to_str().unwrap().into()).unwrap();
    let fixture = Fixture(PathBuf::from(root.to_utf8().unwrap()));
    let prefix = fixture.0.join("é-prefix-");
    let prefix = prefix.to_str().unwrap();
    let first = mkdtemp(&prefix.into()).unwrap();
    let second = mkdtemp(&prefix.into()).unwrap();
    assert_ne!(first, second);
    for result in [first, second] {
        let path = result.to_utf8().unwrap();
        let suffix = path.strip_prefix(prefix).unwrap();
        assert_eq!(suffix.len(), 6);
        assert!(suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()));
        let metadata = fs::metadata(path).unwrap();
        assert!(metadata.is_dir());
        assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
    }
}

#[test]
fn mkdtemp_rejects_nul_prefix_as_coded_type_error() {
    let error = mkdtemp(&"a\0b".into()).unwrap_err();
    assert_eq!(
        error.constructor_class(),
        pi_js_compat::node_error::NativeErrorClass::TypeError
    );
    assert_eq!(error.name, "TypeError");
    assert_eq!(
        error.message,
        r"The argument 'prefix' must be a string, Uint8Array, or URL without null bytes. Received 'a\x00b'"
    );
    assert_eq!(error.value().to_serde().unwrap()["code"], "ERR_INVALID_ARG_VALUE");
}

#[test]
fn mkdtemp_reports_unexpanded_template_on_missing_parent() {
    let root = mkdtemp(&std::env::temp_dir().join("pi-mkdtemp-").to_str().unwrap().into()).unwrap();
    let fixture = Fixture(PathBuf::from(root.to_utf8().unwrap()));
    let prefix = fixture.0.join("missing/prefix-");
    let prefix = prefix.to_str().unwrap();
    let error = mkdtemp(&prefix.into()).unwrap_err();
    let template = format!("{prefix}XXXXXX");
    assert_eq!(
        error.value().to_serde().unwrap(),
        json!({
            "name": "Error", "code": "ENOENT", "errno": -2, "syscall": "mkdtemp",
            "path": template, "message": format!("ENOENT: no such file or directory, mkdtemp '{template}'"),
        })
    );
}
