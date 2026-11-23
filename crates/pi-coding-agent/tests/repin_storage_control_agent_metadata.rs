use super::repin_storage_history as oracle;
use pi_coding_agent::core::multi_agent_store::AgentCurrentActivityOwner;
use pi_coding_agent::core::session_control_db::{
    update_multi_agent_agent_activity, update_multi_agent_agent_current_activity,
    update_multi_agent_agent_display_name, with_control_db,
};
use pi_js_compat::js_json::{JsString, JsValue};
use serde_json::json;

fn compare_metadata_update(clear: bool) {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    let mut agent = json!({"id":"child","parentId":"main","displayName":"Child","agentType":"worker","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true}});
    if clear {
        agent["lastActivity"] = json!({"description":"old activity"});
    }
    let activity = json!({"phase":"thinking","startedAt":now});
    let model = json!({"providerId":"fixture","modelId":"new"});
    let ownership = json!({"ownerSessionId":"supervisor","processIdentity":identity});
    let setup = |db: serde_json::Value| {
        if clear {
            json!({"op":"call","args":["bootstrapMultiAgentAgent",[db,"/main.jsonl","child",agent]]})
        } else {
            json!({"op":"call","args":["createMultiAgentChildWithRuntimeOwnership",[db,{"sessionPath":"/main.jsonl","agentId":"child","nowIso":now,"agent":agent,"processIdentity":identity,"owner":{"sessionId":"supervisor","agentId":null}}]]})
        }
    };
    let update = if clear {
        json!({"op":"clearAgentActivity","args":[source_db,"/main.jsonl","child",now]})
    } else {
        json!({"op":"call","args":["updateMultiAgentAgentCurrentActivity",[source_db,"/main.jsonl","child",activity,now,ownership,model]]})
    };
    let response=source.request(&json!({"id":1,"steps":[setup(json!(source_db)),setup(json!(native_db)),update,{"op":"fixtureSql","args":[source_db,"SELECT data FROM multi_agent_agents WHERE agent_id='child'"]}]}));
    assert_eq!(response["ok"], true, "{response}");
    let actual = if clear {
        update_multi_agent_agent_activity(&native_db, "/main.jsonl", &"child".into(), None, now)
    } else {
        update_multi_agent_agent_current_activity(
            &native_db,
            "/main.jsonl",
            &"child".into(),
            Some(&JsValue::from(activity)),
            now,
            &AgentCurrentActivityOwner {
                owner_session_id: "supervisor".into(),
                process_identity: identity,
            },
            Some(&JsValue::from(model)),
        )
    }
    .unwrap();
    assert_eq!(
        JsValue::from(json!(actual)),
        JsValue::from(response["output"][2]["value"].clone())
    );
    let stored = with_control_db(&native_db, |db| {
        Ok(db.query_row(
            "SELECT data FROM multi_agent_agents WHERE agent_id='child'",
            [],
            |row| row.get::<_, String>(0),
        )?)
    })
    .unwrap();
    assert_eq!(json!(stored), response["output"][3]["value"][0]["data"]);
}
#[test]
fn clearing_last_activity_removes_the_previous_value() {
    compare_metadata_update(true);
}
#[test]
fn combined_activity_and_model_updates_keep_frozen_field_order() {
    compare_metadata_update(false);
}

#[test]
fn display_name_update_preserves_the_existing_timestamp_and_matches_frozen_source() {
    let root = tempfile::tempdir().unwrap();
    let source_db = root.path().join("source.sqlite");
    let native_db = JsString::from(root.path().join("native.sqlite").to_str().unwrap());
    let mut source = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let now = "2025-01-02T03:04:05.000Z";
    let agent = json!({"id":"child","parentId":"main","displayName":"Before","agentType":"worker","lifecycle":"running","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true}});
    let setup = |db: serde_json::Value| json!({"op":"call","args":["bootstrapMultiAgentAgent",[db,"/main.jsonl","child",agent]]});
    let normalize_timestamp = |db: serde_json::Value| json!({"op":"fixtureSql","args":[db,"UPDATE multi_agent_agents SET data = json_set(data, '$.updatedAt', ?), updated_at = ? WHERE session_path = ? AND agent_id = ?",[now,now,"/main.jsonl","child"]]});
    let response = source.request(&json!({"id":1,"steps":[
        setup(json!(source_db)),
        setup(json!(native_db)),
        normalize_timestamp(json!(source_db)),
        normalize_timestamp(json!(native_db)),
        {"op":"call","args":["updateMultiAgentAgentDisplayName",[source_db,"/main.jsonl","child","After"]]},
        {"op":"fixtureSql","args":[source_db,"SELECT data, updated_at FROM multi_agent_agents WHERE agent_id='child'"]}
    ]}));
    assert_eq!(response["ok"], true, "{response}");

    let actual =
        update_multi_agent_agent_display_name(&native_db, "/main.jsonl", &"child".into(), &"After".into()).unwrap();
    assert_eq!(
        JsValue::from(json!(actual)),
        JsValue::from(response["output"][4]["value"].clone())
    );
    assert_eq!(
        response["output"][4]["value"]["updatedAt"], now,
        "the source omits updatedAt and preserves the stored value"
    );
    let stored = with_control_db(&native_db, |db| {
        Ok(db.query_row(
            "SELECT data, updated_at FROM multi_agent_agents WHERE agent_id='child'",
            [],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?)
    })
    .unwrap();
    assert_eq!(json!(stored.0), response["output"][5]["value"][0]["data"]);
    assert_eq!(stored.1, now);
    let cross_read = source.request(&json!({"id":2,"steps":[
        {"op":"call","args":["readMultiAgentAgent",[native_db,"/main.jsonl","child"]]}
    ]}));
    assert_eq!(cross_read["ok"], true, "{cross_read}");
    assert_eq!(cross_read["output"][0]["value"], response["output"][4]["value"]);
}
