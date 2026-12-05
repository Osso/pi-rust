// Run the existing serde-facing behavioral corpus against the shared implementation.
#[path = "../../pi-coding-agent/tests/js_json.rs"]
mod legacy;

use pi_js_compat::js_json::{JsObject, JsValueParts};
use std::collections::HashSet;

use pi_js_compat::js_json::{
    JsString, JsValue, parse, parse_lossless, stringify, stringify_array_lossless, stringify_lossless,
    stringify_object_lossless,
};
use serde_json::json;

#[test]
fn strings_keep_units_equality_hash_and_utf16_sort_order() {
    let high = JsString::from_utf16(vec![0xd800]);
    let low = JsString::from_utf16(vec![0xdfff]);
    let replacement = JsString::from("�");
    assert_eq!(high.units(), &[0xd800]);
    assert!(high.to_utf8().is_err());
    assert_eq!(high.to_utf8_lossy(), "�");
    assert_eq!(JsString::from("😀").to_utf8().unwrap(), "😀");
    assert_eq!(JsString::from_utf16(vec![0xd83d, 0xde00]), JsString::from("😀"));
    let keys: HashSet<_> = [high.clone(), low.clone(), replacement.clone(), high.clone()]
        .into_iter()
        .collect();
    assert_eq!(keys.len(), 3);
    let mut sorted = [
        replacement,
        JsString::from("\u{e000}"),
        low.clone(),
        high.clone(),
        JsString::from("😀"),
    ];
    sorted.sort();
    assert_eq!(
        sorted.map(|key| key.units().to_vec()),
        [
            vec![0xd800],
            vec![0xd83d, 0xde00],
            vec![0xdfff],
            vec![0xe000],
            vec![0xfffd]
        ]
    );
    let JsValueParts::Object(object) = parse_lossless(r#"{"\ud800":1,"\udfff":2,"�":3}"#).unwrap().into_parts()
    else {
        panic!("object required")
    };
    assert_eq!(object.get(&high), Some(&JsValue::Number(1.into())));
    assert_eq!(object.get(&low), Some(&JsValue::Number(2.into())));
}

#[test]
fn legacy_parse_replaces_before_collisions_and_preserves_original_slot() {
    let text = r#"{"\ud800":1,"b":0,"�":2,"\ud800":3,"nested":["\udfff"]}"#;
    let legacy = parse(text).unwrap();
    assert_eq!(legacy, json!({"�":3,"b":0,"nested":["�"]}));
    assert_eq!(stringify(&legacy), r#"{"�":3,"b":0,"nested":["�"]}"#);
    // Explicit conversion is intentionally a later UTF8 boundary, not legacy parse.
    assert_eq!(
        parse_lossless(text).unwrap().into_serde_lossy(),
        json!({"�":2,"b":0,"nested":["�"]})
    );
    let mixed = r#"{"a\ud800":"first","a�":"\ud800middle\udfff","tail":"\ud83d\ude00"}"#;
    assert_eq!(parse(mixed).unwrap(), json!({"a�":"�middle�", "tail":"😀"}));
    assert_eq!(
        stringify_lossless(&parse_lossless(mixed).unwrap()),
        r#"{"a\ud800":"first","a�":"\ud800middle\udfff","tail":"😀"}"#
    );
    let numbers = parse("[1e400,-0,9007199254740993,true,false,null]").unwrap();
    assert_eq!(stringify(&numbers), "[null,0,9007199254740992,true,false,null]");
}

#[test]
fn compact_object_serialization_preserves_utf16_and_orders_numeric_keys() {
    let object = JsObject::from([
        (
            JsString::from_utf16(vec![0xd800]),
            JsValue::Array(vec![JsValue::String(JsString::from_utf16(vec![0xdfff]))]),
        ),
        (JsString::from("10"), JsValue::Null),
        (JsString::from("2"), JsValue::String(JsString::from("😀"))),
    ]);
    let expected = r#"{"2":"😀","10":null,"\ud800":["\udfff"]}"#;

    assert_eq!(stringify_object_lossless(&object), expected);
}

#[test]
fn compact_array_serialization_preserves_utf16_and_slice_bounds() {
    let values = [
        JsValue::Bool(false),
        JsValue::Object(JsObject::from([(
            JsString::from("nested"),
            JsValue::Array(vec![JsValue::String(JsString::from("😀\n\"\\"))]),
        )])),
        JsValue::Array(vec![JsValue::String(JsString::from_utf16(vec![0xdfff]))]),
        JsValue::Bool(true),
    ];
    let empty = &values[..0];
    let slice = &values[1..3];

    assert_eq!(stringify_array_lossless(empty), "[]");
    assert_eq!(
        stringify_array_lossless(slice),
        r#"[{"nested":["😀\n\"\\"]},["\udfff"]]"#
    );
}

#[test]
fn serde_conversion_and_constructed_lone_units_use_shared_writer() {
    let serde = json!({"z":["😀",null,true,1.5],"0":"\u{0}"});
    let value = JsValue::from(&serde);
    assert_eq!(value.clone().into_serde_lossy(), serde);
    assert_eq!(stringify_lossless(&value), stringify(&serde));
    assert_eq!(
        stringify_lossless(&JsValue::String(JsString::from_utf16(vec![0xd800, 0x61, 0xdc00]))),
        r#""\ud800a\udc00""#
    );
}

#[test]
fn lossless_json_reports_utf16_positions_and_offending_units() {
    for (input, expected) in [
        (
            JsString::from_utf16(vec![0xd800]),
            JsString::from("Unexpected token '")
                + JsString::from_utf16(vec![0xd800])
                + "', \""
                + JsString::from_utf16(vec![0xd800])
                + "\" is not valid JSON",
        ),
        (
            JsString::from("😀"),
            JsString::from("Unexpected token '") + JsString::from_utf16(vec![0xd83d]) + "', \"😀\" is not valid JSON",
        ),
        (
            JsString::from("x12345678😀abcdefghijklmnop"),
            JsString::from("Unexpected token 'x', \"x12345678")
                + JsString::from_utf16(vec![0xd83d])
                + "\"... is not valid JSON",
        ),
        (
            JsString::from("{\r\n\"😀\": 1,\r\n\"x\" 2}"),
            JsString::from("Expected ':' after property name in JSON at position 17 (line 3 column 5)"),
        ),
    ] {
        let error = parse_lossless(&input).unwrap_err();
        assert_eq!(error.message(), &expected, "{input:?}");
        assert_eq!(error.into_message(), expected);
    }
}
