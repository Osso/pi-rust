//! Standalone on-disk storage for issued and held grants. This module does not authorize a request.

use std::fs;
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use pi_js_compat::base64::buffer_to_base64;
use pi_js_compat::js_json;
use pi_js_compat::js_json::{JsObject, JsString, JsValue, JsValueParts, encode_node_utf8};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::utils::iso_time::now_iso_string;

const ISSUED_DIR: &str = "remote-grants-issued";
const HELD_DIR: &str = "remote-grants";
const TOKEN_BYTES: usize = 32;
const HASH_HEX_LEN: usize = 64;

pub struct Grantee {
    pub host_id: JsString,
    pub session_id: JsString,
}

/// An issued grant's listing fields. It holds neither the token nor its hash.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedGrant {
    pub host_id: JsString,
    pub session_id: JsString,
    pub created_at: JsString,
}

/// The caller supplies Pi's agent directory. Construction does not touch disk.
pub struct RemoteGrantStore {
    agent_dir: PathBuf,
}

impl RemoteGrantStore {
    pub fn new(agent_dir: impl Into<PathBuf>) -> Self {
        Self {
            agent_dir: agent_dir.into(),
        }
    }

    /// Mint a new token, then return it only after persisting the metadata under its hash.
    pub fn issue_remote_grant(&self, grantee: &Grantee) -> io::Result<JsString> {
        let token = mint_token()?;
        let name = json_filename(&hash_token(&token));
        let record = js_json!({
            "hostId": grantee.host_id.clone(),
            "sessionId": grantee.session_id.clone(),
            "createdAt": now_iso_string(),
        });
        write_private_json(&self.issued_dir(), &name, &record)?;
        Ok(token)
    }

    pub fn list_issued_remote_grants(&self) -> io::Result<Vec<IssuedGrant>> {
        self.read_issued_paths()?
            .into_iter()
            .map(|path| {
                let record = read_grant_json(&path)?;
                Ok(IssuedGrant {
                    host_id: read_issued_field(&record, "hostId")?,
                    session_id: read_issued_field(&record, "sessionId")?,
                    created_at: read_issued_field(&record, "createdAt")?,
                })
            })
            .collect()
    }

    /// Roll back only this issuance. Other grants for the same pair remain valid.
    pub fn revoke_remote_grant_token(&self, token: &JsString) -> io::Result<()> {
        remove_grant_file(&self.issued_path(&hash_token(token)))
    }

    /// Revoke every issuance for this exact pair, regardless of why it was issued.
    pub fn revoke_remote_grants(&self, grantee: &Grantee) -> io::Result<()> {
        for path in self.read_issued_paths()? {
            let Some(record) = missing_as_none(read_grant_json(&path))? else {
                continue;
            };
            let same_host = record["hostId"].as_string() == Some(&grantee.host_id);
            let same_session = record["sessionId"].as_string() == Some(&grantee.session_id);
            if same_host && same_session {
                remove_grant_file(&path)?;
            }
        }
        Ok(())
    }

    pub fn find_issued_remote_grant_hash(&self, token: Option<&JsString>) -> Option<String> {
        let token = token.filter(|token| !token.is_empty())?;
        let hash = hash_token(token);
        self.is_issued_remote_grant_hash(&hash).then_some(hash)
    }

    /// The hash of the newest grant issued to this exact pair; a holder keeps only its latest token.
    pub fn newest_issued_hash(&self, grantee: &Grantee) -> io::Result<Option<String>> {
        let mut newest: Option<(String, String)> = None;
        for path in self.read_issued_paths()? {
            let Some(record) = missing_as_none(read_grant_json(&path))? else {
                continue;
            };
            let same_host = record["hostId"].as_string() == Some(&grantee.host_id);
            let same_session = record["sessionId"].as_string() == Some(&grantee.session_id);
            let Some(hash) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if same_host && same_session {
                let created_at = encode_node_utf8(&read_issued_field(&record, "createdAt")?);
                newest = newest.max(Some((created_at, hash.to_owned())));
            }
        }
        Ok(newest.map(|(_, hash)| hash))
    }

    /// Resolve the grant from its local issuance record, never from the caller's label.
    pub fn issued_grantee(&self, hash: &str) -> io::Result<Option<Grantee>> {
        if !self.is_issued_remote_grant_hash(hash) {
            return Ok(None);
        }
        let Some(record) = missing_as_none(read_grant_json(&self.issued_path(hash)))? else {
            return Ok(None);
        };
        Ok(Some(Grantee {
            host_id: read_issued_field(&record, "hostId")?,
            session_id: read_issued_field(&record, "sessionId")?,
        }))
    }

    pub fn holds_grant(&self, session: &str, host: &JsString, hash: &str) -> io::Result<bool> {
        Ok(self
            .read_held_remote_grant(session, host)?
            .is_some_and(|token| hash_token(&token) == hash))
    }

    /// True only for a canonical hash with a record in the issued directory.
    pub fn is_issued_remote_grant_hash(&self, hash: &str) -> bool {
        if hash.len() != HASH_HEX_LEN {
            return false;
        }
        let is_lower_hex = hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        is_lower_hex && self.issued_path(hash).exists()
    }

