use pi_js_compat::js_json::JsString;

#[test]
fn native_operation_error_survives_the_io_carrier() {
    use pi_coding_agent::core::tools::node_fs::{operation_error, operation_error_message};
    let message = JsString::from("operation-") + JsString::from_utf16(vec![0xd800]);
    assert_eq!(operation_error_message(&operation_error(message.clone())), message);
}
