use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_fs::{
    NodeFsError, NodeReadApi, node_fs_error_record, node_path_argument_error, node_read_error_record,
    node_spawn_error_record, node_unix_connect_error, node_unix_listen_error,
};
use std::io;

fn missing_directory() -> String {
    format!("/tmp/pi-nodefs-missing-{}", std::process::id())
}

fn raw_path() -> JsString {
    JsString::from(missing_directory()) + "/" + JsString::from_utf16(vec![0xd800]) + "/child"
}

fn expected_repaired_path_error() -> JsValue {
    let path = format!("{}/\u{fffd}/child", missing_directory());
    pi_js_compat::js_json!({
        "name": "Error",
        "code": "ENOENT",
        "message": format!("ENOENT: no such file or directory, open '{path}'"),
        "syscall": "open",
        "path": path,
    })
}

fn record_value(record: NodeFsError) -> JsValue {
    pi_js_compat::js_json!({"name":record.name,"code":record.code,"message":record.message,"syscall":record.syscall,"path":record.path})
}

#[test]
fn fs_sync_repairs_only_the_crossed_filesystem_path() {
    let path = raw_path();
    assert_eq!(
        record_value(node_fs_error_record(&io::Error::from_raw_os_error(2), "open", &path)),
        expected_repaired_path_error()
    );
}
#[test]
fn fs_promises_repairs_only_the_crossed_filesystem_path() {
    let path = raw_path();
    assert_eq!(
        record_value(node_read_error_record(
            &io::Error::from_raw_os_error(2),
            &path,
            NodeReadApi::PromisesReadFile
        )),
        expected_repaired_path_error()
    );
}
#[test]
fn spawn_keeps_raw_executable_in_message_syscall_and_path() {
    let path = raw_path();
    let syscall = JsString::from("spawn ") + path.clone();
    let expected = pi_js_compat::js_json!({
        "name": "Error",
        "code": "ENOENT",
        "message": syscall.clone() + " ENOENT",
        "syscall": syscall,
        "path": path,
    });
    assert_eq!(
        record_value(node_spawn_error_record(&io::Error::from_raw_os_error(2), &path)),
        expected
    );
}
#[test]
fn sockets_keep_raw_address_in_connect_and_listen_errors() {
    let path = raw_path();
    assert_eq!(
        pi_js_compat::js_json!({"message":node_unix_connect_error(&io::Error::from_raw_os_error(2), &path)}),
        pi_js_compat::js_json!({"message": JsString::from("connect ENOENT ") + path.clone()})
    );
    assert_eq!(
        pi_js_compat::js_json!({"message":node_unix_listen_error(&io::Error::from_raw_os_error(2), &path)}),
        pi_js_compat::js_json!({"message": JsString::from("listen EACCES: permission denied ") + path.clone()})
    );
}
#[test]
fn nul_validation_inspects_raw_units_before_any_boundary_repair() {
    let truncated = JsString::from("😀".repeat(63)) + JsString::from_utf16(vec![0xd83d]) + "...";
    for (path, received) in [
        (
            JsString::from("before-") + JsString::from_utf16(vec![0xd800, 0]) + "after",
            JsString::from(r"before-\ud800\x00after'"),
        ),
        (JsString::from("😀".repeat(80)) + "\0tail", truncated),
    ] {
        let expected =
            JsString::from("The argument 'path' must be a string, Uint8Array, or URL without null bytes. Received '")
                + received;
        let actual = node_path_argument_error(&path).unwrap();
        assert_eq!(actual.message, expected);
        assert_eq!(actual.name, "TypeError");
        assert_eq!(actual.code, "ERR_INVALID_ARG_VALUE");
    }
}
