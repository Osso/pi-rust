use pi_js_compat::js_json::{JsObject, JsString, JsValue, parse_lossless, stringify_lossless};

#[test]
fn utf16_helpers_and_node_write_boundary_preserve_distinct_authorities() {
    use pi_js_compat::js_json::encode_node_utf8;
    let high = JsString::from_utf16(vec![0xd800]);
    let low = JsString::from_utf16(vec![0xdfff]);
    let joined = JsString::join([&high, &low], "|");
    assert_eq!(joined.units(), &[0xd800, 0x7c, 0xdfff]);
    assert_eq!(encode_node_utf8(&joined), "�|�");
    assert_eq!(joined.units(), &[0xd800, 0x7c, 0xdfff]);
    let trimmed = JsString::join(
        [JsString::from("\u{feff} "), high.clone(), JsString::from("\u{2029}")],
        "",
    )
    .trim();
    assert_eq!(trimmed, high);
    assert!(joined.contains(&high));
    assert!(joined.starts_with(&high));
    assert!(joined.ends_with(&low));
    assert_eq!(joined.split('|').collect::<Vec<_>>(), vec![high, low]);
}

#[test]
fn node_utf8_len_counts_mixed_utf16_units() {
    use pi_js_compat::js_json::{encode_node_utf8, node_utf8_len};

    let units = [0x41, 0xe9, 0x20ac, 0xd83d, 0xde00, 0xd800, 0x42, 0xdfff];
    assert_eq!(node_utf8_len(&[]), 0);
    assert_eq!(node_utf8_len(&units), 17);
    assert_eq!(node_utf8_len(&units[3..5]), 4);
    assert_eq!(node_utf8_len(&units[5..6]), 3);
    assert_eq!(node_utf8_len(&units[7..]), 3);
    assert_eq!(
        node_utf8_len(&units),
        encode_node_utf8(&JsString::from_utf16(units.to_vec())).len()
    );
}

#[test]
fn node_utf8_tail_window_matches_the_last_bytes_of_the_full_encoding() {
    use pi_js_compat::js_json::{encode_node_utf8, encode_node_utf8_tail_window};

    let text = JsString::from_utf16(vec![
        0xd800, 0x41, 0xd83d, 0xde00, 0xe9, 0xdfff, 0x20ac, 0xd83d, 0xde00, 0x42,
    ]);
    let full = encode_node_utf8(&text);
    for budget in (0..=full.len()).chain([usize::MAX]) {
        let window = encode_node_utf8_tail_window(text.units(), budget);
        assert_eq!(
            &window.as_bytes()[window.len().saturating_sub(budget)..],
            &full.as_bytes()[full.len().saturating_sub(budget)..],
            "budget {budget}"
        );
    }
}

#[test]
fn object_fields_and_scalar_serde_value_inputs_are_exact() {
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Record {
        #[serde(
            serialize_with = "pi_js_compat::js_json::serialize_object",
            deserialize_with = "pi_js_compat::js_json::deserialize_object"
        )]
        args: JsObject,
    }
    let source = r#"{"args":{"2":[],"10":{},"ascii":1,"\ud800":"\udfff"}}"#;
    let record: Record = serde_json::from_str(r#"{"args":{"ascii":1,"10":{},"\ud800":"\udfff","2":[]}}"#).unwrap();
    assert_eq!(record.args.get("ascii"), Some(&JsValue::Number(1.0)));
    assert!(record.args.contains_key(&JsString::from_utf16(vec![0xd800])));
    assert_eq!(serde_json::to_string(&record).unwrap(), source);
    let value = serde_json::json!({"text":"😀"});
    let actual: JsValue = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(actual, JsValue::from(value));
}

