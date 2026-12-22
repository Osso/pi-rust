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
