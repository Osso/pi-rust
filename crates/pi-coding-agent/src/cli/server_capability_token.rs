//! The pi server capability signing key and the `pcap1` token encoding.
//!
//! Contract: `docs/specs/capability-signing.md`. The private key stays in this process.

use std::io::Read;
use std::path::Path;

use aws_lc_rs::digest::{SHA256, digest};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use serde_json::{Map, Value};

/// Domain separation prefix of every signed payload.
pub(super) const DOMAIN: &[u8] = b"pi-capability-v1\n";
pub(super) const LIFETIME_MS: u64 = 60_000;
const MAX_OP_KEYS: usize = 16;

/// The server signing key, loaded once from Secrets Broker.
pub(super) struct CapabilityKey {
    pair: Ed25519KeyPair,
}

impl CapabilityKey {
    pub(super) fn load(socket: &Path) -> Result<Self, String> {
        rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
            .map_err(|error| format!("Cannot disable process dumps before loading the capability key: {error}"))?;
        let descriptor = secrets_broker_client::Client::new(socket)
            .request_pi_capability_key()
            .map_err(|error| format!("Secrets Broker: capability key: {error}"))?;
        let mut document = Vec::new();
        std::fs::File::from(descriptor.into_owned_fd())
            .read_to_end(&mut document)
            .map_err(|error| format!("Secrets Broker: reading capability key: {error}"))?;
        Self::from_pkcs8(&document)
    }

    pub(super) fn from_pkcs8(document: &[u8]) -> Result<Self, String> {
        Ed25519KeyPair::from_pkcs8(document)
            .map(|pair| Self { pair })
            .map_err(|_| "Secrets Broker: invalid Ed25519 PKCS#8 capability key".to_owned())
    }

    pub(super) fn public_key(&self) -> String {
        STANDARD.encode(self.pair.public_key().as_ref())
    }

    pub(super) fn fingerprint(&self) -> String {
        fingerprint(self.pair.public_key().as_ref())
    }

    /// `pcap1.<payload>.<signature>` over `DOMAIN` followed by the payload bytes.
    pub(super) fn sign_token(&self, payload: &Value) -> String {
        let bytes = payload.to_string().into_bytes();
        let signature = self.pair.sign(&[DOMAIN, &bytes].concat());
        format!(
            "pcap1.{}.{}",
            URL_SAFE_NO_PAD.encode(&bytes),
            URL_SAFE_NO_PAD.encode(signature.as_ref())
        )
    }
}

/// OpenSSH-style `SHA256:<unpadded base64>` of the raw public key.
pub(super) fn fingerprint(public_key: &[u8]) -> String {
    format!("SHA256:{}", STANDARD_NO_PAD.encode(digest(&SHA256, public_key)))
}

/// 16 random bytes, unpadded base64url.
pub(super) fn random_nonce() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Nonce generation failed".to_owned())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Browser op keys: every daemon command is signed with exactly these.
const BROWSER_OP_KEYS: [&str; 4] = ["command", "tab", "instance", "argument"];
/// Enpass op keys: every Enpass CLI command is signed with exactly these.
const ENPASS_OP_KEYS: [&str; 2] = ["command", "argument"];

