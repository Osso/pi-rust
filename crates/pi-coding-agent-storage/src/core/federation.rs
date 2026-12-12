//! Addresses and settings shared by the federation daemon and mailbox tool.
use pi_coding_agent_base::utils::uncaught::throw_uncaught;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_js_compat::process_env;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederatedAddress {
    pub user: JsString,
    pub host: JsString,
}

pub fn parse_federated_address(value: &JsString) -> Result<Option<FederatedAddress>, JsString> {
    let Some(index) = value.units().iter().position(|unit| *unit == u16::from(b'@')) else {
        return Ok(None);
    };
    let user = value.slice(0, index);
    let host = value.slice(index + 1, value.len());
    if user.is_empty() || host.is_empty() || host.units().contains(&u16::from(b'@')) {
        return Err("Invalid federated address: expected user@host with nonempty user and host.".into());
    }
    Ok(Some(FederatedAddress { user, host }))
}

pub fn local_federation_user() -> JsString {
    if let Some(user) = process_env::get_native("PI_SERVER_USER").filter(|user| !user.is_empty()) {
        return user;
    }
    current_account_name()
}

#[cfg(unix)]
fn current_account_name() -> JsString {
    use nix::unistd::{Uid, User};
    match User::from_uid(Uid::current()) {
        Ok(Some(user)) => user.name.into(),
        Ok(None) => throw_uncaught("federation", "No passwd name for the current UID"),
        Err(error) => throw_uncaught(
            "federation",
            format!("Cannot read passwd name for the current UID: {error}"),
        ),
    }
}

/// Windows sets `USERNAME` to the logon account name for every user process.
#[cfg(windows)]
fn current_account_name() -> JsString {
    match process_env::get_native("USERNAME").filter(|user| !user.is_empty()) {
        Some(user) => user,
        None => throw_uncaught("federation", "USERNAME is not set for the current Windows account"),
    }
}

pub fn federated_identity(user: &JsString, host: &JsString) -> JsString {
    user.clone() + "@" + host
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederationSettings {
    pub allow: Vec<JsString>,
    pub dir: JsString,
}

/// `server_settings` is the value of `settings.server`, not the full settings object.
/// Pass `Null` when the server section is absent.
pub fn parse_federation_settings(server_settings: &JsValue) -> Result<Option<FederationSettings>, JsString> {
    if server_settings == &JsValue::Null {
        return Ok(None);
    }
    let server = server_settings
        .as_object()
        .ok_or_else(|| JsString::from("server must be an object"))?;
    let Some(federation) = server.get("federation") else {
        return Ok(None);
    };
    let federation = federation
        .as_object()
        .ok_or_else(|| JsString::from("server.federation must be an object"))?;
    let allow = match federation.get("allow") {
        Some(JsValue::Array(allow)) => allow.iter().map(parse_allow_address).collect::<Result<Vec<_>, _>>()?,
        _ => return Err("server.federation.allow must be an array of user@host strings".into()),
    };
    let dir = match federation.get("dir") {
        None => "/run/pi-federation".into(),
        Some(JsValue::String(dir)) => dir.clone(),
        _ => return Err("server.federation.dir must be a string".into()),
    };
    Ok(Some(FederationSettings { allow, dir }))
}

fn parse_allow_address(value: &JsValue) -> Result<JsString, JsString> {
    let invalid = || JsString::from("server.federation.allow must contain only user@host strings");
    let address = value.as_string().ok_or_else(invalid)?;
    parse_federated_address(address)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    Ok(address.clone())
}

/// Plain hosts stay unchanged. Qualified routes use the host portion on the hub link.
pub(crate) fn relay_destination_host(value: &JsString) -> Result<JsString, JsString> {
    Ok(parse_federated_address(value)?.map_or_else(|| value.clone(), |address| address.host))
}

/// Serialized mail data limit; the receiving link caps whole relay frames at 1 MiB.
pub const FEDERATION_MAX_MAIL_BYTES: usize = 512 * 1024;

/// Federation transports ordinary messages only.
pub fn is_federable_mail(data: &JsValue, message_id: &JsString) -> bool {
    let ordinary = data
        .get("kind")
        .and_then(JsValue::as_string)
        .is_some_and(|kind| kind == "message");
    let within_limit = pi_js_compat::js_json::stringify_lossless(data).len() <= FEDERATION_MAX_MAIL_BYTES;
    let has_body = data
        .get("body")
        .and_then(JsValue::as_string)
        .is_some_and(|body| !body.is_empty());
    let reserved = [
        "supervisor_inspect",
        "supervisor_request:",
        "supervisor_response:",
        "supervisor_cancel:",
        "user_question_answer:",
    ]
    .iter()
    .any(|prefix| message_id.starts_with(*prefix));
    ordinary && within_limit && has_body && !reserved && data.get("fromUser") != Some(&JsValue::Bool(true))
}
