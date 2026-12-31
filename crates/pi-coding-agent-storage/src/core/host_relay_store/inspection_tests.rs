use super::super::session_control_db::SupervisorReplyRoute;
use super::super::supervisor_mail::queue_session_inspection_request;
use super::*;

/// A daemon that hosts one managed project session, `managed`.
struct Daemon;

impl RelaySessions for Daemon {
    fn knows_session(&self, _: &JsString) -> Result<bool, ControlDbError> {
        Ok(true)
    }
    fn is_managed(&self, id: &JsString) -> Result<bool, ControlDbError> {
        Ok(*id == "managed")
    }
    fn wake_main(&self, _: &JsString) -> bool {
        false
    }
    fn can_wake_main(&self, _: &JsString) -> Result<bool, ControlDbError> {
        Ok(false)
    }
}

fn inspection_reply(target: &str) -> String {
    let directory = tempfile::tempdir().unwrap();
    let db = |name: &str| JsString::from(directory.path().join(name).to_str().unwrap());
    let (origin, host) = (db("origin.sqlite"), db("host.sqlite"));
    let route: SupervisorReplyRoute =
        js_json::from_value(&pi_js_compat::js_json!({"sessionId":"inspector","agentId":null,"requestId":"request-1"}))
            .unwrap();
    queue_session_inspection_request(&origin, &target.into(), &"host".into(), &route).unwrap();
    let request = next_relay_mailbox(&origin, &"host".into(), None).unwrap().unwrap();
    import_mailbox(
        &host,
        &"origin".into(),
        &request,
        &"host".into(),
        MailboxLinkKind::Host,
        Some(&Daemon),
    )
    .unwrap();
    let reply = next_relay_mailbox(&host, &"origin".into(), None).unwrap().unwrap();
    js_json::stringify_lossless(&reply.data)
}

#[test]
fn a_managed_session_is_not_described_from_the_host_record() {
    let managed = inspection_reply("managed");
    assert!(
        managed.contains("Cannot read managed project session managed"),
        "{managed}"
    );
    let ordinary = inspection_reply("ordinary");
    assert!(ordinary.contains("No session ordinary on host"), "{ordinary}");
}

/// The project main restarts, so the daemon cannot wake its inbox now.
#[test]
fn a_parent_request_waits_for_a_managed_main_that_is_not_running() {
    let directory = tempfile::tempdir().unwrap();
    let host = JsString::from(directory.path().join("host.sqlite").to_str().unwrap());
    let now = crate::utils::iso_time::now_iso_string();
    let request = RelayMailbox {
        seq: 1.into(),
        session_path: "remote-parent:remote-session".into(),
        message_id: "request_1".into(),
        data: pi_js_compat::js_json!({"id":"request_1","kind":"parent_request","status":"pending",
            "createdAt":now,"recipientHost":"host","recipientSessionId":"managed","recipientAgentId":null,
            "senderSessionId":"remote-session","senderAgentId":"agent_351",
            "fromAgentId":"agent_351","toAgentId":"main","body":"report ready"}),
    };
    let link = MailboxLinkKind::Host;
    import_mailbox(&host, &"origin".into(), &request, &"host".into(), link, Some(&Daemon)).unwrap();
    let notice = next_relay_mailbox(&host, &"origin".into(), None).unwrap().unwrap();
    let notice = js_json::stringify_lossless(&notice.data);
    assert!(notice.contains("stays queued"), "{notice}");
    let waiting = control::read_pending_relay_text(&host, &"managed".into()).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].message["body"], pi_js_compat::js_json!("report ready"));
}

/// Stores mail for host `far` that is one day old and opens the database again, which removes it.
fn expired_mail(sender_host: Option<&str>, kind: &str) -> (tempfile::TempDir, JsString) {
    let directory = tempfile::tempdir().unwrap();
    let path = JsString::from(directory.path().join("near.sqlite").to_str().unwrap());
    let mut data = pi_js_compat::js_json!({"id":"mail_1","kind":kind,"status":"pending",
        "createdAt":"2026-01-01T00:00:00.000Z","recipientHost":"far","recipientSessionId":"reader",
        "recipientAgentId":null,"senderSessionId":"writer","senderAgentId":null,
        "fromAgentId":"main","toAgentId":"main","body":"please answer"});
    if let Some(host) = sender_host {
        data["senderHost"] = JsValue::String(host.into());
    }
    control::with_control_db(&path, |db| {
        db.execute(
            "INSERT INTO multi_agent_mailbox_messages (session_path, message_id, data, updated_at)
             VALUES ('writer.jsonl', 'mail_1', ?, '2026-01-01T00:00:00.000Z')",
            [js_json::stringify_lossless(&data)],
        )?;
        Ok(())
    })
    .unwrap();
    // Twice: the second time must not add another notice or remove the first.
    for _ in 0..2 {
        drop(control::retain_control_db_connection(path.clone()).unwrap());
    }
    (directory, path)
}

fn stored_mail(path: &JsString) -> Vec<JsValue> {
    control::with_control_db(path, |db| {
        let rows = db
            .prepare("SELECT data FROM multi_agent_mailbox_messages")?
            .query_map([], |row| row.get::<_, JsString>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.iter().map(|raw| js_json::parse_lossless(raw).unwrap()).collect())
    })
    .unwrap()
}

#[test]
fn the_sender_is_told_once_when_mail_to_an_offline_host_expires() {
    let (_directory, path) = expired_mail(None, "message");
    let mail = stored_mail(&path);
    assert_eq!(mail.len(), 1);
    let body = mail[0]["body"].as_string().unwrap().to_utf8_lossy();
    assert!(body.contains("Not delivered (expired): host far"), "{body}");
    assert!(body.contains("session reader"), "{body}");
    assert_eq!(mail[0]["recipientSessionId"], pi_js_compat::js_json!("writer"));
    assert!(mail[0]["recipientHost"].is_null());
    // A managed main gets it too.
    assert_eq!(
        control::read_pending_relay_text(&path, &"writer".into()).unwrap().len(),
        1
    );
}

#[test]
fn a_hub_sends_the_expiry_notice_to_the_host_of_the_sender() {
    let (_directory, path) = expired_mail(Some("origin"), "message");
    let notice = next_relay_mailbox(&path, &"origin".into(), None).unwrap().unwrap();
    assert_eq!(notice.data["recipientSessionId"], pi_js_compat::js_json!("writer"));
    assert!(next_relay_mailbox(&path, &"far".into(), None).unwrap().is_none());
}

#[test]
fn an_expired_system_notice_gets_no_notice() {
    let (_directory, path) = expired_mail(None, "system");
    assert!(stored_mail(&path).is_empty());
}
