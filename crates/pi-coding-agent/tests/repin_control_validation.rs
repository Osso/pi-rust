use crate::shared_oracle as oracle;
use pi_coding_agent::core::session_control_db::*;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue as Value;
fn node(id: &str) -> Value {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    json!({"id":id,"displayName":id,"agentType":"worker","lifecycle":"completed","revision":1,"createdAt":now,"updatedAt":now,"cwd":"/fixture","permission":{"policy":"on-request","narrowed":true}})
}
#[test]
fn bootstrap_rejects_nonboolean_notification_policy_before_writing() {
    let t = tempfile::tempdir().unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    for (index, value) in [Value::Null, json!("true"), json!(1), json!([]), json!({})]
        .into_iter()
        .enumerate()
    {
        let db = t
            .path()
            .join(format!("case{index}.sqlite"))
            .to_str()
            .expect("utf-8 test path")
            .to_owned();
        let mut data = node("bad");
        data["suppressTerminalNotification"] = value;
        let peer = ts.request(
            &json!({"id":1,"steps":[{"op":"call","args":["bootstrapMultiAgentAgent",[db,"/fixture/s","bad",data]]}]}),
        );
        assert_eq!(peer["output"][0]["ok"], json!(false), "{peer:?}");
        let native = bootstrap_multi_agent_agent(&db, "/fixture/s", &JsString::from("bad"), &data);
        assert!(native.is_err(), "Rust accepted source-rejected policy: {data:?}");
        assert_eq!(
            native.unwrap_err().message(),
            peer["output"][0]["error"]["message"].as_string().unwrap()
        );
        assert!(!std::path::Path::new(&db).exists(), "validation must precede DB setup");
    }
}
#[test]
fn second_file_ref_validates_path_before_label_without_creating_db() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("control.sqlite");
    let db = db_path.to_str().expect("UTF-8 test path");
    let session = "/fixture/s";
    let id = "bad-ref";
    let agent_id = JsString::from(id);
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    for (path, reason) in [
        ("relative.log", "path must be absolute"),
        ("/fixture/second.log", "label must be a string"),
    ] {
        let refs = json!([
            {"path":"/fixture/first.log","label":"First"},
            {"path":path,"label":42}
        ]);
        let mailbox = json!({"id":id,"body":"See attached logs","fileRefs":refs});
        let mut agent = node(id);
        agent["result"] = json!({"summary":"See attached logs","fileRefs":refs});

        let mut assert_rejected = |method: &str, context: &str, data: &Value, native: Result<(), ControlDbError>| {
            let expected = JsString::from(format!("Invalid file reference at {context}[1]: {reason}"));
            assert_eq!(native.unwrap_err().message(), &expected, "native {method}");
            assert!(!db_path.try_exists().unwrap(), "native {method} created a DB");

            let step = json!({"op":"call","args":[method,[db,session,id,data]]});
            let peer = ts.request(&json!({"id":1,"steps":[step]}));
            let output = &peer["output"][0];
            assert_eq!(output["ok"], json!(false), "pinned {method}: {peer:?}");
            assert_eq!(output["error"]["message"], json!(expected), "pinned {method}");
            assert!(!db_path.try_exists().unwrap(), "pinned {method} created a DB");
        };
        assert_rejected(
            "upsertMultiAgentMailboxMessage",
            &format!("multi_agent_mailbox_messages:{session}#{id}"),
            &mailbox,
            upsert_multi_agent_mailbox_message(db, session, id, &mailbox),
        );
        assert_rejected(
            "bootstrapMultiAgentAgent",
            &format!("multi_agent_agents:{session}#{id}.result"),
            &agent,
            bootstrap_multi_agent_agent(db, session, &agent_id, &agent),
        );
    }
}

#[test]
fn persisted_nonboolean_policy_is_not_hidden_by_typed_input_exclusions() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let response=ts.request(&json!({"id":1,"steps":[{"op":"call","args":["bootstrapMultiAgentAgent",[db,"/fixture/s","bad",node("bad")]]},{"op":"fixtureSql","args":[db,"UPDATE multi_agent_agents SET data=json_set(data,'$.suppressTerminalNotification',42) RETURNING agent_id",[]]},{"op":"call","args":["readMultiAgentState",[db,"/fixture/s"]]}]}));
    assert_eq!(response["output"][0]["ok"], json!(true));
    assert_eq!(response["output"][2]["ok"], json!(false));
    let native = read_multi_agent_state(&db, "/fixture/s");
    assert!(
        native.is_err(),
        "stored invalid policy must be rejected at restore boundary"
    );
    assert_eq!(
        native.unwrap_err().message(),
        response["output"][2]["error"]["message"].as_string().unwrap()
    );
}