#[test]
fn scalar_key_lookup_and_mutation_do_not_alias_a_lone_surrogate() {
    let mut value = parse_lossless(r#"{"\ud800":1,"�":2,"😀":3}"#).unwrap();
    assert!(value.get("missing").is_none());
    *value.get_mut("�").unwrap() = JsValue::Number(4.0);
    assert_eq!(value["😀"], JsValue::Number(3.0));
    assert_eq!(stringify_lossless(&value), r#"{"\ud800":1,"�":4,"😀":3}"#);
}

#[test]
fn lossless_json_macro_builds_nested_values_without_serde_value_projection() {
    let key = JsString::from_utf16(vec![0xd800]);
    let text = JsString::from_utf16(vec![0xdfff]);
    let value = pi_js_compat::js_json!({ (key): [text, {"null":null,"bool":true}], "number": 1.0 });
    assert_eq!(
        stringify_lossless(&value),
        r#"{"\ud800":["\udfff",{"null":null,"bool":true}],"number":1}"#
    );
}

#[test]
fn json_parse_accepts_native_utf16_source_without_replacement() {
    let high = JsString::from_utf16(vec![0xd800]);
    let source = JsString::join(
        [JsString::from("{\"name\":\""), high.clone(), JsString::from("\"}")],
        "",
    );
    let value = parse_lossless(&source).unwrap();
    assert_eq!(value.get("name"), Some(&JsValue::String(high)));
    assert_eq!(stringify_lossless(&value), r#"{"name":"\ud800"}"#);
}

#[test]
fn serde_preserves_utf16_strings_keys_and_nested_values() {
    let source = r#"{"\ud800":["\udfff",{"text":"a\ud800b","null":null}],"pair":"\ud83d\ude00"}"#;
    let expected = parse_lossless(source).unwrap();
    let actual: JsValue = serde_json::from_str(source).unwrap();
    assert_eq!(actual, expected);
    assert_eq!(serde_json::to_string(&actual).unwrap(), stringify_lossless(&expected));
    let decoded: JsValue = serde_json::from_str(&serde_json::to_string(&actual).unwrap()).unwrap();
    assert_eq!(decoded, expected);
}

#[test]
fn serde_string_does_not_replace_lone_surrogates() {
    let text: JsString = serde_json::from_str(r#""\ud800x\udfff""#).unwrap();
    assert_eq!(text.units(), &[0xd800, 0x78, 0xdfff]);
    assert_eq!(serde_json::to_string(&text).unwrap(), r#""\ud800x\udfff""#);
    assert!(text.to_utf8().is_err());

    let mixed = JsString::from_utf16(vec![0xd800, 0x22, 0x5c, 8, 12, 10, 13, 9, 0x1a, 0xd83d, 0xde00, 0xdfff]);
    let expected = r#""\ud800\"\\\b\f\n\r\t\u001a😀\udfff""#;
    assert_eq!(serde_json::to_vec(&mixed).unwrap(), expected.as_bytes());
    assert_eq!(serde_json::from_str::<JsString>(expected).unwrap(), mixed);
}

#[test]
fn serde_raw_fragments_work_inside_structs_and_preserve_null_presence() {
    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct ResultValue {
        text: JsString,
        #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
        details: Option<JsValue>,
    }
    fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<JsValue>, D::Error> {
        JsValue::deserialize(d).map(Some)
    }
    use serde::Deserialize;
    for source in [
        r#"{"text":"\ud800"}"#,
        r#"{"text":"\ud800","details":null}"#,
        r#"{"text":"\ud800","details":{"x":"\udfff"}}"#,
    ] {
        let result: ResultValue = serde_json::from_str(source).unwrap();
        assert_eq!(serde_json::to_string(&result).unwrap(), source);
    }
}

#[test]
fn deeply_nested_objects_write_in_js_order_and_drop_without_recursion() {
    let mut value = JsValue::Number(7.0);
    for _ in 0..20_000 {
        value = JsValue::object([
            ("10", JsValue::Bool(false)),
            ("next", value),
            ("2", JsValue::Null),
            ("after", JsValue::Bool(true)),
        ]);
    }
    assert_eq!(
        stringify_lossless(&value),
        r#"{"2":null,"10":false,"next":"#.repeat(20_000) + "7" + &r#","after":true}"#.repeat(20_000)
    );
    drop(value);
}
