use super::*;

pub(super) fn number_flags(code: f64) -> JsValue {
    object([
        ("negativeZero", JsValue::Bool(code == 0.0 && code.is_sign_negative())),
        ("nan", JsValue::Bool(code.is_nan())),
        ("positiveInfinity", JsValue::Bool(code == f64::INFINITY)),
        ("negativeInfinity", JsValue::Bool(code == f64::NEG_INFINITY)),
    ])
}
pub(super) fn fixture_exit_code(request: &JsValue) -> Option<f64> {
    match request.get("resultCode") {
        Some(JsValue::Null) => None,
        Some(value) => Some(pi_js_compat::number::parse_number(
            &value.as_string().unwrap().to_utf8().unwrap(),
        )),
        None => (request.get("operation") != Some(&text("helper-null"))).then_some(17.0),
    }
}

const PRIVATE_EXIT: &str = "PI_PRIVATE_RESTART_DEFAULT_EXIT";
#[test]
fn default_exit_child() {
    let Some(input) = std::env::var_os(PRIVATE_EXIT) else {
        return;
    };
    let input = std::path::PathBuf::from(input);
    let request = pi_js_compat::js_json::parse_lossless(std::fs::read_to_string(&input).unwrap()).unwrap();
    let code = fixture_exit_code(&request).unwrap();
    let dependencies = SelfRestartDependencies {
        execve: None,
        spawn_self_restart: Some(Arc::new(move |_, _| Box::pin(async move { Ok(code) }))),
        ..Default::default()
    };
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = executor
        .block_on(restart_current_process(restart_request(&request), &dependencies))
        .unwrap_err();
    let wire = object([("calls", JsValue::Array(vec![])), ("error", error_wire(&error))]);
    std::fs::write(
        input.parent().unwrap().join("error.json"),
        pi_js_compat::js_json::stringify_lossless(&wire),
    )
    .unwrap();
    std::process::exit(0);
}
