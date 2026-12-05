use pi_ai::types::ImageContent;
use pi_js_compat::js_json::{self, JsValue};

const IMAGE: &str = r#"{"before":{"\ud800":["\udfff",null]},"type":"image","middle":17,"data":"AA==","mimeType":"image/png","after":[{"nested":"\ud800"}]}"#;

#[test]
fn image_unknown_native_infinity_survives_before_json_output() {
    let mut native = js_json::parse_lossless(IMAGE).unwrap();
    let JsValue::Object(ref mut fields) = native else {
        unreachable!()
    };
    fields.insert("middle".into(), JsValue::Number(f64::INFINITY));
    let image: ImageContent = js_json::from_value(&native).unwrap();
    // to_value is a JSON boundary, not a native-value serializer (js_json.rs:591-593).
    // Inspect the actual stored authority before JSON converts nonfinite numbers.
    assert_eq!(
        image.properties.extra().get("middle"),
        Some(&JsValue::Number(f64::INFINITY))
    );
    assert_eq!(image.properties.extra().get("before"), native.get("before"));
    assert_eq!(image.properties.extra().get("after"), native.get("after"));
    for known in ["type", "data", "mimeType"] {
        assert!(!image.properties.extra().contains_key(known));
    }
    let mut cloned = image.clone();
    cloned.data = "BB==".into();
    assert_eq!(cloned.properties.extra(), image.properties.extra());
    let json = serde_json::to_string(&cloned).unwrap();
    assert_eq!(js_json::parse_lossless(&json).unwrap()["middle"], JsValue::Null);
}

#[test]
fn image_mutation_serializes_current_known_fields_in_original_order() {
    let mut image: ImageContent = serde_json::from_str(IMAGE).unwrap();
    image.data = "BB==".into();
    image.mime_type = "image/webp".into();
    assert_eq!(
        serde_json::to_string(&image).unwrap(),
        r#"{"before":{"\ud800":["\udfff",null]},"type":"image","middle":17,"data":"BB==","mimeType":"image/webp","after":[{"nested":"\ud800"}]}"#
    );
}
