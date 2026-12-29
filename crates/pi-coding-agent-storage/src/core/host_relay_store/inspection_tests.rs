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
