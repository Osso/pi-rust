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

#[cfg(target_os = "linux")]
fn peak_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    peak.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[cfg(target_os = "linux")]
fn isolated_peak_probe(operations: &[&str]) -> Option<String> {
    const PROBE: &str = "PI_WIDE_JSON_PROBE";
    if let Ok(operation) = std::env::var(PROBE) {
        return Some(operation);
    }
    let mut failures = Vec::new();
    for operation in operations {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(PROBE, operation)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&child.stderr);
        eprint!("{stderr}");
        if !child.status.success() || !stderr.contains(" peak:") {
            failures.push(operation);
        }
    }
    assert!(failures.is_empty(), "failed probes: {failures:?}");
    None
}

#[cfg(target_os = "linux")]
#[test]
fn wide_object_limits_peak_memory_during_compact_and_pretty_output() {
    use pi_js_compat::js_json::stringify_lossless_pretty;
    use std::fmt::Write;

    let Some(operation) = isolated_peak_probe(&["compact", "pretty"]) else {
        return;
    };
    const COUNT: usize = 131_072;
    let mut fields = JsObject::with_capacity(COUNT + 2);
    for i in 0..COUNT {
        fields.insert(format!("k{i}").into(), JsValue::Number(7.0));
    }
    fields.insert("10".into(), JsValue::Bool(false));
    fields.insert("2".into(), JsValue::Null);
    let value = JsValue::Object(fields);
    let before = peak_kib();
    let (output, newline, pad, space) = match operation.as_str() {
        "compact" => (stringify_lossless(&value), "", "", ""),
        "pretty" => (stringify_lossless_pretty(&value), "\n", "  ", " "),
        _ => panic!("unknown probe"),
    };
    let growth = peak_kib().saturating_sub(before);
    eprintln!("{operation} object peak: +{growth} KiB");
    let gap = format!("{newline}{pad}");
    let mut expected = format!(r#"{{{gap}"2":{space}null,{gap}"10":{space}false"#);
    for i in 0..COUNT {
        write!(expected, r#",{gap}"k{i}":{space}7"#).unwrap();
    }
    write!(expected, "{newline}}}").unwrap();
    assert!(output == expected, "{operation} output differs");
    assert!(growth < 8 * 1024, "{operation} exceeded 8 MiB");
}

#[cfg(target_os = "linux")]
#[test]
fn wide_nested_array_limits_peak_memory_when_written_and_dropped() {
    let Some(operation) = isolated_peak_probe(&["write", "drop"]) else {
        return;
    };
    const COUNT: usize = 262_144;
    let array = JsValue::Array(vec![JsValue::Number(7.0); COUNT]);
    let value = JsValue::object([("values", array)]);
    let before = peak_kib();
    let output = match operation.as_str() {
        "write" => stringify_lossless(&value),
        "drop" => {
            drop(value);
            String::new()
        }
        _ => panic!("unknown probe"),
    };
    let growth = peak_kib().saturating_sub(before);
    eprintln!("{operation} array peak: +{growth} KiB");
    if operation == "write" {
        assert_eq!(output, format!(r#"{{"values":[{}7]}}"#, "7,".repeat(COUNT - 1)));
    }
    assert!(growth < 4096, "{operation} exceeded 4 MiB");
}

#[test]
fn deeply_nested_arrays_write_and_drop_without_recursion() {
    let mut value = JsValue::Number(7.0);
    for _ in 0..20_000 {
        value = JsValue::Array(vec![JsValue::Null, value]);
    }
    assert_eq!(
        stringify_lossless(&value),
        "[null,".repeat(20_000) + "7" + &"]".repeat(20_000)
    );
    drop(value);
}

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