    pub fn store_held_remote_grant(&self, session_id: &str, host_id: &JsString, token: &JsString) -> io::Result<()> {
        let name = held_filename(session_id)?;
        let dir = self.held_dir();
        let mut held = read_held_map(&dir.join(&name))?;
        held.insert(host_id.clone(), JsValue::String(token.clone()));
        write_private_json(&dir, &name, &JsValue::Object(held))
    }

    pub fn read_held_remote_grant(&self, session_id: &str, host_id: &JsString) -> io::Result<Option<JsString>> {
        let Ok(name) = held_filename(session_id) else {
            return Ok(None);
        };
        let held = read_held_map(&self.held_dir().join(name))?;
        held.get(host_id)
            .map(|token| {
                token.as_string().cloned().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "A held remote grant token must be a string")
                })
            })
            .transpose()
    }

    /// Copy the stored map, replacing any map already held by the destination session.
    pub fn copy_held_remote_grants(&self, from_session: &str, to_session: &str) -> io::Result<()> {
        let Ok(source) = held_filename(from_session) else {
            return Ok(());
        };
        let dir = self.held_dir();
        let held = read_held_map(&dir.join(source))?;
        if held.is_empty() {
            return Ok(());
        }
        let target = held_filename(to_session)?;
        write_private_json(&dir, &target, &JsValue::Object(held))
    }

    fn issued_dir(&self) -> PathBuf {
        self.agent_dir.join(ISSUED_DIR)
    }

    fn issued_path(&self, hash: &str) -> PathBuf {
        self.issued_dir().join(json_filename(hash))
    }

    fn held_dir(&self) -> PathBuf {
        self.agent_dir.join(HELD_DIR)
    }

    fn read_issued_paths(&self) -> io::Result<Vec<PathBuf>> {
        let entries = missing_as_none(fs::read_dir(self.issued_dir()))
            .map_err(|error| storage_error("read the issued remote grant directory", &error))?;
        let Some(entries) = entries else {
            return Ok(Vec::new());
        };
        let mut paths = entries
            .filter_map(|entry| match entry {
                Ok(entry) if !entry.file_name().as_encoded_bytes().ends_with(b".json") => None,
                entry => Some(entry.map(|entry| entry.path())),
            })
            .collect::<io::Result<Vec<_>>>()
            .map_err(|error| storage_error("scan the issued remote grant directory", &error))?;
        // Node's readdirSync scans in filename order on this platform.
        paths.sort_unstable();
        Ok(paths)
    }
}

fn json_filename(stem: &str) -> String {
    format!("{stem}.json")
}

fn held_filename(session_id: &str) -> io::Result<String> {
    let valid_characters = session_id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
    if session_id.is_empty() || !valid_characters {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Invalid session ID for a remote grant: {session_id}"),
        ));
    }
    Ok(json_filename(session_id))
}

fn mint_token() -> io::Result<JsString> {
    let mut entropy = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut entropy)
        .map_err(|error| io::Error::other(format!("Could not mint a remote grant: {error}")))?;
    let base64 = buffer_to_base64(&entropy);
    let base64url = base64.trim_end_matches('=').replace('+', "-").replace('/', "_");
    Ok(base64url.into())
}

fn hash_token(token: &JsString) -> String {
    format!("{:x}", Sha256::digest(encode_node_utf8(token)))
}

fn missing_as_none<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn storage_error(action: &str, error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("Could not {action}: {error}"))
}

fn remove_grant_file(path: &Path) -> io::Result<()> {
    missing_as_none(fs::remove_file(path))
        .map(|_| ())
        .map_err(|error| storage_error("remove a remote grant record", &error))
}

fn read_grant_json(path: &Path) -> io::Result<JsValue> {
    let bytes = fs::read(path).map_err(|error| storage_error("read a remote grant record", &error))?;
    let json = String::from_utf8_lossy(&bytes);
    // JSON parse diagnostics can include file contents; do not propagate them.
    js_json::parse_lossless(json.as_ref())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid JSON in a remote grant record"))
}

fn read_held_map(path: &Path) -> io::Result<JsObject> {
    let Some(json) = missing_as_none(read_grant_json(path))? else {
        return Ok(JsObject::new());
    };
    match json.into_parts() {
        JsValueParts::Object(held) => Ok(held),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "A held remote grant file must contain an object",
        )),
    }
}

fn read_issued_field(record: &JsValue, name: &str) -> io::Result<JsString> {
    record[name].as_string().cloned().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("An issued remote grant must contain a string {name}"),
        )
    })
}

fn write_private_json(directory: &Path, filename: &str, value: &JsValue) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder
        .create(directory)
        .map_err(|error| storage_error("create a remote grant directory", &error))?;

    // A new private sibling avoids reusing a leftover file and replaces the destination in one rename.
    let mut temporary = tempfile::Builder::new()
        .suffix(".tmp")
        .tempfile_in(directory)
        .map_err(|error| storage_error("create a private remote grant temporary file", &error))?;
    let mut json = js_json::stringify_lossless_pretty(value);
    json.push('\n');
    temporary
        .write_all(json.as_bytes())
        .map_err(|error| storage_error("write a remote grant record", &error))?;
    temporary
        .persist(directory.join(filename))
        .map_err(|error| storage_error("replace a remote grant record", &error.error))?;
    Ok(())
}
