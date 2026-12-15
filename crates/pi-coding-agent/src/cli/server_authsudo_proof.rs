//! Optional desktop signer for authsudo. The daemon UUID scopes replay state to this process.
//!
//! Only Linux servers run authsudo approvals; other servers validate the key and advertise it.
#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex};

#[cfg(target_os = "linux")]
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::{Engine, engine::general_purpose::STANDARD};
#[cfg(target_os = "linux")]
use pi_coding_agent_base::server_wire::server_host_id;
use pi_js_compat::js_json::{JsString, JsValue};
#[cfg(target_os = "linux")]
use serde_json::json;

#[cfg(target_os = "linux")]
use super::server_command::CommandContext;

#[cfg(target_os = "linux")]
const WINDOW_MS: u64 = 60_000;

#[derive(Clone)]
pub struct AuthsudoProof {
    #[cfg(target_os = "linux")]
    key: [u8; 32],
    #[cfg(target_os = "linux")]
    seen: Arc<Mutex<HashMap<[u8; 16], u64>>>,
}

#[cfg(target_os = "linux")]
pub(super) struct Intent<'a> {
    pub action: &'a str,
    pub session: &'a str,
    pub question: &'a str,
    pub decision: &'a str,
}

impl AuthsudoProof {
    pub(super) fn read(value: Option<&JsValue>) -> Result<Option<Self>, JsString> {
        let Some(value) = value else { return Ok(None) };
        let key: [u8; 32] = value
            .as_string()
            .and_then(|s| s.to_utf8().ok())
            .and_then(|s| STANDARD.decode(s).ok())
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| JsString::from("server.authsudoPublicKey must be a base64 Ed25519 public key"))?;
        #[cfg(not(target_os = "linux"))]
        let _ = key;
        Ok(Some(Self {
            #[cfg(target_os = "linux")]
            key,
            #[cfg(target_os = "linux")]
            seen: Arc::default(),
        }))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn accepts(&self, context: &CommandContext<'_>, intent: Intent<'_>) -> bool {
        let now = pi_js_compat::date::js_now_millis() as u64;
        let Some((nonce, expires)) = self.verify(context, intent, now) else {
            return false;
        };
        let mut seen = self.seen.lock().expect("authsudo nonce lock");
        seen.retain(|_, expiry| *expiry >= now);
        if seen.len() >= 4096 || seen.contains_key(&nonce) {
            return false;
        }
        seen.insert(nonce, expires);
        true
    }

    #[cfg(target_os = "linux")]
    fn verify(&self, context: &CommandContext<'_>, intent: Intent<'_>, now: u64) -> Option<([u8; 16], u64)> {
        let frame = context.frame;
        let proof = frame.get("authsudoProof")?.as_object()?;
        let issued = proof.get("issuedAtMs")?.as_u64()?;
        if now.abs_diff(issued) > WINDOW_MS {
            return None;
        }
        let nonce = proof.get("nonce")?.as_string()?.to_utf8().ok()?;
        let bytes = STANDARD.decode(&nonce).ok()?.try_into().ok()?;
        let signature = STANDARD
            .decode(proof.get("signature")?.as_string()?.to_utf8().ok()?)
            .ok()?;
        let payload = json!([
            "pi-authsudo-v1",
            server_host_id().to_utf8().ok()?,
            context.state.server_instance_id.to_utf8().ok()?,
            frame.get("id")?.as_string()?.to_utf8().ok()?,
            frame.get("type")?.as_string()?.to_utf8().ok()?,
            intent.action,
            intent.session,
            intent.question,
            intent.decision,
            issued,
            nonce
        ]);
        UnparsedPublicKey::new(&ED25519, self.key)
            .verify(payload.to_string().as_bytes(), &signature)
            .ok()?;
        Some((bytes, issued + WINDOW_MS))
    }
}
