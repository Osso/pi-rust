//! Versioned cache compatible with existing cache files.
use super::{data, parser};
use pi_js_compat::js_json::{self, JsString, JsValue};
use pi_js_compat::node_fs::{decode_node_path, node_fs_error};
use pi_js_compat::number::{js_number_to_string, math_round};
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};

pub const VERSION: &str = "0.2.1";

#[derive(Clone, Debug, Default)]
pub struct LoadingProgress {
    pub total: usize,
    pub done: usize,
    pub pct: f64,
    pub remaining_time_ms: Option<f64>,
}

pub fn read_cache(path: &Path) -> Option<JsValue> {
    let raw = std::fs::read(path).ok()?;
    let payload = js_json::parse_lossless(String::from_utf8_lossy(&raw).as_ref()).ok()?;
    let signature = payload.get("signature")?;
    if !js_json::is_truthy(signature) || !payload["sessions"].is_array() {
        return None;
    }
    Some(payload)
}

pub fn write_cache(path: &Path, signature: &JsString, sessions: &[JsValue], now: f64) -> Result<(), JsString> {
    let timestamp = pi_js_compat::date::to_iso_string_value(now).map_err(|error| JsString::from(error.to_string()))?;
    let payload = JsValue::object([
        ("version", JsValue::String(VERSION.into())),
        ("signature", JsValue::String(signature.clone())),
        ("generatedAt", JsValue::String(timestamp.into())),
        ("sessions", JsValue::Array(sessions.to_vec())),
    ]);
    std::fs::write(path, js_json::stringify_lossless(&payload))
        .map_err(|error| node_fs_error(&error, "open", &decode_node_path(path.as_os_str())))
}

fn find_logs(dir: &Path, output: &mut Vec<PathBuf>) -> Result<(), JsString> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    let mut entries = entries
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| node_fs_error(&error, "scandir", &decode_node_path(dir.as_os_str())))?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|error| node_fs_error(&error, "stat", &decode_node_path(path.as_os_str())))?;
        if kind.is_dir() {
            find_logs(&path, output)?;
        } else if kind.is_file() && entry.file_name().as_encoded_bytes().ends_with(b".jsonl") {
            output.push(path);
        }
    }
    Ok(())
}

pub fn compute_signature(dir: &Path) -> Result<JsString, JsString> {
    let mut files = Vec::new();
    find_logs(dir, &mut files)?;
    if files.is_empty() {
        return Ok(JsString::default());
    }
    files.sort_by(|left, right| {
        pi_js_compat::collator::locale_compare_utf16(
            decode_node_path(left.as_os_str()).units(),
            decode_node_path(right.as_os_str()).units(),
        )
    });
    let mut signature_input = String::new();
    for path in files {
        let metadata = std::fs::metadata(&path)
            .map_err(|error| node_fs_error(&error, "stat", &decode_node_path(path.as_os_str())))?;
        let modified = metadata.modified().map_err(|error| JsString::from(error.to_string()))?;
        let millis = match modified.duration_since(UNIX_EPOCH) {
            Ok(time) => time.as_secs() as f64 * 1000.0 + f64::from(time.subsec_nanos()) / 1_000_000.0,
            Err(error) => {
                let time = error.duration();
                -(time.as_secs() as f64 * 1000.0 + f64::from(time.subsec_nanos()) / 1_000_000.0)
            }
        };
        signature_input.push_str(&js_json::encode_node_utf8(&decode_node_path(path.as_os_str())));
        signature_input.push('\n');
        signature_input.push_str(&js_number_to_string(metadata.len() as f64));
        signature_input.push('\n');
        signature_input.push_str(&js_number_to_string(millis));
        signature_input.push('\n');
    }
    Ok(crate::core::detached_job_runner::sha256_hex(signature_input.as_bytes()).into())
}

pub fn load_aggregate(cache: &Path, sessions: &Path, now: f64) -> Result<Vec<JsValue>, JsString> {
    load_aggregate_with_progress(cache, sessions, &|| now, false, &mut |_| {}, &mut |_| Ok(()))
}

/// Parses one session log into `result`; returns its corrupt line count.
fn parse_session_log(
    bytes: &[u8],
    result: &mut Vec<JsValue>,
    on_log: &mut dyn FnMut(JsString) -> Result<(), JsString>,
) -> Result<usize, JsString> {
    let parsed = parser::parse_log(&String::from_utf8_lossy(bytes).as_ref().into());
    for error in parsed.diagnostics {
        on_log(error)?;
    }
    if let Some(session) = parsed.session {
        result.push(data::session_value(&session)?);
    }
    Ok(parsed.corrupt_lines)
}

