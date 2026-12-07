use pi_js_compat::js_json::{self, JsString};

#[test]
fn spawn_argument_validation_rejects_empty_files_and_embedded_nuls() {
    let long_argument = JsString::from("x".repeat(115)) + JsString::from_utf16(vec![0xd800, 0]) + "tail";
    let long_message = format!(
        r"The argument 'args[0]' must be a string without null bytes. Received '{}\ud800\x00ta...",
        "x".repeat(115)
    );
    let cases = [
        (
            JsString::from(""),
            vec![],
            Some("The argument 'file' cannot be empty. Received ''"),
        ),
        (
            JsString::from("bad\0file"),
            vec!["bad\0argument".into()],
            Some(r"The argument 'file' must be a string without null bytes. Received 'bad\x00file'"),
        ),
        (
            JsString::from("/bin/true"),
            vec!["first".into(), "second\0argument".into()],
            Some(r"The argument 'args[1]' must be a string without null bytes. Received 'second\x00argument'"),
        ),
        (
            JsString::from("/bin/true"),
            vec![long_argument],
            Some(long_message.as_str()),
        ),
        (
            JsString::from("/bin/true"),
            vec![JsString::from_utf16(vec![0xd800])],
            None,
        ),
        (JsString::from("/missing/unused"), vec![], None),
    ];
    for (file, args, message) in cases {
        let request = pi_js_compat::js_json!({"file":file,"args":args});
        let expected = match message {
            Some(message) => pi_js_compat::js_json!({
                "error": {"name": "TypeError", "message": message, "code": "ERR_INVALID_ARG_VALUE"},
                "constructor": "TypeError",
                "text": format!("TypeError [ERR_INVALID_ARG_VALUE]: {message}"),
            }),
            None => pi_js_compat::js_json!({"ok":true}),
        };
        let actual = match pi_js_compat::node_child_process::validate_spawn_arguments(&file, &args) {
            Ok(()) => pi_js_compat::js_json!({"ok":true}),
            Err(error) => pi_js_compat::js_json!({
                "error":error.value(), "constructor":error.constructor_class().name(), "text":error.string_value()
            }),
        };
        assert_eq!(actual, expected, "{}", js_json::stringify_lossless(&request));
    }
}
