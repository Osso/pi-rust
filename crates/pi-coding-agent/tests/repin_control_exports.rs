use crate::shared_oracle as oracle;
use crate::shared_repin_fixture_process as fixture_process;
use pi_coding_agent::core::runtime_process::ProcessIdentity;
use pi_coding_agent::core::session_control_db::*;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue as Value;
use pi_js_compat::{js_json, js_json as json};
fn call(ts: &mut oracle::TsOracle, name: &str, args: Value) -> Value {
    let r = ts.request(&json!({"id":1,"steps":[{"op":"call","args":[name,args]}]}));
    assert_eq!(r["output"][0]["ok"], json!(true), "{r:?}");
    r["output"][0]["value"].clone()
}
fn metadata(path: &str, id: &str, count: i64, child: bool) -> Value {
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    json!({"sessionPath":path,"id":id,"cwd":"/fixture","createdAt":now,"modifiedAt":now,"messageCount":count,"firstMessage":"fixture","isSubagent":child})
}
#[test]
fn resume_and_empty_candidate_queries_match_real_source_for_both_init_orders() {
    for ts_first in [true, false] {
        let t = tempfile::tempdir().unwrap();
        let db = t
            .path()
            .join("control.sqlite")
            .to_str()
            .expect("utf-8 test path")
            .to_owned();
        let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
        let options = ResumeSessionMetadataOptions {
            archived: false,
            cwd: None,
            session_path_prefix: None,
        };
        let (source_empty, rust_empty) = if ts_first {
            let source_empty = call(&mut ts, "listResumeSessionMetadata", json!([db, options]));
            let rust_empty = js_json::to_value(&list_resume_session_metadata(&db, &options).unwrap()).unwrap();
            (source_empty, rust_empty)
        } else {
            let rust_empty = js_json::to_value(&list_resume_session_metadata(&db, &options).unwrap()).unwrap();
            let source_empty = call(&mut ts, "listResumeSessionMetadata", json!([db, options]));
            (source_empty, rust_empty)
        };
        assert_eq!(source_empty, json!([]));
        assert_eq!(rust_empty, source_empty);
        for (path, id, count, child) in [
            ("/fixture/%_literal/a", "a", 0, false),
            ("/fixture/other/b", "b", 1, false),
            ("/fixture/%_literal/child", "c", 0, true),
        ] {
            call(
                &mut ts,
                "writeSessionMetadata",
                json!([db, metadata(path, id, count, child)]),
            );
        }
        for archived in [false, true] {
            let options = ResumeSessionMetadataOptions {
                archived,
                cwd: Some("/fixture".into()),
                session_path_prefix: Some("/fixture/%_literal/".into()),
            };
            assert_eq!(
                js_json::to_value(&list_resume_session_metadata(&db, &options).unwrap()).unwrap(),
                call(&mut ts, "listResumeSessionMetadata", json!([db, options]))
            );
        }
        assert_eq!(
            js_json::to_value(&list_empty_main_session_candidates(&db).unwrap()).unwrap(),
            call(&mut ts, "listEmptyMainSessionCandidates", json!([db]))
        );
        call(&mut ts, "archiveSession", json!([db, "/fixture/%_literal/a"]));
        assert!(list_empty_main_session_candidates(&db).unwrap().is_empty());
    }
}
#[test]
fn restriction_claim_and_known_local_admission_share_peer_state() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    assert_eq!(
        call(&mut ts, "claimCodexRestrictionRecovery", json!([db, "peer"])),
        json!(true)
    );
    assert!(!claim_codex_restriction_recovery(&db, &JsString::from("peer")).unwrap());
    assert!(claim_codex_restriction_recovery(&db, &JsString::from("rust")).unwrap());
    assert_eq!(
        call(&mut ts, "claimCodexRestrictionRecovery", json!([db, "rust"])),
        json!(false)
    );
    assert!(!is_known_local_session(&db, "known").unwrap());
    call(
        &mut ts,
        "writeSessionMetadata",
        json!([db, metadata("/fixture/s", "known", 1, false)]),
    );
    assert!(is_known_local_session(&db, "known").unwrap());
    assert_eq!(call(&mut ts, "isKnownLocalSession", json!([db, "known"])), json!(true));
}
#[test]
fn live_agent_ids_track_owned_peer_process_lifetime() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let response = ts
        .request(&json!({"id":1,"steps":[{"op":"registerSelf","args":[db,{"sessionId":"s","agentId":"child"},null]}]}));
    assert_eq!(response["output"][0]["ok"], json!(true));
    assert_eq!(
        read_live_runtime_mailbox_session_agent_ids(&db, "s").unwrap(),
        vec![Some("child".into())]
    );
    let identity =
        js_json::from_value(&js_json::parse_lossless(response["output"][0]["value"].as_string().unwrap()).unwrap())
            .unwrap();
    drop(ts);
    fixture_process::wait_for_owned_fixture_exit(&identity);
    assert!(
        read_live_runtime_mailbox_session_agent_ids(&db, "s")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn runtime_mailbox_listener_reads_lists_and_retirement_match_frozen_both_ways() {
    let t = tempfile::tempdir().unwrap();
    let source_db = fixture_db_path(&t, "source.sqlite");
    let native_db = fixture_db_path(&t, "native.sqlite");
    let recipient = RuntimeMailboxAddress {
        session_id: "listener-session".into(),
        agent_id: None,
    };
    let session_path = JsString::from("/fixture/listener-session.jsonl");
    let pid = std::process::id();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    call(
        &mut ts,
        "registerRuntimeMailboxListener",
        json!([source_db.clone(), recipient.clone(), pid, session_path.clone()]),
    );
    let source_listener = call(
        &mut ts,
        "readRuntimeMailboxListener",
        json!([source_db.clone(), recipient.clone()]),
    );
    let rust_listener = read_runtime_mailbox_listener(&source_db, &recipient).unwrap().unwrap();
    assert_eq!(js_json::to_value(&rust_listener).unwrap(), source_listener);
    let source_list = call(&mut ts, "listRuntimeMailboxListeners", json!([source_db.clone()]));
    assert_eq!(
        js_json::to_value(&list_runtime_mailbox_listeners(&source_db).unwrap()).unwrap(),
        source_list
    );

    assert_eq!(
        call(
            &mut ts,
            "retireRuntimeMailboxListener",
            json!([source_db.clone(), recipient.clone(), pid + 1]),
        ),
        json!(false)
    );
    assert!(!retire_runtime_mailbox_listener(&source_db, &recipient, pid + 1).unwrap());
    assert_eq!(
        call(&mut ts, "listRuntimeMailboxListeners", json!([source_db.clone()]))[0]["pid"],
        json!(pid)
    );
    assert!(retire_runtime_mailbox_listener(&source_db, &recipient, pid).unwrap());
    assert!(
        call(
            &mut ts,
            "readRuntimeMailboxListener",
            json!([source_db.clone(), recipient.clone()])
        )
        .is_null()
    );
    assert!(
        call(&mut ts, "listRuntimeMailboxListeners", json!([source_db.clone()]))
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_retired_listener_health(&mut ts, &source_db, &recipient);

    register_runtime_mailbox_listener(
        &native_db,
        &recipient,
        pid,
        Some(&session_path),
        RuntimeMailboxRegistrationOptions::default(),
    )
    .unwrap();
    let rust_listener = read_runtime_mailbox_listener(&native_db, &recipient).unwrap().unwrap();
    let source_listener = call(
        &mut ts,
        "readRuntimeMailboxListener",
        json!([native_db.clone(), recipient.clone()]),
    );
    assert_eq!(js_json::to_value(&rust_listener).unwrap(), source_listener);
    let rust_list = list_runtime_mailbox_listeners(&native_db).unwrap();
    assert_eq!(
        js_json::to_value(&rust_list).unwrap(),
        call(&mut ts, "listRuntimeMailboxListeners", json!([native_db.clone()]))
    );

    assert_eq!(
        call(
            &mut ts,
            "retireRuntimeMailboxListener",
            json!([native_db.clone(), recipient.clone(), pid]),
        ),
        json!(true)
    );
    assert!(read_runtime_mailbox_listener(&native_db, &recipient).unwrap().is_none());
    assert!(list_runtime_mailbox_listeners(&native_db).unwrap().is_empty());
    assert_retired_listener_health(&mut ts, &native_db, &recipient);
}

fn assert_retired_listener_health(ts: &mut oracle::TsOracle, db: &str, recipient: &RuntimeMailboxAddress) {
    let source_health = call(ts, "readSessionHealth", json!([db, recipient.session_id.clone()]));
    let rust_health = read_session_health(db, &recipient.session_id).unwrap().unwrap();
    assert_eq!(source_health["checkStatus"], json!("dead"));
    assert_eq!(source_health["pid"], json!(null));
    assert_eq!(rust_health.pid, None);
    assert_eq!(
        rust_health.check_status,
        pi_coding_agent::core::session_health::SessionCheckStatus::Dead
    );
}
fn fixture_db_path(temp: &tempfile::TempDir, filename: &str) -> String {
    temp.path().join(filename).to_str().expect("utf-8 test path").to_owned()
}

#[test]
fn runtime_coordination_exports_use_the_exact_asserted_main_listener() {
    let temp = tempfile::tempdir().unwrap();
    let shared_db = fixture_db_path(&temp, "shared.sqlite");
    let source_unasserted_db = fixture_db_path(&temp, "source-unasserted.sqlite");
    let native_unasserted_db = fixture_db_path(&temp, "native-unasserted.sqlite");
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let source_runtime_id = call(&mut ts, "getRuntimeProcessInstanceId", json!([]))
        .as_string()
        .expect("source runtime identity")
        .to_utf8()
        .expect("source runtime identity is valid UTF-16");
    let source_identity: ProcessIdentity = serde_json::from_str(&source_runtime_id).unwrap();
    let native_runtime_id = get_runtime_process_instance_id().unwrap().to_owned();
    let native_pid = std::process::id();
    let source_main = RuntimeMailboxAddress {
        session_id: "source-main".into(),
        agent_id: None,
    };
    let native_main = RuntimeMailboxAddress {
        session_id: "native-main".into(),
        agent_id: None,
    };
    let source_path = JsString::from("/fixture/source-main.jsonl");
    let native_path = JsString::from("/fixture/native-main.jsonl");

    call(
        &mut ts,
        "registerRuntimeMailboxListener",
        json!([
            shared_db.clone(),
            source_main.clone(),
            source_identity.pid,
            source_path,
            {"runtimeInstanceId": source_runtime_id}
        ]),
    );
    call(
        &mut ts,
        "registerRuntimeMailboxListener",
        json!([shared_db.clone(), {"sessionId":"source-main","agentId":"child"}, source_identity.pid]),
    );
    register_runtime_mailbox_listener(
        &shared_db,
        &native_main,
        native_pid,
        Some(&native_path),
        RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(native_runtime_id),
            ..Default::default()
        },
    )
    .unwrap();
    let native_child = RuntimeMailboxAddress {
        session_id: native_main.session_id.clone(),
        agent_id: Some("child".into()),
    };
    register_runtime_mailbox_listener(
        &shared_db,
        &native_child,
        native_pid,
        None,
        RuntimeMailboxRegistrationOptions::default(),
    )
    .unwrap();

    assert_eq!(
        call(
            &mut ts,
            "resolveOwnMainRuntimeCoordinationRecipient",
            json!([shared_db.clone()]),
        ),
        json!({"agentId":null,"sessionId":"source-main"})
    );
    assert_eq!(
        resolve_own_main_runtime_coordination_recipient(&shared_db).unwrap(),
        Some(native_main.clone())
    );
    call(
        &mut ts,
        "assertMainSessionRuntimeAvailable",
        json!([shared_db.clone(), source_main.session_id.clone()]),
    );
    assert_main_session_runtime_available(&shared_db, &native_main.session_id).unwrap();
    assert_eq!(
        js_json::to_value(&list_runtime_mailbox_listeners(&shared_db).unwrap()).unwrap(),
        call(&mut ts, "listRuntimeMailboxListeners", json!([shared_db.clone()]))
    );

    assert_unasserted_listeners_are_unresolved(
        &mut ts,
        source_unasserted_db,
        native_unasserted_db,
        source_identity.pid,
        native_pid,
    );
}

fn assert_unasserted_listeners_are_unresolved(
    ts: &mut oracle::TsOracle,
    source_unasserted_db: String,
    native_unasserted_db: String,
    source_pid: u32,
    native_pid: u32,
) {
    call(
        ts,
        "assertMainSessionRuntimeAvailable",
        json!([source_unasserted_db.clone(), "source-unasserted"]),
    );
    assert_main_session_runtime_available(&native_unasserted_db, &JsString::from("native-unasserted")).unwrap();
    assert!(
        resolve_own_main_runtime_coordination_recipient(&source_unasserted_db)
            .unwrap()
            .is_none()
    );
    assert!(
        call(
            ts,
            "resolveOwnMainRuntimeCoordinationRecipient",
            json!([source_unasserted_db.clone()]),
        )
        .is_null()
    );
    call(
        ts,
        "registerRuntimeMailboxListener",
        json!([
            source_unasserted_db.clone(),
            {"sessionId":"source-unasserted","agentId":null},
            source_pid
        ]),
    );
    assert!(
        call(
            ts,
            "resolveOwnMainRuntimeCoordinationRecipient",
            json!([source_unasserted_db]),
        )
        .is_null()
    );

    let native_unasserted = RuntimeMailboxAddress {
        session_id: "native-unasserted".into(),
        agent_id: None,
    };
    register_runtime_mailbox_listener(
        &native_unasserted_db,
        &native_unasserted,
        native_pid,
        None,
        RuntimeMailboxRegistrationOptions::default(),
    )
    .unwrap();
    assert!(
        resolve_own_main_runtime_coordination_recipient(&native_unasserted_db)
            .unwrap()
            .is_none()
    );
    assert!(
        call(
            ts,
            "resolveOwnMainRuntimeCoordinationRecipient",
            json!([native_unasserted_db]),
        )
        .is_null()
    );
}

#[test]
fn session_root_index_markers_cross_read_between_frozen_and_native() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let source_root = JsString::from("/fixture/source-root");
    let native_root = JsString::from("/fixture/native-root");
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");

    assert!(!is_session_root_indexed(&db, &source_root).unwrap());
    assert_eq!(
        call(
            &mut ts,
            "isSessionRootIndexed",
            json!([db.clone(), source_root.clone()])
        ),
        json!(false)
    );
    call(
        &mut ts,
        "markSessionRootIndexed",
        json!([db.clone(), source_root.clone()]),
    );
    assert!(is_session_root_indexed(&db, &source_root).unwrap());

    mark_session_root_indexed(&db, &native_root).unwrap();
    assert_eq!(
        call(&mut ts, "isSessionRootIndexed", json!([db.clone(), native_root])),
        json!(true)
    );
}