/// The capability a verifier checks, the op keys it needs, and whether those keys are the only ones
/// allowed (exact contracts also require `argument` to be a lowercase hex SHA-256).
fn verifier_contract(verifier: &str) -> Option<(&'static str, &'static [&'static str], bool)> {
    match verifier {
        "browser" => Some(("browser", &BROWSER_OP_KEYS, true)),
        "enpass" => Some(("enpass", &ENPASS_OP_KEYS, true)),
        "niri" => Some(("computer-use", &["action"], false)),
        _ => None,
    }
}

/// An exact contract accepts no other keys, and `argument` is a lowercase hex SHA-256.
fn check_exact_operation(verifier: &str, keys: &[&str], op: &Map<String, Value>) -> Result<(), String> {
    if let Some(key) = op.keys().find(|key| !keys.contains(&key.as_str())) {
        return Err(format!("{verifier} does not accept op {key}"));
    }
    let argument = op.get("argument").and_then(Value::as_str).unwrap_or_default();
    let is_sha256 = argument.len() == 64 && argument.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if !is_sha256 {
        return Err(format!("{verifier} op argument must be a lowercase hex SHA-256"));
    }
    Ok(())
}

/// The capability for `verifier` when `op` has its required non-empty keys and only string values.
pub(super) fn check_operation(verifier: &str, op: &Map<String, Value>) -> Result<&'static str, String> {
    let (capability, required, exact) =
        verifier_contract(verifier).ok_or_else(|| format!("Unknown verifier {verifier}"))?;
    if exact {
        check_exact_operation(verifier, required, op)?;
    }
    if op.len() > MAX_OP_KEYS {
        return Err(format!("At most {MAX_OP_KEYS} op keys"));
    }
    if let Some((key, _)) = op.iter().find(|(_, value)| !value.is_string()) {
        return Err(format!("Op {key} must be a string"));
    }
    let filled = |key: &&str| {
        op.get(*key)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty())
    };
    match required.iter().find(|key| !filled(key)) {
        Some(key) => Err(format!("{verifier} needs a non-empty op {key}")),
        None => Ok(capability),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_broker_fails_without_creating_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("broker.sock");
        let failure = CapabilityKey::load(&endpoint).err().expect("no broker is listening");
        assert!(failure.contains("Secrets Broker"), "{failure}");
        assert!(!endpoint.exists());
    }

    #[test]
    fn signing_process_disables_dumps_but_exec_workers_do_not_inherit_it() {
        use rustix::process::{DumpableBehavior, dumpable_behavior};
        const ROLE: &str = "PI_TEST_CAPABILITY_DUMP_ROLE";
        let role = std::env::var(ROLE).ok();
        if role.as_deref() == Some("worker") {
            assert_eq!(dumpable_behavior().unwrap(), DumpableBehavior::Dumpable);
            return;
        }
        let child = if role.as_deref() == Some("server") {
            let dir = tempfile::tempdir().unwrap();
            assert!(CapabilityKey::load(&dir.path().join("missing.sock")).is_err());
            assert_eq!(dumpable_behavior().unwrap(), DumpableBehavior::NotDumpable);
            "worker"
        } else {
            "server"
        };
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env(ROLE, child)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed; 0 failed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn broker_reloads_the_same_signing_key() {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("broker.sock");
        let listener = std::os::unix::net::UnixListener::bind(&endpoint).unwrap();
        let document = Ed25519KeyPair::generate_pkcs8v1(&SystemRandom::new()).unwrap();
        let expected = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
        let broker = std::thread::spawn(move || {
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                send_key(stream, document.as_ref());
            }
        });
        for _ in 0..2 {
            let loaded = CapabilityKey::load(&endpoint).unwrap();
            assert_eq!(loaded.fingerprint(), fingerprint(expected.public_key().as_ref()));
        }
        broker.join().unwrap();
    }

    fn sealed_key(document: &[u8]) -> std::os::fd::OwnedFd {
        use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};

        let fd = memfd_create("test-key", MemfdFlags::ALLOW_SEALING).unwrap();
        assert_eq!(rustix::io::pwrite(&fd, document, 0).unwrap(), document.len());
        let seals = SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL;
        fcntl_add_seals(&fd, seals).unwrap();
        fd
    }

    fn send_key(mut stream: std::os::unix::net::UnixStream, document: &[u8]) {
        use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
        use serde_json::json;
        use std::io::IoSlice;
        use std::mem::MaybeUninit;
        use std::os::fd::AsFd;

        let request: Value = rmp_serde::from_read(&mut stream).unwrap();
        assert_eq!(
            request["operation"],
            json!({"type":"pi_capability_key","parameters":null})
        );
        let response = json!({"version":1,"request_id":request["request_id"],
            "payload":{"type":"pi_capability_key_ready","data":{"fd_count":1}}});
        let bytes = rmp_serde::to_vec_named(&response).unwrap();
        let length = (bytes.len() as u32).to_be_bytes();
        let fd = sealed_key(document);
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        let descriptors = [fd.as_fd()];
        assert!(ancillary.push(SendAncillaryMessage::ScmRights(&descriptors)));
        let frame = [IoSlice::new(&length), IoSlice::new(&bytes)];
        assert_eq!(
            sendmsg(&stream, &frame, &mut ancillary, SendFlags::empty()).unwrap(),
            length.len() + bytes.len()
        );
    }
}