pub fn load_aggregate_with_progress(
    cache: &Path,
    sessions: &Path,
    clock: &dyn Fn() -> f64,
    force: bool,
    on_progress: &mut dyn FnMut(LoadingProgress),
    on_log: &mut dyn FnMut(JsString) -> Result<(), JsString>,
) -> Result<Vec<JsValue>, JsString> {
    if let Some(sessions) = read_current_aggregate(cache, sessions, force)? {
        return Ok(sessions);
    }
    let mut files = Vec::new();
    find_logs(sessions, &mut files)?;
    let started = Instant::now();
    on_progress(progress(files.len(), 0, 0.0));
    let mut result = Vec::new();
    let mut corrupt = 0;
    let delay = pi_js_compat::process_env::get("PI_ATLAS_SLOW_DELAY_MS")
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(0.0);
    for (index, file) in files.iter().enumerate() {
        if delay > 0.0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(delay / 1000.0));
        }
        if let Ok(bytes) = std::fs::read(file) {
            corrupt += parse_session_log(&bytes, &mut result, on_log)?;
        }
        on_progress(progress(
            files.len(),
            index + 1,
            started.elapsed().as_secs_f64() * 1000.0,
        ));
    }
    if corrupt > 0 {
        on_log(format!("pi-atlas: skipped {corrupt} corrupt JSONL line(s)").into())?;
    }
    result.sort_by(|left, right| {
        compare_text(left, right, "timestamp").then_with(|| compare_text(left, right, "sessionId"))
    });
    write_cache(cache, &compute_signature(sessions)?, &result, clock())?;
    Ok(result)
}

fn read_current_aggregate(cache: &Path, sessions: &Path, force: bool) -> Result<Option<Vec<JsValue>>, JsString> {
    let force_cache = pi_js_compat::process_env::get("PI_ATLAS_FORCE_CACHE")
        .and_then(|value| value.parse::<f64>().ok())
        .is_some_and(|value| value != 0.0 && !value.is_nan());
    if !force
        && !force_cache
        && let Some(cached) = read_cache(cache)
        && cached["version"].as_string().is_some_and(|version| version == VERSION)
        && let Some(second_read) = read_cache(cache)
        && second_read["signature"].as_string() == Some(&compute_signature(sessions)?)
    {
        return Ok(Some(
            cached["sessions"].as_array().expect("validated cache sessions").clone(),
        ));
    }
    Ok(None)
}

fn compare_text(left: &JsValue, right: &JsValue, key: &str) -> std::cmp::Ordering {
    pi_js_compat::collator::locale_compare_utf16(data::text(left, key).units(), data::text(right, key).units())
}

