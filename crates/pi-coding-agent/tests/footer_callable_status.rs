use pi_ai::request::CallbackError;
use pi_coding_agent::core::extensions::types::ExtensionUiContext;
use pi_coding_agent::core::footer_data_provider::ExtensionStatus;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use std::sync::Arc;

fn callback_error() -> CallbackError {
    NativeNodeError::from_constructor(
        NativeErrorClass::TypeError,
        JsString::from("status-") + JsString::from_utf16(vec![0xd800]),
    )
    .with_property("code", JsValue::String("ESTATUS".into()))
    .into()
}

#[test]
fn no_op_ui_status_does_not_evaluate_a_callable() {
    struct NoOp;
    impl ExtensionUiContext for NoOp {}
    let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = Arc::clone(&called);
    NoOp.set_status(
        &"ignored".into(),
        Some(ExtensionStatus::Callback(Arc::new(move |_| {
            observed.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(callback_error())
        }))),
    )
    .unwrap();
    assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
}

// Shared support is compiled once per integration target.
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
