//! Bidirectional frozen proof for rebuilt-session prefixes and carried attachments.

use pi_js_compat::js_json::{self, JsString, JsValue};

use super::native_prefix;
use super::oracle_test_support::Oracle;

fn object<const N: usize>(entries: [(&str, JsValue); N]) -> JsValue {
    JsValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (JsString::from(key), value))
            .collect(),
    )
}

fn array(value: &str) -> JsValue {
    js_json::parse_lossless(value).unwrap()
}

fn placements_value(placements: &std::collections::HashMap<usize, Vec<JsValue>>) -> JsValue {
    let mut entries: Vec<_> = placements.iter().collect();
    entries.sort_by_key(|(index, _)| **index);
    JsValue::Array(
        entries
            .into_iter()
            .flat_map(|(index, attachments)| {
                attachments.iter().map(move |attachment| {
                    object([
                        ("afterIndex", JsValue::Number(*index as f64)),
                        ("attachment", attachment.clone()),
                    ])
                })
            })
            .collect(),
    )
}

fn assert_prefix_case(oracle: &mut Oracle, id: f64, records: JsValue, messages: JsValue) {
    let request = object([
        ("id", JsValue::Number(id)),
        ("op", JsValue::String("prefix".into())),
        ("records", records.clone()),
        ("messages", messages.clone()),
    ]);
    let source = oracle.request(&request);
    assert_eq!(source["ok"], JsValue::Bool(true), "{source:?}");
    let (native_records, covered) =
        native_prefix::native_prefix(records.as_array().unwrap(), messages.as_array().unwrap()).unwrap();
    assert_eq!(
        js_json::stringify_lossless(&JsValue::Array(native_records.clone())),
        js_json::stringify_lossless(&source["result"]["records"]),
        "prefix records for case {id}"
    );
    assert_eq!(JsValue::Number(covered as f64), source["result"]["covered"]);

    let kept_uuids = JsValue::Array(
        native_records
            .iter()
            .filter_map(|record| record.get("uuid").cloned())
            .collect(),
    );
    let attachment_request = object([
        ("id", JsValue::Number(id + 0.5)),
        ("op", JsValue::String("attachments".into())),
        ("records", records.clone()),
        ("messages", messages.clone()),
        ("keptUuids", kept_uuids),
        ("covered", JsValue::Number(covered as f64)),
    ]);
    let source = oracle.request(&attachment_request);
    let (native_placements, native_skipped) = native_prefix::tail_attachments(
        records.as_array().unwrap(),
        &native_records,
        messages.as_array().unwrap(),
        covered,
    )
    .unwrap();
    assert_eq!(
        js_json::stringify_lossless(&placements_value(&native_placements)),
        js_json::stringify_lossless(&source["result"]["attachments"]),
        "attachment placement for case {id}"
    );
    assert_eq!(
        js_json::stringify_lossless(&JsValue::Array(
            native_skipped.into_iter().map(JsValue::String).collect()
        )),
        js_json::stringify_lossless(&source["result"]["skipped"]),
        "attachment skips for case {id}"
    );
}

