//! Size limit and cryptographic validation of signed device frames.

use aws_lc_rs::signature::{ECDSA_P256_SHA256_ASN1, ParsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use pi_js_compat::js_json::{JsObject, JsValue, parse_lossless};
use sha2::{Digest, Sha256};

use super::server_command::failure_frame;

pub(super) const MAX_FRAME_BYTES: usize = 64 * 1024;
const MAX_CLOCK_SKEW_MS: f64 = 60_000.0;

pub(super) struct VerifiedDeviceFrame {
    pub request: JsObject,
    pub fingerprint: String,
    pub key: String,
    pub nonce: String,
    pub device: Option<String>,
}

impl VerifiedDeviceFrame {
    pub fn command_allowed(&self) -> bool {
        self.command().is_some_and(|command| {
            matches!(
                command.as_str(),
                "hello"
                    | "list_machines"
                    | "list_sessions"
                    | "list_questions"
                    | "answer_question"
                    | "ask_question"
                    | "list_asked_questions"
                    | "get_session_conversation"
                    | "stop_session"
                    | "archive_session"
                    | "unarchive_session"
                    | "list_archived_sessions"
                    | "rename_session"
                    | "interrupt_session"
                    | "resume_session"
                    | REGISTER_PUSH_TOKEN
            )
        })
    }

    /// `register_push_token` belongs to the device itself, so the listener answers it without dispatching.
    pub fn registers_push_token(&self) -> bool {
        self.command().as_deref() == Some(REGISTER_PUSH_TOKEN)
    }

    fn command(&self) -> Option<String> {
        let command = self.request.get("type").and_then(JsValue::as_string)?;
        Some(command.to_utf8_lossy())
    }
}

const REGISTER_PUSH_TOKEN: &str = "register_push_token";

struct SignedFrame<'a> {
    payload: &'a str,
    key: Vec<u8>,
    signature: Vec<u8>,
    public_key: ParsedPublicKey,
    ts: f64,
    nonce: String,
    device: Option<String>,
}

pub(super) fn verify_device_frame(line: &[u8], now_ms: f64) -> Result<VerifiedDeviceFrame, JsValue> {
    let envelope = std::str::from_utf8(line)
        .ok()
        .and_then(|line| parse_lossless(line).ok());
    let payload = envelope.as_ref().and_then(|value| string_field(value.get("payload")));
    let request = payload
        .as_deref()
        .and_then(|text| parse_lossless(text).ok())
        .and_then(JsValue::into_object);
    let request = request.unwrap_or_default();
    let Some(frame) = parse_signed_frame(envelope.as_ref(), payload.as_deref(), &request) else {
        return Err(failure_frame(
            &request,
            "invalid_frame",
            "Invalid signed device frame",
            None,
        ));
    };
    if frame
        .public_key
        .verify_sig(frame.payload.as_bytes(), &frame.signature)
        .is_err()
    {
        return Err(failure_frame(
            &request,
            "bad_signature",
            "Invalid device signature",
            None,
        ));
    }
    if (now_ms - frame.ts).abs() > MAX_CLOCK_SKEW_MS {
        return Err(failure_frame(
            &request,
            "stale_request",
            "Device timestamp is outside the 60-second window",
            None,
        ));
    }
    Ok(VerifiedDeviceFrame {
        request,
        fingerprint: format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(&frame.key))),
        key: STANDARD.encode(frame.key),
        nonce: frame.nonce,
        device: frame.device,
    })
}

fn parse_signed_frame<'a>(
    envelope: Option<&JsValue>,
    payload: Option<&'a str>,
    request: &JsObject,
) -> Option<SignedFrame<'a>> {
    let envelope = envelope?;
    let payload = payload?;
    validate_request_fields(request)?;
    let key = decode_base64(&string_field(envelope.get("key"))?)?;
    // The library also accepts raw SEC1 points. A DER SubjectPublicKeyInfo starts with SEQUENCE.
    if key.first() != Some(&0x30) {
        return None;
    }
    let public_key = ParsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, &key).ok()?;
    let signature = decode_base64(&string_field(envelope.get("sig"))?)?;
    let ts = request.get("ts")?.as_f64().filter(|ts| ts.fract() == 0.0)?;
    let nonce = string_field(request.get("nonce")).filter(|nonce| (16..=64).contains(&nonce.chars().count()))?;
    let device = match request.get("device") {
        Some(value) => Some(string_field(Some(value)).filter(|name| name.chars().count() <= 64)?),
        None => None,
    };
    Some(SignedFrame {
        payload,
        key,
        signature,
        public_key,
        ts,
        nonce,
        device,
    })
}

fn validate_request_fields(request: &JsObject) -> Option<()> {
    request.get("id")?;
    request.get("type")?.as_string()?;
    if let Some(host) = request.get("hostId") {
        host.as_string()?;
    }
    Some(())
}

fn string_field(value: Option<&JsValue>) -> Option<String> {
    String::from_utf16(value?.as_string()?.units()).ok()
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let encoding = if text.ends_with('=') {
        &STANDARD
    } else {
        &STANDARD_NO_PAD
    };
    encoding.decode(text).ok()
}
