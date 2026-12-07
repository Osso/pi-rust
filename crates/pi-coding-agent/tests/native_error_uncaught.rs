use pi_coding_agent::utils::uncaught::format_uncaught;
use pi_js_compat::{
    js_json::{JsString, JsValue},
    node_error::{NativeErrorClass, NativeNodeError},
};

#[test]
fn native_errors_keep_constructor_string_behavior_at_uncaught_boundary() {
    let renamed = JsString::from_utf16(vec![82, 101, 110, 97, 109, 101, 100, 0xd800]);
    let empty = JsString::default();
    let system_message = "A system error occurred: uv_os_homedir returned EIO (i/o error)";
    let system_text = " [ERR_SYSTEM_ERROR]: A system error occurred: uv_os_homedir returned EIO (i/o error)";
    let cases = [
        (
            false,
            renamed.clone(),
            renamed.clone() + ": plain message",
            "plain message",
        ),
        (false, empty.clone(), JsString::from("plain message"), "plain message"),
        (true, renamed.clone(), renamed + system_text, system_message),
        (true, empty, JsString::from(system_text), system_message),
    ];
    for (system, name, expected_text, expected_message) in cases {
        let mut error = if system {
            pi_js_compat::node_os::homedir_system_error(-5, "EIO", "i/o error")
        } else {
            NativeNodeError::from_constructor(NativeErrorClass::TypeError, "plain message")
                .with_property("code", JsValue::String("EXAMPLE".into()))
        };
        error.name = name;
        assert_eq!(format_uncaught(&error).units(), expected_text.units(), "{error:?}");
        assert_eq!(error.to_string(), expected_message, "{error:?}");
        assert!(error.is_instance_of(NativeErrorClass::Error), "{error:?}");
    }
}
