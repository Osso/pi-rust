//! Identity of a session of this host. A managed project session has no row in the host control DB,
//! so it comes from the host's saved session list, never from the project's own DB: the project user
//! can write that one.

use pi_js_compat::js_json::{JsObject, JsString, JsValue, encode_node_utf8};

use crate::core::session_control_db::{SessionIdentity, read_authsudo_generation, read_session_identity};

pub(super) fn read_local_identity(
    db: &JsString,
    id: &JsString,
    host: &str,
) -> Result<Option<SessionIdentity>, JsString> {
    if let Some(identity) = read_session_identity(db, id).map_err(|error| error.message().clone())? {
        return Ok(Some(identity));
    }
    for (archived, state) in [(false, "active"), (true, "archived")] {
        let saved = super::server_session_admin::managed_session_summaries(archived)?;
        if let Some(record) = saved.iter().find(|record| text(record, "sessionId") == Some(id)) {
            return project_identity(db, record, host, state).map(Some);
        }
    }
    Ok(None)
}

fn project_identity(
    db: &JsString,
    record: &JsObject,
    host: &str,
    state: &'static str,
) -> Result<SessionIdentity, JsString> {
    let field = |key| text(record, key).map(encode_node_utf8).unwrap_or_default();
    let session_id = field("sessionId");
    let root_ref = format!("{host}/{session_id}");
    let name = field("name");
    Ok(SessionIdentity {
        label: if name.is_empty() { session_id.clone() } else { name },
        state,
        is_main: true,
        authsudo_generation: read_authsudo_generation(db, &root_ref).map_err(|error| error.message().clone())?,
        session_path: field("sessionPath"),
        session_id,
        root_ref,
    })
}

fn text<'a>(record: &'a JsObject, key: &str) -> Option<&'a JsString> {
    record.get(key).and_then(JsValue::as_string)
}
