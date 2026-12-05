use pi_js_compat::abort::AbortReason;
use pi_js_compat::js_json::{JsString, JsValue, stringify_lossless};
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};

#[test]
fn native_error_classes_are_distinct_from_names_and_not_serialized() {
    use NativeErrorClass::*;
    let classes = [
        (Error, "Error"),
        (EvalError, "EvalError"),
        (RangeError, "RangeError"),
        (ReferenceError, "ReferenceError"),
        (SyntaxError, "SyntaxError"),
        (TypeError, "TypeError"),
        (URIError, "URIError"),
        (AggregateError, "AggregateError"),
    ];
    for (class, name) in classes {
        let native = NativeNodeError::from_constructor(class, "message");
        assert_eq!(native.constructor_class(), class);
        assert_eq!(native.name, name);
        assert_eq!(
            native.value(),
            pi_js_compat::js_json!({"name": name, "message": "message"})
        );
        for error in [
            native,
            NativeNodeError::from_constructor(class, "message")
                .with_property("name", JsValue::String("TypeError".into())),
        ] {
            for (candidate, _) in classes {
                assert_eq!(
                    error.is_instance_of(candidate),
                    candidate == Error || candidate == class
                );
            }
        }
    }
    let renamed = NativeNodeError::new("TypeError", "plain");
    assert_eq!(renamed.constructor_class(), Error);
    assert!(renamed.is_instance_of(Error));
    assert!(!renamed.is_instance_of(TypeError));
}

#[test]
fn native_error_classes_keep_utf16_names_messages_and_properties() {
    let name = JsString::from_utf16(vec![b'n' as u16, 0xd800]);
    let message = JsString::from_utf16(vec![0xdc00, b'm' as u16]);
    let native = NativeNodeError::from_constructor(NativeErrorClass::RangeError, "old")
        .with_property("name", JsValue::String(name.clone()))
        .with_property("message", JsValue::String(message.clone()))
        .with_property("detail", JsValue::String(name.clone()));
    assert_eq!(native.constructor_class(), NativeErrorClass::RangeError);
    assert!(native.is_instance_of(NativeErrorClass::RangeError));
    assert_eq!(native.name, name);
    assert_eq!(native.message, message);
    assert_eq!(native.string_value().units(), &[110, 0xd800, 58, 32, 0xdc00, 109]);
    assert_eq!(
        stringify_lossless(&native.value()),
        r#"{"name":"n\ud800","message":"\udc00m","detail":"n\ud800"}"#
    );
}

#[test]
fn native_error_classes_preserve_branded_cause_and_replace_in_order() {
    let nested = NativeNodeError::from_constructor(NativeErrorClass::TypeError, "nested");
    let lookalike = pi_js_compat::js_json!({"name":"TypeError","message":"nested"});
    let dom = NativeNodeError::new("AbortError", "cancel").with_property("code", JsValue::Number(20.0));
    let dom_record = pi_js_compat::js_json!({"name":"AbortError","message":"cancel","code":20});
    for (cause, record) in [
        (AbortReason::Error(nested), lookalike.clone()),
        (
            AbortReason::Value(lookalike),
            pi_js_compat::js_json!({"name":"TypeError","message":"nested"}),
        ),
        (AbortReason::DomException(dom), dom_record),
        (AbortReason::Value(JsValue::Null), JsValue::Null),
    ] {
        let error = NativeNodeError::new("Error", "outer")
            .with_property("before", JsValue::Number(1.0))
            .with_cause(cause.clone())
            .with_property("after", JsValue::Number(2.0));
        assert_eq!(error.cause(), Some(&cause));
        assert_eq!(
            error.value(),
            pi_js_compat::js_json!({"name":"Error","message":"outer","before":1,"cause":record,"after":2})
        );
        let replaced = error.with_property("cause", JsValue::Null);
        assert_eq!(replaced.cause(), Some(&AbortReason::Value(JsValue::Null)));
        assert_eq!(
            stringify_lossless(&replaced.value()),
            r#"{"name":"Error","message":"outer","before":1,"cause":null,"after":2}"#
        );
    }
}

#[test]
fn native_error_classes_apply_captured_or_dynamic_code_to_string() {
    let changed = JsValue::String("ERR_CHANGED".into());
    let coded = NativeNodeError::from_node_constructor(NativeErrorClass::TypeError, "ERR_ORIGINAL", "failure")
        .with_property("code", changed.clone());
    assert_eq!(coded.string_value(), "TypeError [ERR_ORIGINAL]: failure");
    assert_eq!(
        coded.value(),
        pi_js_compat::js_json!({"name":"TypeError","message":"failure","code":"ERR_CHANGED"})
    );
    let plain = NativeNodeError::new("TypeError", "failure").with_property("code", changed.clone());
    assert_eq!(plain.string_value(), "TypeError: failure");
    let system = NativeNodeError::from_constructor(NativeErrorClass::SystemError, "failure")
        .with_property("code", JsValue::String("ERR_ORIGINAL".into()));
    assert_eq!(system.string_value(), "SystemError [ERR_ORIGINAL]: failure");
    assert_eq!(
        system.with_property("code", changed).string_value(),
        "SystemError [ERR_CHANGED]: failure"
    );
}
