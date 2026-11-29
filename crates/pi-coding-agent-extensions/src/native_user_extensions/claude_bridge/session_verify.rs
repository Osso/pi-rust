//! Source session-verify.ts: post-write warnings never reject a saved session.
use pi_js_compat::{
    callback_error::CallbackError,
    js_json::{self, JsString, JsValue},
};
use std::path::Path;

pub(super) fn verify_written_session(path: &Path, id: &str, count: usize) -> Result<Vec<JsString>, CallbackError> {
    let path_text: JsString = path
        .to_str()
        .ok_or_else(|| CallbackError::new("Invalid Claude session path"))?
        .into();
    let stat = match std::fs::metadata(path) {
        Ok(stat) => stat,
        Err(error) => {
            return Ok(vec![pi_js_compat::js_format!(
                "file missing after save — path={} err={}",
                path_text,
                pi_js_compat::node_fs::node_fs_error(&error, "stat", &path_text)
            )]);
        }
    };
    let content = match std::fs::read(path) {
        // readFileSync(jsonlPath, "utf8")
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) => {
            return Ok(vec![pi_js_compat::js_format!(
                "file unreadable — path={} size={} err={}",
                path_text,
                stat.len(),
                pi_js_compat::node_fs::node_read_error(&error, &path_text)
            )]);
        }
    };
    let lines = content
        .split('\n')
        .filter(|line| !JsString::from(*line).trim().is_empty())
        .collect::<Vec<_>>();
    if lines.len() != count {
        return Ok(vec![pi_js_compat::js_format!(
            "record count mismatch — expected={} actual={} path={} bytes={}",
            count,
            lines.len(),
            path_text,
            content.encode_utf16().count()
        )]);
    }
    let first = js_json::parse_lossless(lines.first().copied().unwrap_or("undefined"));
    let last = js_json::parse_lossless(lines.last().copied().unwrap_or("undefined"));
    match first.and_then(|first| last.map(|last| (first, last))) {
        Ok((first, last)) => {
            let first = first.get("sessionId");
            let last = last.get("sessionId");
            let matches = |value: Option<&JsValue>| value.and_then(JsValue::as_string).is_some_and(|s| s == id);
            if matches(first) && matches(last) {
                return Ok(Vec::new());
            }
            let show = |value: Option<&JsValue>| {
                value
                    .map(js_json::to_js_string)
                    .transpose()
                    .map_err(CallbackError::new)
                    .map(|s| s.unwrap_or_else(|| "undefined".into()))
            };
            Ok(vec![pi_js_compat::js_format!(
                "sessionId drift — expected={} first={} last={}",
                id,
                show(first)?,
                show(last)?
            )])
        }
        Err(error) => Ok(vec![pi_js_compat::js_format!(
            "malformed JSONL — path={} err={}",
            path_text,
            error.to_string()
        )]),
    }
}

pub(super) fn warning_message(warning: &JsString, cwd: &JsString) -> Result<JsString, CallbackError> {
    let realpath = pi_js_compat::node_fs::realpath_sync_native(cwd)
        .map_err(|error| error.message)
        .unwrap_or_else(|error| pi_js_compat::js_format!("<failed: {}>", error));
    let config = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| "(unset)".into());
    let guidance = if std::env::var("CLAUDE_BRIDGE_DEBUG").as_deref() == Ok("1") {
        let path = super::logging::debug_path()?;
        let path = path
            .to_str()
            .ok_or_else(|| CallbackError::new("Invalid bridge log path"))?;
        format!("Debug log: {path}")
    } else {
        "Rerun with CLAUDE_BRIDGE_DEBUG=1 to capture a debug log.".into()
    };
    Ok(pi_js_compat::js_format!(
        "Session file issue: {}\ncwd={} realpath={} CLAUDE_CONFIG_DIR={}\n{}",
        warning,
        cwd,
        realpath,
        config,
        guidance
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warning_message_gives_debug_log_guidance_without_an_issue_tracker_link() {
        let message = warning_message(&"bad record".into(), &"/".into()).unwrap();
        let message = pi_js_compat::js_json::encode_node_utf8(&message);
        assert!(
            message.starts_with("Session file issue: bad record\ncwd=/ realpath=/ "),
            "{message}"
        );
        if std::env::var("CLAUDE_BRIDGE_DEBUG").as_deref() != Ok("1") {
            assert!(
                message.ends_with("\nRerun with CLAUDE_BRIDGE_DEBUG=1 to capture a debug log."),
                "{message}"
            );
        }
        assert!(!message.contains("github.com"), "{message}");
    }

    #[test]
    fn claude_bridge_post_write_verification_matches_frozen_ts_warning_cases() {
        use super::super::oracle_test_support::Oracle;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let mut oracle = Oracle::spawn(
            "claude-bridge-session-verify-oracle.ts",
            "packages/coding-agent/extensions/claude-bridge/src",
        );
        for (id, (content, session_id, count)) in [
            (Some("{\"sessionId\":\"id\"}\n"), "id", 1),
            (Some("{\"sessionId\":\"wrong\"}\n"), "id", 1),
            (Some("{\"sessionId\":\"id\",\"text\":\"😀\"}\n"), "id", 2),
            (Some("{broken}\n"), "id", 1),
            (None, "id", 1),
        ]
        .into_iter()
        .enumerate()
        {
            if let Some(content) = content {
                std::fs::write(&path, content).unwrap();
            } else {
                std::fs::remove_file(&path).unwrap();
            }
            let result = verify_written_session(&path, session_id, count).unwrap();
            let expected = oracle.request(&JsValue::object([
                ("id", JsValue::Number(id as f64)),
                ("path", JsValue::String(path.to_str().unwrap().into())),
                ("sessionId", JsValue::String(session_id.into())),
                ("recordCount", JsValue::Number(count as f64)),
            ]));
            assert_eq!(expected["ok"], JsValue::Bool(true), "{expected:?}");
            assert_eq!(
                JsValue::Array(result.into_iter().map(JsValue::String).collect()),
                expected["result"]
            );
        }
    }
}

#[cfg(test)]
mod utf8_tests {
    use super::*;
    #[test]
    fn verification_replaces_invalid_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        std::fs::write(
            &path,
            b"{\"sessionId\":\"s\",\"text\":\"before\xe2\x82after\xff\"}\n{\"sessionId\":\"s\",\"text\":\"kept\"}\n",
        )
        .unwrap();
        assert_eq!(verify_written_session(&path, "s", 2).unwrap(), Vec::<JsString>::new());
    }
}
