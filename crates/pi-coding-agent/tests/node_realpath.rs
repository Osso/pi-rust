#![cfg(unix)]

use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_error::NativeNodeError;
use pi_js_compat::node_fs::{realpath, realpath_sync_native};
use std::os::unix::ffi::OsStringExt;

fn expected_system_error(path: &str, errno: i32, code: &str, description: &str) -> JsValue {
    let message = format!("{code}: {description}, realpath '{path}'");
    json!({
        "ok": false,
        "value": {"name": "Error", "message": message.as_str(), "errno": errno,
            "code": code, "syscall": "realpath", "path": path},
        "constructor": "Error",
        "string": format!("Error: {message}"),
    })
}

fn expected_null_byte_error(received: JsString) -> JsValue {
    let message =
        JsString::from("The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received ")
            + received;
    json!({
        "ok": false,
        "value": {"name": "TypeError", "message": message.clone(), "code": "ERR_INVALID_ARG_VALUE"},
        "constructor": "TypeError",
        "string": JsString::from("TypeError [ERR_INVALID_ARG_VALUE]: ") + message,
    })
}

fn native_result(result: Result<JsString, Box<NativeNodeError>>) -> JsValue {
    match result {
        Ok(path) => json!({"ok":true,"value":path}),
        Err(error) => json!({"ok":false,"value":error.value(),
            "constructor":error.constructor_class().name(),"string":error.string_value()}),
    }
}

#[tokio::test]
async fn shared_realpath_keeps_path_values_and_original_error_identity() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("directory")).unwrap();
    std::fs::write(root.path().join("file"), "fixture").unwrap();
    std::os::unix::fs::symlink("directory", root.path().join("alias")).unwrap();
    std::os::unix::fs::symlink("loop", root.path().join("loop")).unwrap();
    let raw_name = std::ffi::OsString::from_vec(b"raw-\xff".to_vec());
    std::fs::create_dir(root.path().join(&raw_name)).unwrap();
    std::os::unix::fs::symlink(&raw_name, root.path().join("raw-alias")).unwrap();
    let prefix = format!("{}/", root.path().to_str().unwrap());
    let canonical_root = root.path().canonicalize().unwrap();
    let resolved_prefix = format!("{}/", canonical_root.to_str().unwrap());
    let long_component = "x".repeat(140);
    let long_received = format!("'{prefix}{long_component}");
    const MAX_RECEIVED_UNITS: usize = 128;
    let truncated = JsString::from_utf16(long_received.encode_utf16().take(MAX_RECEIVED_UNITS).collect());
    let path = |suffix: &str| JsString::from(format!("{prefix}{suffix}"));
    let success = |suffix: &str| json!({"ok": true, "value": format!("{resolved_prefix}{suffix}")});
    let cases = [
        (path("directory"), success("directory")),
        (path("alias/../file"), success("file")),
        (path("raw-alias"), success("raw-�")),
        (
            path("missing/deep/file"),
            expected_system_error(
                &format!("{prefix}missing/deep/file"),
                -2,
                "ENOENT",
                "no such file or directory",
            ),
        ),
        (
            path("file/child"),
            expected_system_error(&format!("{prefix}file/child"), -20, "ENOTDIR", "not a directory"),
        ),
        (
            path("loop"),
            expected_system_error(
                &format!("{prefix}loop"),
                -40,
                "ELOOP",
                "too many symbolic links encountered",
            ),
        ),
        (
            path("null\0path"),
            expected_null_byte_error(format!(r"'{prefix}null\x00path'").into()),
        ),
        (
            JsString::from(prefix.as_str()) + JsString::from_utf16(vec![0xd800]) + "\0path",
            expected_null_byte_error(format!(r"'{prefix}\ud800\x00path'").into()),
        ),
        (
            path(&format!("{long_component}🐱\0path")),
            expected_null_byte_error(truncated + "..."),
        ),
    ];
    for (path, expected) in cases {
        assert_eq!(native_result(realpath(&path).await), expected, "async {path:?}");
        assert_eq!(
            native_result(realpath_sync_native(&path)),
            expected,
            "sync native {path:?}"
        );
    }
}