#[test]
fn transaction_enqueue_rolls_back_collision_and_publishes_only_committed_rows() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    call(&mut ts, "listRuntimeMailboxMessages", json!([db]));
    let value = json!({"recipient":{"sessionId":"to","agentId":null},"sender":{"sessionId":"from","agentId":null},"kind":"message","storeRef":{"sessionPath":"/fixture/s","messageId":"m"},"message":{"id":"m","fromAgentId":"main","toAgentId":"main","kind":"message","status":"pending","body":"original"}});
    let input: EnqueueStoredRuntimeMailboxMessageInput = js_json::from_value(&value.clone()).unwrap();
    let mut collision = value;
    collision["message"]["body"] = json!("collision");
    let collision: EnqueueStoredRuntimeMailboxMessageInput = js_json::from_value(&collision).unwrap();
    assert!(
        with_control_db(&JsString::from(&db), |db| with_immediate_transaction(db, |db| {
            enqueue_stored_runtime_mailbox_message_in_transaction(db, &input)?;
            enqueue_stored_runtime_mailbox_message_in_transaction(db, &collision)
        }))
        .is_err()
    );
    assert!(
        call(&mut ts, "listRuntimeMailboxMessages", json!([db]))
            .as_array()
            .unwrap()
            .is_empty()
    );
    let id = with_control_db(&JsString::from(&db), |db| {
        with_immediate_transaction(db, |db| {
            enqueue_stored_runtime_mailbox_message_in_transaction(db, &input)
        })
    })
    .unwrap();
    assert_eq!(
        call(&mut ts, "readRuntimeMailboxMessage", json!([db, id]))["body"],
        json!("original")
    );
    notify_runtime_mailbox_recipient(&db, &input.recipient).unwrap();
}