#[test]
fn claude_bridge_native_prefix_and_attachments_round_trip_with_frozen_typescript() {
    let mut oracle = Oracle::spawn(
        "claude-bridge-native-prefix-oracle.ts",
        "packages/coding-agent/extensions/claude-bridge/src",
    );
    assert_prefix_case(
        &mut oracle,
        1.0,
        array(
            r#"[
                {"type":"user","uuid":"u0","message":{"content":"Read @a.ts\nthen summarize"}},
                {"type":"assistant","uuid":"r0","message":{"id":"m0","content":[{"type":"text","text":"Done"}]}},
                {"type":"user","uuid":"u1","message":{"content":"Next task"}}
            ]"#,
        ),
        array(
            r#"[
                {"role":"user","content":"Read @a.ts"},
                {"role":"user","content":"then summarize"},
                {"role":"assistant","content":[{"type":"text","text":"Done"}]},
                {"role":"user","content":"Next task"}
            ]"#,
        ),
    );
    assert_prefix_case(
        &mut oracle,
        3.0,
        array(
            r#"[
                {"type":"user","uuid":"u0","message":{"content":"Go"}},
                {"type":"assistant","uuid":"r0","message":{"id":"m0","content":[{"type":"tool_use","id":"call-1","name":"mcp__custom-tools__read"}]}},
                {"type":"user","uuid":"t0","message":{"content":[{"type":"tool_result","tool_use_id":"call-1","content":"old result"}]}},
                {"type":"attachment","uuid":"q0","parentUuid":"t0","attachment":{"type":"queued_command","prompt":"Also @c.ts"}},
                {"type":"attachment","uuid":"a0","parentUuid":"q0","attachment":{"type":"file","filename":"c.ts","content":"C"}},
                {"type":"assistant","uuid":"r1","message":{"id":"m1","content":[{"type":"text","text":"Done"}]}},
                {"type":"user","uuid":"u1","message":{"content":"Then @d.ts"}},
                {"type":"attachment","uuid":"a1","parentUuid":"u1","attachment":{"type":"file","filename":"d.ts","content":"D"}}
            ]"#,
        ),
        array(
            r#"[
                {"role":"user","content":"Go"},
                {"role":"assistant","content":[{"type":"tool_use","id":"call-1","name":"mcp__custom-tools__read"}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"call-1","content":"new result"}]},
                {"role":"user","content":"Also @c.ts"},
                {"role":"assistant","content":[{"type":"text","text":"Done"}]},
                {"role":"user","content":"Then @d.ts"}
            ]"#,
        ),
    );
    assert_prefix_case(
        &mut oracle,
        5.0,
        array(
            r#"[
                {"type":"user","uuid":"u0","message":{"content":"Search"}},
                {"type":"assistant","uuid":"r0","message":{"id":"native-search","content":[{"type":"text","text":"Searching."},{"type":"tool_use","id":"s0","name":"WebSearch"}]}},
                {"type":"user","uuid":"t0","message":{"content":[{"type":"tool_result","tool_use_id":"s0","content":"native result"}]}},
                {"type":"assistant","uuid":"r1","message":{"id":"answer","content":[{"type":"text","text":"Done"}]}}
            ]"#,
        ),
        array(
            r#"[
                {"role":"user","content":"Search"},
                {"role":"assistant","content":[{"type":"text","text":"Searching."},{"type":"text","text":"Done"}]}
            ]"#,
        ),
    );

    assert_tail_attachment_rewrite(&mut oracle);
}

fn assert_tail_attachment_rewrite(oracle: &mut Oracle) {
    let records = array(
        r#"[
            {"type":"user","uuid":"u0","message":{"content":"First prompt"}},
            {"type":"attachment","uuid":"a0","parentUuid":"u0","attachment":{"type":"skill_listing","skills":[]}},
            {"type":"attachment","uuid":"a1","parentUuid":"a0","attachment":{"type":"file","filename":"foo.ts","content":"export const x = 1;"}},
            {"type":"assistant","uuid":"r0","message":{"id":"m0","content":[{"type":"text","text":"Done"}]}},
            {"type":"user","uuid":"u1","message":{"content":"Second prompt"}},
            {"type":"attachment","uuid":"a2","parentUuid":"u1","attachment":{"type":"edited_text_file","filename":"bar.ts"}},
            {"type":"attachment","uuid":"a3","parentUuid":"a2","attachment":{"type":"file","filename":"bar.ts","content":"export const y = 2;"}},
            {"type":"user","uuid":"u2","message":{"content":"Third prompt"}},
            {"type":"attachment","uuid":"a4","parentUuid":"u2","attachment":{"type":"file","filename":"missing.ts","content":"gone"}},
            {"type":"attachment","uuid":"orphan","parentUuid":null,"attachment":{"type":"file","filename":"orphan.ts","content":"ignored"}},
            {"type":"user","uuid":"tool-parent","message":{"content":[{"type":"tool_result","tool_use_id":"call-1","content":"ok"}]}},
            {"type":"attachment","uuid":"tool-file","parentUuid":"tool-parent","attachment":{"type":"file","filename":"tool-parent.ts","content":"ignored"}}
        ]"#,
    );
    let messages = array(
        r#"[
            {"role":"user","content":"First prompt"},
            {"role":"assistant","content":"Reply"},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"call-1","content":"ok"}]},
            {"role":"user","content":"Rewritten second prompt"}
        ]"#,
    );
    let request = object([
        ("id", JsValue::Number(7.0)),
        ("op", JsValue::String("attachments".into())),
        ("records", records.clone()),
        ("messages", messages.clone()),
        ("keptUuids", JsValue::Array(Vec::new())),
        ("covered", JsValue::Number(0.0)),
    ]);
    let source = oracle.request(&request);
    assert_eq!(source["ok"], JsValue::Bool(true), "{source:?}");
    let (placements, skipped) =
        native_prefix::tail_attachments(records.as_array().unwrap(), &[], messages.as_array().unwrap(), 0).unwrap();
    assert_eq!(
        js_json::stringify_lossless(&placements_value(&placements)),
        js_json::stringify_lossless(&source["result"]["attachments"])
    );
    assert_eq!(
        js_json::stringify_lossless(&JsValue::Array(skipped.into_iter().map(JsValue::String).collect())),
        js_json::stringify_lossless(&source["result"]["skipped"])
    );
}
