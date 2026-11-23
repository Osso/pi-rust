use crate::shared_oracle as oracle;
use pi_coding_agent::core::runtime_mailbox_transcript::{is_mailbox_store_ref_accepted, mailbox_store_refs_equal};
use pi_coding_agent::core::session_control_db::RuntimeMailboxStoreRef;
use pi_coding_agent::core::session_manager::SessionManager;
use pi_js_compat::js_json::{self, JsValue, parse_lossless};
use serde_json::{Value, json};

fn source_value(ts: &mut oracle::TsOracle, op: &str, args: Value) -> Value {
    let response = ts.request(&json!({"id":1,"steps":[{"op":op,"args":args}]}));
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(response["output"][0]["ok"], true, "{response}");
    response["output"][0]["value"].clone()
}

#[test]
fn loaded_message_and_custom_entries_match_current_source_acceptance_check() {
    let root = tempfile::tempdir().unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let refs = json!([
        {"sessionPath":"/mail/canonical.jsonl","messageId":"mail-1"},
        {"sessionPath":"/mail/canonical.jsonl","messageId":"mail-2"}
    ]);

    for (index, custom_only) in [false, true].into_iter().enumerate() {
        let directory = root.path().join(format!("case-{index}"));
        let wire = serde_json::to_string(&json!({"mailboxStoreRefs":refs})).unwrap();
        let path = source_value(&mut ts, "createReceipt", json!([directory, wire, custom_only]));
        let path = path.as_str().unwrap();
        let session = SessionManager::open(&path.into(), None, None).unwrap();
        let entries = session.get_entries();
        for (reference, expected) in [
            (refs[0].clone(), true),
            (refs[1].clone(), true),
            (json!({"sessionPath":"/mail/other.jsonl","messageId":"mail-1"}), false),
        ] {
            let peer = source_value(&mut ts, "acceptedRef", json!([path, reference]));
            let target: RuntimeMailboxStoreRef =
                js_json::from_value(&JsValue::from(&reference)).expect("typed mailbox ref");
            let actual = is_mailbox_store_ref_accepted(&entries, &target).unwrap();
            assert_eq!(peer, json!(expected));
            assert_eq!(actual, expected, "custom_only={custom_only}, ref={target:?}");
        }
    }

    let missing_directory = root.path().join("missing-refs");
    let missing_path = source_value(&mut ts, "createReceipt", json!([missing_directory, "{}", false]));
    let missing_path = missing_path.as_str().unwrap();
    let missing_session = SessionManager::open(&missing_path.into(), None, None).unwrap();
    let missing_entries = missing_session.get_entries();
    let missing_peer = source_value(&mut ts, "acceptedRef", json!([missing_path, refs[0]]));
    let target: RuntimeMailboxStoreRef = js_json::from_value(&JsValue::from(&refs[0])).unwrap();
    assert_eq!(missing_peer, json!(false));
    assert!(!is_mailbox_store_ref_accepted(&missing_entries, &target).unwrap());

    let null_directory = root.path().join("null-refs");
    let null_path = source_value(
        &mut ts,
        "createReceipt",
        json!([null_directory, r#"{"mailboxStoreRefs":null}"#, true]),
    );
    let null_path = null_path.as_str().unwrap();
    let null_session = SessionManager::open(&null_path.into(), None, None).unwrap();
    let null_entries = null_session.get_entries();
    let null_peer = source_value(&mut ts, "acceptedRef", json!([null_path, refs[0]]));
    assert_eq!(null_peer, json!(false));
    assert!(!is_mailbox_store_ref_accepted(&null_entries, &target).unwrap());

    let inactive_directory = root.path().join("inactive-receipt");
    let wire = serde_json::to_string(&json!({"mailboxStoreRefs":[refs[0].clone()]})).unwrap();
    let inactive_path = source_value(&mut ts, "createReceipt", json!([inactive_directory, wire, false, true]));
    let inactive_path = inactive_path.as_str().unwrap();
    let inactive_session = SessionManager::open(&inactive_path.into(), None, None).unwrap();
    let inactive_entries = inactive_session.get_entries();
    let inactive_peer = source_value(&mut ts, "acceptedRef", json!([inactive_path, refs[0]]));
    assert_eq!(inactive_peer, json!(true));
    assert!(is_mailbox_store_ref_accepted(&inactive_entries, &target).unwrap());
}

#[test]
fn raw_ref_equality_uses_js_property_access_strict_equality_and_utf16() {
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let cases = [
        ("{}", "{}"),
        ("null", "{}"),
        ("{\"sessionPath\":\"x\"}", "null"),
        ("7", "false"),
        (
            r#"{"sessionPath":"\ud800","messageId":"\udfff"}"#,
            r#"{"sessionPath":"\ud800","messageId":"\udfff"}"#,
        ),
        (
            r#"{"sessionPath":"\ud800","messageId":"a"}"#,
            r#"{"sessionPath":"�","messageId":"a"}"#,
        ),
        (
            r#"{"sessionPath":{},"messageId":0}"#,
            r#"{"sessionPath":{},"messageId":0}"#,
        ),
    ];
    for (left, right) in cases {
        let response = ts.request(&json!({"id":1,"steps":[{"op":"refsEqualWire","args":[left,right]}]}));
        let expected = &response["output"][0];
        let actual = mailbox_store_refs_equal(&parse_lossless(left).unwrap(), &parse_lossless(right).unwrap());
        if expected["ok"] == true {
            assert_eq!(
                actual.unwrap(),
                expected["value"].as_bool().unwrap(),
                "{left} / {right}"
            );
        } else {
            assert_eq!(
                actual.unwrap_err().message(),
                expected["error"]["message"].as_str().unwrap()
            );
        }
    }
}