#[test]
fn legacy_live_identity_without_incarnation_is_not_superseded_by_current_nonce() {
    let t = tempfile::tempdir().unwrap();
    let db = t
        .path()
        .join("control.sqlite")
        .to_str()
        .expect("utf-8 test path")
        .to_owned();
    let identity = pi_coding_agent::core::runtime_process::read_process_identity(std::process::id()).unwrap();
    register_runtime_mailbox_listener(
        &db,
        &RuntimeMailboxAddress {
            session_id: "legacy".into(),
            agent_id: None,
        },
        std::process::id(),
        None,
        RuntimeMailboxRegistrationOptions {
            runtime_instance_id: Some(serde_json::to_string(&identity).unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let peer = call(&mut ts, "readLiveRuntimeMailboxSessionAgentIds", json!([db, "legacy"]));
    assert_eq!(peer, json!([null]));
    assert_eq!(
        js_json::to_value(&read_live_runtime_mailbox_session_agent_ids(&db, "legacy").unwrap()).unwrap(),
        peer
    );
}

#[test]
fn exact_session_queries_match_current_source_both_ways() {
    let temp = tempfile::tempdir().unwrap();
    let mut ts = oracle::TsOracle::spawn("control-db-oracle.mts", "packages/coding-agent/src");
    let pid = std::process::id();
    for source_writes in [true, false] {
        let db = fixture_db_path(
            &temp,
            if source_writes {
                "source.sqlite"
            } else {
                "native.sqlite"
            },
        );
        for (path, id, child, archived) in [
            ("/a", "target", false, false),
            ("/z", "target", true, false),
            ("/archived", "target", false, true),
            ("/prefix", "target-extra", false, false),
            ("/name", "other", false, false),
        ] {
            let mut row = metadata(path, id, 1, child);
            row["name"] = json!("target");
            row["modifiedAt"] = json!(if child {
                "2026-01-01T00:10:00.000Z"
            } else {
                "2026-01-01T00:00:00.000Z"
            });
            row["createdAt"] = json!("2026-01-01T00:00:00.000Z");
            if archived {
                row["archivedAt"] = json!("2026-01-01T00:11:00.000Z");
            }
            if source_writes {
                call(&mut ts, "writeSessionMetadata", json!([db, row]));
            } else {
                let metadata: WritableSessionMetadata = js_json::from_value(&row).unwrap();
                write_session_metadata(&db, &metadata).unwrap();
            }
        }
        for id in ["target", "tar", "missing"] {
            let rows = list_active_session_metadata_by_id(&db.clone().into(), &id.into()).unwrap();
            assert_eq!(
                js_json::to_value(&rows).unwrap(),
                call(&mut ts, "listActiveSessionMetadataById", json!([db, id]))
            );
            assert_eq!(rows.len(), if id == "target" { 2 } else { 0 });
        }
        for (session_id, agent_id, listener_pid) in [
            ("target", None, pid),
            ("child", Some("agent"), pid),
            ("unrelated", None, pid + 1),
        ] {
            let recipient = RuntimeMailboxAddress {
                session_id: session_id.into(),
                agent_id: agent_id.map(JsString::from),
            };
            if source_writes {
                call(
                    &mut ts,
                    "registerRuntimeMailboxListener",
                    json!([db, recipient, listener_pid, null]),
                );
            } else {
                register_runtime_mailbox_listener(&db, &recipient, listener_pid, None, Default::default()).unwrap();
            }
        }
        // A historical same-PID listener from before registration retired duplicates.
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute("INSERT INTO runtime_mailbox_listeners (recipient_session_id, recipient_agent_id_key, pid, updated_at) VALUES ('older', '', ?, '2025-12-31T23:59:00.000Z')", [pid]).unwrap();
        for id in ["target", "older", "child", "missing", "unrelated"] {
            let rows = list_runtime_mailbox_listeners_for_main_session(&db.clone().into(), &id.into()).unwrap();
            assert_eq!(
                js_json::to_value(&rows).unwrap(),
                call(&mut ts, "listRuntimeMailboxListeners", json!([db, id]))
            );
            let expected = match id {
                "target" | "older" => 2,
                "unrelated" => 1,
                _ => 0,
            };
            assert_eq!(rows.len(), expected);
        }
    }
}
