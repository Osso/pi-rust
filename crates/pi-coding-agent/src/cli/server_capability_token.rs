//! The pi server capability signing key and the `pcap1` token encoding.
//!
//! Contract: `docs/specs/capability-signing.md`. The private key stays in this process.

use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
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

pub(super) const KEY_FILE: &str = "capability-signing.key";

/// The server signing key.
///
/// KeySource (user decision 2026-12-15): a PKCS#8 file with mode 0600 in the Pi state root.
/// A later phase moves it into Secrets Broker; [`CapabilityKey::load`] is the single source.
pub(super) struct CapabilityKey {
    pair: Ed25519KeyPair,
}

impl CapabilityKey {
    /// Reads the key at `path`, or creates it when no file exists. Never replaces an existing file.
    pub(super) fn load(path: &Path) -> Result<Self, String> {
        let shown = path.display();
        let document = match std::fs::metadata(path) {
            Ok(metadata) => read_private_file(path, &metadata)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => create_key_file(path)?,
            Err(error) => return Err(format!("{shown}: {error}")),
        };
        Ed25519KeyPair::from_pkcs8(&document)
            .map(|pair| Self { pair })
            .map_err(|error| format!("{shown}: not an Ed25519 PKCS#8 key: {error}"))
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

fn read_private_file(path: &Path, metadata: &std::fs::Metadata) -> Result<Vec<u8>, String> {
    let mode = metadata.permissions().mode() & 0o777;
    if !metadata.is_file() || mode != 0o600 {
        return Err(format!(
            "{}: must be a regular file with mode 0600, found {mode:o}",
            path.display()
        ));
    }
    std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn create_key_file(path: &Path) -> Result<Vec<u8>, String> {
    let failed = |error: io::Error| format!("{}: {error}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(failed)?;
    }
    let document = Ed25519KeyPair::generate_pkcs8v1(&SystemRandom::new())
        .map_err(|_| "Ed25519 key generation failed".to_owned())?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(failed)?;
    file.write_all(document.as_ref())
        .and_then(|()| file.sync_all())
        .map_err(failed)?;
    Ok(document.as_ref().to_vec())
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

/// The capability a verifier checks, and the op keys it needs.
fn verifier_contract(verifier: &str) -> Option<(&'static str, &'static [&'static str])> {
    match verifier {
        "browser" => Some(("browser", &BROWSER_OP_KEYS)),
        "niri" => Some(("computer-use", &["action"])),
        _ => None,
    }
}

/// Browser accepts no other keys, and `argument` is a lowercase hex SHA-256.
fn check_browser_operation(op: &Map<String, Value>) -> Result<(), String> {
    if let Some(key) = op.keys().find(|key| !BROWSER_OP_KEYS.contains(&key.as_str())) {
        return Err(format!("browser does not accept op {key}"));
    }
    let argument = op.get("argument").and_then(Value::as_str).unwrap_or_default();
    let is_sha256 = argument.len() == 64 && argument.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if !is_sha256 {
        return Err("browser op argument must be a lowercase hex SHA-256".to_owned());
    }
    Ok(())
}

/// The capability for `verifier` when `op` has its required non-empty keys and only string values.
pub(super) fn check_operation(verifier: &str, op: &Map<String, Value>) -> Result<&'static str, String> {
    let (capability, required) = verifier_contract(verifier).ok_or_else(|| format!("Unknown verifier {verifier}"))?;
    if verifier == "browser" {
        check_browser_operation(op)?;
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
    fn key_file_is_created_0600_and_reloads_with_the_same_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/pi").join(KEY_FILE);
        let first = CapabilityKey::load(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let again = CapabilityKey::load(&path).unwrap();
        assert_eq!(again.fingerprint(), first.fingerprint());
        assert_eq!(again.public_key(), first.public_key());
    }

    #[test]
    fn corrupt_or_exposed_key_file_fails_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(KEY_FILE);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap()
            .write_all(b"garbage")
            .unwrap();
        let error = CapabilityKey::load(&path).err().unwrap();
        assert!(error.contains("not an Ed25519 PKCS#8 key"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), b"garbage");

        std::fs::remove_file(&path).unwrap();
        let fingerprint = CapabilityKey::load(&path).unwrap().fingerprint();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = CapabilityKey::load(&path).err().unwrap();
        assert!(error.contains("mode 0600, found 644"), "{error}");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(CapabilityKey::load(&path).unwrap().fingerprint(), fingerprint);
    }
}