fn progress(total: usize, done: usize, elapsed: f64) -> LoadingProgress {
    LoadingProgress {
        total,
        done,
        pct: if total > 0 {
            math_round(done as f64 / total as f64 * 100.0)
        } else {
            0.0
        },
        remaining_time_ms: (done >= 3).then(|| math_round(elapsed / done as f64 * (total - done) as f64)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_js_compat::js_json;
    #[test]
    fn cache_timestamp_is_taken_after_parsing_progress() -> Result<(), JsString> {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache.json");
        let clock = std::cell::Cell::new(0.0);
        load_aggregate_with_progress(
            &cache,
            &dir.path().join("missing"),
            &|| clock.get(),
            true,
            &mut |_| clock.set(42_000.0),
            &mut |_| Ok(()),
        )?;
        let payload = js_json::parse_lossless(std::fs::read_to_string(&cache).unwrap()).unwrap();
        assert_eq!(
            payload["generatedAt"].as_string(),
            Some(&JsString::from("1970-01-01T00:00:42.000Z"))
        );
        Ok(())
    }

    #[test]
    fn reads_ts_cache_and_exports_native_cache_for_reverse_oracle() -> Result<(), JsString> {
        let agent = std::path::PathBuf::from(std::env::var_os("PI_CODING_AGENT_DIR").expect("isolated test state"));
        let artifact = agent
            .parent()
            .expect("test state parent")
            .join("atlas-cache-interchange");
        std::fs::create_dir_all(artifact.join("sessions/nested")).map_err(|error| JsString::from(error.to_string()))?;
        let source = artifact.join("typescript.json");
        std::fs::write(&source, include_str!("fixtures/cache.json"))
            .map_err(|error| JsString::from(error.to_string()))?;
        let payload = read_cache(&source).expect("TS cache readable");
        let sessions = payload["sessions"].as_array().expect("sessions");
        let restored = sessions
            .iter()
            .map(js_json::from_value::<super::super::data::Session>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| JsString::from(error.to_string()))?;
        let native_sessions = restored
            .iter()
            .map(super::super::data::session_value)
            .collect::<Result<Vec<_>, _>>()?;
        write_cache(
            &artifact.join("native.json"),
            &"atlas-native-interchange".into(),
            &native_sessions,
            pi_js_compat::date::date_parse("2026-10-25T12:00:00Z"),
        )?;
        assert_eq!(
            std::fs::read_to_string(artifact.join("native.json")).map_err(|error| JsString::from(error.to_string()))?,
            include_str!("fixtures/cache.json")
        );
        std::fs::write(artifact.join("sessions/a.jsonl"), "one").map_err(|error| JsString::from(error.to_string()))?;
        std::fs::write(artifact.join("sessions/nested/b.jsonl"), "two-two")
            .map_err(|error| JsString::from(error.to_string()))?;
        let signature = compute_signature(&artifact.join("sessions"))?;
        std::fs::write(artifact.join("signature.txt"), js_json::encode_node_utf8(&signature))
            .map_err(|error| JsString::from(error.to_string()))?;
        Ok(())
    }

    #[test]
    fn loads_nested_logs_and_invalidates_cached_aggregates() -> Result<(), JsString> {
        let dir = tempfile::tempdir().map_err(|error| JsString::from(error.to_string()))?;
        let sessions = dir.path().join("sessions");
        std::fs::create_dir_all(sessions.join("nested")).map_err(|error| JsString::from(error.to_string()))?;
        let log = sessions.join("nested/a.jsonl");
        std::fs::write(
            &log,
            r#"{"type":"session","id":"first","timestamp":"2026-10-25T10:00:00Z"}"#,
        )
        .map_err(|error| JsString::from(error.to_string()))?;
        let cache = dir.path().join("cache.json");
        let loaded = load_aggregate(&cache, &sessions, 0.0)?;
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0]["sessionId"].as_string(), Some(&JsString::from("first")));
        std::fs::write(
            &log,
            r#"{"type":"session","id":"second-longer","timestamp":"2026-10-25T10:00:00Z"}"#,
        )
        .map_err(|error| JsString::from(error.to_string()))?;
        let reloaded = load_aggregate(&cache, &sessions, 0.0)?;
        assert_eq!(
            reloaded[0]["sessionId"].as_string(),
            Some(&JsString::from("second-longer"))
        );
        assert_eq!(read_cache(&cache).expect("cache")["sessions"], JsValue::Array(reloaded));
        Ok(())
    }

    #[test]
    fn exchanges_cache_payload_with_frozen_session_values() -> Result<(), JsString> {
        let dir = tempfile::tempdir().map_err(|error| JsString::from(error.to_string()))?;
        let path = dir.path().join("pi-atlas-cache.json");
        let fixture = js_json::parse_lossless(include_str!("fixtures/domain.json"))
            .map_err(pi_js_compat::js_json::JsonParseError::into_message)?;
        let sessions: Vec<_> = fixture["logs"]
            .as_array()
            .expect("logs")
            .iter()
            .map(|log| log["expected"].clone())
            .filter(|value| !value.is_null())
            .collect();
        let now = pi_js_compat::date::date_parse("2026-10-25T12:00:00Z");
        write_cache(&path, &"abc".into(), &sessions, now)?;
        let payload = read_cache(&path).ok_or_else(|| JsString::from("cache missing"))?;
        assert_eq!(payload["sessions"], JsValue::Array(sessions));
        assert_eq!(payload["version"].as_string(), Some(&JsString::from("0.2.1")));
        assert_eq!(
            payload["generatedAt"].as_string(),
            Some(&JsString::from("2026-10-25T12:00:00.000Z"))
        );
        assert_eq!(payload["signature"].as_string(), Some(&JsString::from("abc")));
        let bytes = std::fs::read_to_string(&path).map_err(|error| JsString::from(error.to_string()))?;
        assert_eq!(bytes, js_json::stringify_lossless(&payload));
        std::fs::write(&path, "{\"signature\":\"\",\"sessions\":[]}")
            .map_err(|error| JsString::from(error.to_string()))?;
        assert!(read_cache(&path).is_none());
        Ok(())
    }
}
