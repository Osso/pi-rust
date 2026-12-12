//! Best-effort grant cleanup while the session metadata still exists.
//! The pi server makes session grants on Linux only, so other platforms have none to revoke.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{install_server_grant_revoker, revoke_session_root_before_removal};

#[cfg(not(target_os = "linux"))]
pub fn revoke_session_root_before_removal(
    _db: &pi_js_compat::js_json::JsString,
    _path: &pi_js_compat::js_json::JsString,
) {
}
