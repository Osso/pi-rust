//! Optional desktop signer for authsudo. The daemon UUID scopes replay state to this process.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::{Engine, engine::general_purpose::STANDARD};
use pi_coding_agent_base::server_wire::server_host_id;
use pi_js_compat::js_json::{JsString, JsValue};
use serde_json::json;

use super::server_command::CommandContext;

const WINDOW_MS: u64 = 60_000;

#[derive(Clone)]
pub struct AuthsudoProof {
    key: [u8; 32],
    seen: Arc<Mutex<HashMap<[u8; 16], u64>>>,
}

pub(super) struct Intent<'a> {
    pub action: &'a str,
    pub session: &'a str,
    pub question: &'a str,
    pub decision: &'a str,
}

impl AuthsudoProof {
    pub(super) fn read(value: Option<&JsValue>) -> Result<Option<Self>, JsString> {
        let Some(value) = value else { return Ok(None) };
        let key = value
            .as_string()
            .and_then(|s| s.to_utf8().ok())
            .and_then(|s| STANDARD.decode(s).ok())
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(|| JsString::from("server.authsudoPublicKey must be a base64 Ed25519 public key"))?;
        Ok(Some(Self {
            key,
            seen: Arc::default(),
        }))
    }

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
