//! Source log-paths.ts and index.ts debug/diagnostic sinks.
use pi_js_compat::{
    callback_error::CallbackError,
    js_json::{self, JsObject, JsString, JsValue, encode_node_utf8},
};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};

pub(super) fn timestamp() -> Result<String, CallbackError> {
    pi_js_compat::date::to_iso_string_value(pi_js_compat::date::js_now_millis())
        .map_err(|e| CallbackError::new(e.to_string()))
}
pub(super) fn agent_dir() -> Result<PathBuf, CallbackError> {
    let dir = crate::config::get_agent_dir().map_err(|e| CallbackError::new(e.to_string()))?;
    Ok(PathBuf::from(
        dir.to_utf8().map_err(|e| CallbackError::new(e.to_string()))?,
    ))
}
pub(super) fn truncate_session_id(id: &str) -> JsString {
    JsString::from(id).slice(0, 8)
}
pub(super) fn debug_path() -> Result<PathBuf, CallbackError> {
    match std::env::var_os("CLAUDE_BRIDGE_DEBUG_PATH").filter(|s| !s.is_empty()) {
        Some(path) => Ok(path.into()),
        None => Ok(agent_dir()?.join("claude-bridge.log")),
    }
}
#[derive(Clone)]
pub(super) struct Logs {
    pub module_id: String,
    pub enabled: bool,
    next_cli: Arc<AtomicU64>,
}
impl Logs {
    pub fn new() -> Result<Self, CallbackError> {
        let random = getrandom::u64().map_err(|e| CallbackError::new(e.to_string()))?;
        let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let module_id = (0..6)
            .map(|i| char::from(digits[((random >> (i * 8)) % 36) as usize]))
            .collect();
        Ok(Self {
            module_id,
            enabled: std::env::var("CLAUDE_BRIDGE_DEBUG").as_deref() == Ok("1"),
            next_cli: Arc::new(AtomicU64::new(1)),
        })
    }
    pub fn debug(&self, message: impl Into<JsString>) -> Result<(), CallbackError> {
        if !self.enabled {
            return Ok(());
        }
        append_debug(&debug_path()?, &self.module_id, &timestamp()?, &message.into())
    }
    pub(super) fn debug_error(&self, label: impl Into<JsString>, error: &CallbackError) -> Result<(), CallbackError> {
        self.debug(pi_js_compat::js_format!(
            "{} {}: {}",
            label.into(),
            error.name,
            error.message
        ))
    }
    pub(super) fn debug_final_stream(&self, output: &pi_ai::types::AssistantMessage) -> Result<(), CallbackError> {
        let mut fields = JsObject::new();
        fields.insert(
            "stopReason".into(),
            JsValue::String(stop_reason(output.stop_reason).into()),
        );
        if let Some(error) = &output.error_message {
            fields.insert("error".into(), JsValue::String(error.clone()));
        }
        self.debug(format!(
            "provider: finalizeCurrentStream called, stopReason={}, turnOutput={}",
            stop_reason(output.stop_reason),
            js_json::stringify_lossless(&JsValue::Object(fields))
        ))
    }
    pub fn diag(&self, label: &str, data: JsObject) -> Result<(), CallbackError> {
        let path = agent_dir()?.join("claude-bridge-diag.log");
        let mut entry = JsObject::new();
        entry.insert("ts".into(), JsValue::String(timestamp()?.into()));
        entry.insert(
            "moduleInstanceId".into(),
            JsValue::String(self.module_id.as_str().into()),
        );
        entry.insert("label".into(), JsValue::String(label.into()));
        entry.extend(data);
        append_line(&path, &JsValue::Object(entry))?;
        self.debug(format!("DIAG: {label} (see {})", path.display()))
    }
    pub fn session_warning(&self, path: &Path, cwd: &Path, warning: &JsString) -> Result<(), CallbackError> {
        self.debug(pi_js_compat::js_format!("WARNING session verify: {}", warning))?;
        let text = |path: &Path| {
            path.to_str()
                .map(JsString::from)
                .ok_or_else(|| CallbackError::new("Invalid Claude session path"))
        };
        let cwd = text(cwd)?;
        let realpath = pi_js_compat::node_fs::realpath_sync_native(&cwd)
            .map_err(|e| e.message)
            .unwrap_or_else(|e| pi_js_compat::js_format!("<failed: {}>", e));
        let mut data = JsObject::new();
        data.insert("msg".into(), JsValue::String(warning.clone()));
        data.insert("jsonlPath".into(), JsValue::String(text(path)?));
        data.insert("cwd".into(), JsValue::String(cwd));
        data.insert("realpath".into(), JsValue::String(realpath));
        data.insert(
            "claudeConfigDir".into(),
            std::env::var("CLAUDE_CONFIG_DIR")
                .map(|s| JsValue::String(s.into()))
                .unwrap_or(JsValue::Null),
        );
        self.diag("session_verify_fail", data)
    }
    pub(super) fn diag_empty_prompt(
        &self,
        context: &pi_ai::types::Context,
        reentrant: bool,
        active: usize,
        shared: JsValue,
    ) -> Result<(), CallbackError> {
        let (prompt, images) = prompt_info(context)?;
        if !prompt.is_empty() || images {
            return Ok(());
        }
        let messages = context
            .messages
            .iter()
            .map(|m| js_json::to_value(m).map_err(|e| CallbackError::new(e.to_string())))
            .collect::<Result<Vec<_>, _>>()?;
        let mut data = JsObject::new();
        data.insert("contextLength".into(), JsValue::Number(messages.len() as f64));
        if let Some(last) = messages.last() {
            data.insert(
                "lastMsgRole".into(),
                JsValue::String(super::stream::string(last, "role")),
            );
        }
        data.insert("isReentrant".into(), JsValue::Bool(reentrant));
        data.insert("activeQueryContexts".into(), JsValue::Number(active as f64));
        data.insert("activeQueryExists".into(), JsValue::Bool(false));
        data.insert("sharedSession".into(), shared);
        data.insert(
            "messageRoles".into(),
            JsValue::String(JsString::join(
                messages
                    .iter()
                    .enumerate()
                    .map(|(i, m)| pi_js_compat::js_format!("[{}]{}", i, super::stream::string(m, "role"))),
                " ",
            )),
        );
        self.diag("empty_prompt", data)
    }
    pub(super) fn debug_conversion(
        &self,
        input_count: usize,
        report: &super::convert::ConversionReport,
    ) -> Result<(), CallbackError> {
        let messages = &report.messages;
        self.debug(format!(
            "convertAndImportMessages: {input_count} pi msgs → {} anthropic msgs",
            messages.len()
        ))?;
        let roles = messages.iter().enumerate().map(|(i, message)| {
            let content = message.get("content").unwrap_or(&pi_js_compat::js_json::JS_NULL);
            let types = if content.as_string().is_some() {
                JsString::from("text")
            } else if let Some(blocks) = content.as_array() {
                JsString::join(blocks.iter().map(|b| super::stream::string(b, "type")), "+")
            } else {
                JsString::from("?")
            };
            pi_js_compat::js_format!("[{}]{}:{}", i, super::stream::string(message, "role"), types)
        });
        self.debug(pi_js_compat::js_format!(
            "convertAndImportMessages: imported roles: {}",
            JsString::join(roles, " ")
        ))?;
        let stats = &report.stats;
        let mut dropped = Vec::new();
        if stats.thinking > 0 {
            let mut providers = stats.providers.iter().cloned().collect::<Vec<_>>();
            providers.sort();
            dropped.push(pi_js_compat::js_format!(
                "{} thinking ({})",
                stats.thinking,
                JsString::join(providers, ", ")
            ));
        }
        if stats.aborted_turns > 0 {
            dropped.push(format!("{} aborted turn(s)", stats.aborted_turns).into());
        }
        dropped.extend(
            stats
                .other
                .iter()
                .map(|(kind, count)| pi_js_compat::js_format!("{} {}", count, kind)),
        );
        if !dropped.is_empty() {
            self.debug(pi_js_compat::js_format!(
                "convertAndImportMessages: dropped {}",
                JsString::join(dropped, ", ")
            ))?;
        }
        if !stats.sanitized_ids.is_empty() {
            let ids = stats.sanitized_ids.iter().map(|(original, clean)| {
                if original == clean {
                    original.clone()
                } else {
                    pi_js_compat::js_format!("{}→{}", original, clean)
                }
            });
            self.debug(pi_js_compat::js_format!(
                "convertAndImportMessages: sanitized {} tool IDs: {}",
                stats.sanitized_ids.len(),
                JsString::join(ids, ", ")
            ))?;
        }
        Ok(())
    }
    pub(super) fn debug_prompt_blocks(&self, context: &pi_ai::types::Context) -> Result<(), CallbackError> {
        let contents = super::prompt::turn_contents(context)?;
        if contents.is_empty() {
            return Ok(());
        }
        for content in &contents {
            for block in content
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| super::stream::string(b, "type") == "image")
            {
                if !super::prompt::valid_image(block) {
                    self.debug(pi_js_compat::js_format!(
                        "image block missing data or mimeType, skipping: keys={}",
                        JsString::join(block.as_object().into_iter().flat_map(|o| o.keys().cloned()), ",")
                    ))?;
                } else {
                    self.debug(pi_js_compat::js_format!(
                        "image block: mimeType={}, data length={}",
                        super::stream::string(block, "mimeType"),
                        super::stream::string(block, "data").len()
                    ))?;
                }
            }
        }
        let prompt = super::prompt::extract(context)?;
        self.debug(pi_js_compat::js_format!(
            "extractUserPromptBlocks: {} msgs in turn, {} blocks, types={}",
            contents.len(),
            prompt.blocks.len(),
            JsString::join(prompt.blocks.iter().map(|b| super::stream::string(b, "type")), ",")
        ))
    }
    pub(super) fn debug_fresh_query(
        &self,
        launch: &super::process::LaunchOptions,
        context: &pi_ai::types::Context,
        context_files: usize,
    ) -> Result<(), CallbackError> {
        let (prompt, images) = prompt_info(context)?;
        let prompt = if prompt.is_empty() && !images {
            JsString::from("[continue]")
        } else {
            prompt
        };
        self.debug(pi_js_compat::js_format!(
            "provider: fresh query model={} msgs={} tools={} resume={} effort={} ctxFiles={} strictMcp={} prompt={}{}",
            launch.model,
            context.messages.len(),
            context.tools.as_ref().map_or(0, Vec::len),
            launch
                .resume
                .as_deref()
                .map(truncate_session_id)
                .unwrap_or_else(|| "none".into()),
            launch.effort.as_deref().unwrap_or("default"),
            context_files,
            if launch.provider.get("strictMcpConfig").and_then(JsValue::as_bool) == Some(false) {
                "false"
            } else {
                "true"
            },
            prompt.slice(0, 60),
            if images { " [+images]" } else { "" }
        ))
    }
    pub fn debug_session_paths(&self, label: &JsString, cwd: &Path, path: &Path) -> Result<(), CallbackError> {
        let cwd = cwd
            .to_str()
            .ok_or_else(|| CallbackError::new("Invalid Claude working directory"))?;
        let path_text = path
            .to_str()
            .ok_or_else(|| CallbackError::new("Invalid Claude session path"))?;
        let real = pi_js_compat::node_fs::realpath_sync_native(&cwd.into())
            .map_err(|e| e.message)
            .unwrap_or_else(|error| pi_js_compat::js_format!("<failed: {}>", error));
        let stat = std::fs::metadata(path).ok();
        self.debug(pi_js_compat::js_format!("{}: cwd={}", label, cwd))?;
        if real != cwd {
            self.debug(pi_js_compat::js_format!(
                "{}: realpath(cwd)={} (DIFFERS — symlink-resolved path is what CC SDK uses)",
                label,
                real
            ))?;
        }
        self.debug(pi_js_compat::js_format!("{}: jsonlPath={}", label, path_text))?;
        self.debug(pi_js_compat::js_format!(
            "{}: fileExists={}{}",
            label,
            if stat.is_some() { "true" } else { "false" },
            stat.map(|s| format!(" size={}", s.len())).unwrap_or_default()
        ))?;
        self.debug(pi_js_compat::js_format!(
            "{}: env.CLAUDE_CONFIG_DIR={} HOME={}",
            label,
            std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| "(unset)".into()),
            std::env::var("HOME").unwrap_or_else(|_| "(unset)".into())
        ))
    }
    pub fn cli(&self, tag: &str, profile: Option<super::auth_trace::AuthProfile>) -> Result<CliDebug, CallbackError> {
        let seq = self.next_cli.fetch_add(1, Ordering::Relaxed);
        let debug_file = if self.enabled {
            let dir = debug_path()?
                .parent()
                .ok_or_else(|| CallbackError::new("Invalid bridge debug path"))?
                .join("cc-cli-logs");
            std::fs::create_dir_all(&dir).map_err(|e| CallbackError::new(e.to_string()))?;
            let name = timestamp()?.replace([':', '.'], "-");
            let path = dir.join(format!("{name}-{tag}-{seq}.log"));
            self.debug(format!("cli-debug: {tag} #{seq} → {}", path.display()))?;
            Some(path)
        } else {
            None
        };
        Ok(CliDebug {
            logs: self.clone(),
            tag: tag.into(),
            seq,
            debug_file,
            profile,
            pending: Arc::new(std::sync::Mutex::new(JsString::default())),
        })
    }
}
/// The SDK shares one debug log per host even when a launch supplies its own CLI debug file.
pub(super) fn sdk_debug_file(env: &BTreeMap<String, String>) -> Result<Option<&'static Path>, CallbackError> {
    static FILE: OnceLock<Result<Option<PathBuf>, CallbackError>> = OnceLock::new();
    let file = FILE.get_or_init(|| {
        if env.contains_key("DEBUG") {
            initialize_sdk_debug_path(env.get("CLAUDE_CONFIG_DIR").map(String::as_str)).map(Some)
        } else {
            Ok(None)
        }
    });
    file.as_ref().map(Option::as_deref).map_err(Clone::clone)
}

fn initialize_sdk_debug_path(config_dir: Option<&str>) -> Result<PathBuf, CallbackError> {
    use crate::core::tools::unicode::normalize_nfc;
    use crate::utils::paths::node_join;
    let config_dir = match config_dir {
        Some(dir) => dir.into(),
        None => {
            let home = pi_js_compat::node_os::homedir().map_err(|e| CallbackError::new(e.message))?;
            node_join(home, ".claude")
        }
    };
    let dir = node_join(normalize_nfc(&config_dir), "debug");
    let dir = PathBuf::from(encode_node_utf8(&dir));
    let id = pi_ai::utils::random_uuid::random_uuid().map_err(|e| CallbackError::new(e.message))?;
    let path = dir.join(format!("sdk-{id}.txt"));
    writeln!(std::io::stderr().lock(), "SDK debug logs: {}", path.display())
        .map_err(|e| CallbackError::new(e.to_string()))?;
    // SDK vB/Kt announce the path even if creating the directory or writing diagnostics fails.
    let _ = std::fs::create_dir_all(dir);
    Ok(path)
}

pub(super) fn log_sdk_spawn(path: &Path, command: &std::process::Command) {
    let argv = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    append_sdk_debug_line(path, &format!("Spawning Claude Code: {argv}"));
}

pub(super) fn append_sdk_debug_line(path: &Path, message: &str) {
    let Ok(timestamp) = timestamp() else {
        return;
    };
    let entry = format!("{timestamp} {message}\n");
    let _ = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .and_then(|mut file| file.write_all(entry.as_bytes()));
}

#[derive(Clone)]
pub(super) struct CliDebug {
    pub(super) logs: Logs,
    tag: String,
    seq: u64,
    pub debug_file: Option<PathBuf>,
    pub profile: Option<super::auth_trace::AuthProfile>,
    pending: Arc<std::sync::Mutex<JsString>>,
}
impl CliDebug {
    pub fn stderr(&self, text: &str) -> Result<(), CallbackError> {
        if let Some(profile) = &self.profile {
            let mut pending = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let combined = pending.clone() + text;
            let mut lines = combined.split('\n').collect::<Vec<_>>();
            let tail = lines.pop().unwrap_or_default();
            for line in lines {
                let line = if line.ends_with("\r") {
                    line.slice(0, line.len() - 1)
                } else {
                    line
                };
                super::auth_trace::record_failure(profile, &line)?;
            }
            if !tail.is_empty() {
                super::auth_trace::record_failure(profile, &tail)?;
            }
            *pending = tail.slice(tail.len().saturating_sub(4096), tail.len());
        }
        // index.ts:109 `data.split(/\r?\n/)`: a bare CR stays inside the record.
        for line in text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .filter(|line| !line.is_empty())
        {
            self.logs
                .debug(format!("[cli-stderr {}#{}] {line}", self.tag, self.seq))?;
        }
        Ok(())
    }
}
pub(super) fn stop_reason(reason: pi_ai::types::StopReason) -> &'static str {
    match reason {
        pi_ai::types::StopReason::Stop => "stop",
        pi_ai::types::StopReason::Length => "length",
        pi_ai::types::StopReason::ToolUse => "toolUse",
        pi_ai::types::StopReason::Error => "error",
        pi_ai::types::StopReason::Aborted => "aborted",
    }
}
pub(super) fn prompt_info(context: &pi_ai::types::Context) -> Result<(JsString, bool), CallbackError> {
    let prompt = super::prompt::extract(context)?;
    let images = prompt.has_images();
    Ok((prompt.text, images))
}

pub(super) fn append_line(path: &Path, value: &JsValue) -> Result<(), CallbackError> {
    append_text(path, &(js_json::stringify_lossless(value) + "\n"))
}
fn append_text(path: &Path, text: &str) -> Result<(), CallbackError> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| CallbackError::new(e.to_string()))?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|e| CallbackError::new(e.to_string()))
}
fn append_debug(path: &Path, module: &str, time: &str, message: &JsString) -> Result<(), CallbackError> {
    append_text(
        path,
        &format!("[{time}] [{module}] {}\n", js_json::encode_node_utf8(message)),
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    fn parse_json_lines(text: &str) -> Vec<JsValue> {
        text.lines()
            .map(|line| js_json::parse_lossless(line).unwrap())
            .collect()
    }

    fn normalized_records(text: &str, field: &str, value: &str, module_id: Option<&str>) -> Vec<JsValue> {
        parse_json_lines(text)
            .into_iter()
            .filter(|record| {
                record
                    .get(field)
                    .and_then(JsValue::as_string)
                    .is_some_and(|v| v == value)
                    && module_id.is_none_or(|id| {
                        record
                            .get("moduleInstanceId")
                            .and_then(JsValue::as_string)
                            .is_some_and(|v| v == id)
                    })
            })
            .map(|mut record| {
                if let JsValue::Object(fields) = &mut record {
                    fields.shift_remove("ts");
                    fields.shift_remove("timestamp");
                    fields.shift_remove("pid");
                    fields.shift_remove("moduleInstanceId");
                }
                record
            })
            .collect()
    }

    fn normalized_debug_messages(text: &str, module_id: &str) -> Vec<String> {
        text.lines()
            .filter_map(|line| {
                let (_, remainder) = line.split_once("] [")?;
                let (line_module, message) = remainder.split_once("] ")?;
                if line_module != module_id {
                    return None;
                }
                let message = if let Some((prefix, _)) = message.split_once(" → ") {
                    format!("{prefix} → <path>")
                } else if let Some((prefix, _)) = message.split_once(" (see ") {
                    format!("{prefix} (see <path>)")
                } else {
                    message.to_owned()
                };
                Some(message)
            })
            .collect()
    }

    #[test]
    fn claude_bridge_diagnostics_and_cli_debug_match_frozen_typescript() {
        use std::sync::atomic::AtomicU64;

        let dir = tempfile::tempdir().unwrap();
        let source_agent = dir.path().join("source-agent");
        let home = dir.path().join("home");
        let profile = super::super::auth_trace::AuthProfile {
            home: home.clone(),
            name: "logging-fixture".into(),
        };
        let mut data = JsObject::new();
        data.insert("kind".into(), JsValue::String("fixture".into()));
        data.insert("count".into(), JsValue::Number(3.0));
        let stderr_chunks = ["OAuth invalid_grant status=401\r\nsecond line\n", "partial"];

        let mut oracle = super::super::oracle_test_support::Oracle::spawn(
            "claude-bridge-logging-oracle.ts",
            "packages/coding-agent/extensions/claude-bridge/src",
        );
        let source = oracle.request(&JsValue::object([
            ("id", JsValue::String("diagnostics".into())),
            ("kind", JsValue::String("diagnostics".into())),
            ("agentDir", JsValue::String(source_agent.to_str().unwrap().into())),
            (
                "profile",
                JsValue::object([
                    ("home", JsValue::String(home.to_str().unwrap().into())),
                    ("name", JsValue::String(profile.name.clone().into())),
                ]),
            ),
            ("debug", JsValue::Bool(true)),
            ("message", JsValue::String("fixture debug".into())),
            ("label", JsValue::String("fixture-diag".into())),
            ("data", JsValue::Object(data.clone())),
            ("tag", JsValue::String("provider".into())),
            (
                "stderrChunks",
                JsValue::Array(
                    stderr_chunks
                        .iter()
                        .map(|chunk| JsValue::String((*chunk).into()))
                        .collect(),
                ),
            ),
        ]));
        let source_result = source.get("result").expect("frozen diagnostics response");
        let source_debug = source_result["debugLog"].as_string().unwrap().to_utf8().unwrap();
        let source_diag = source_result["diagLog"].as_string().unwrap().to_utf8().unwrap();
        let source_auth = source_result["authLog"].as_string().unwrap().to_utf8().unwrap();
        let source_module_id = parse_json_lines(&source_diag)[0]["moduleInstanceId"]
            .as_string()
            .unwrap()
            .to_utf8()
            .unwrap();

        let logs = Logs {
            module_id: "rust-fixture".into(),
            enabled: true,
            next_cli: Arc::new(AtomicU64::new(1)),
        };
        logs.debug("fixture debug").unwrap();
        logs.diag("fixture-diag", data).unwrap();
        let cli = logs.cli("provider", Some(profile.clone())).unwrap();
        let native_cli_file = cli.debug_file.clone().expect("debug mode supplies CLI log path");
        for chunk in stderr_chunks {
            cli.stderr(chunk).unwrap();
        }

        let native_debug = std::fs::read_to_string(debug_path().unwrap()).unwrap();
        let native_diag = std::fs::read_to_string(agent_dir().unwrap().join("claude-bridge-diag.log")).unwrap();
        let native_auth = std::fs::read_to_string(agent_dir().unwrap().join("claude-bridge-auth.jsonl")).unwrap();
        assert_eq!(
            normalized_debug_messages(&native_debug, "rust-fixture"),
            normalized_debug_messages(&source_debug, &source_module_id)
        );
        assert_eq!(
            normalized_records(&native_diag, "label", "fixture-diag", Some("rust-fixture")),
            normalized_records(&source_diag, "label", "fixture-diag", Some(&source_module_id))
        );
        assert_eq!(
            normalized_records(&native_auth, "profile", &profile.name, None),
            normalized_records(&source_auth, "profile", &profile.name, None)
        );

        let source_options = &source_result["options"];
        assert_eq!(source_options.get("debug"), Some(&JsValue::Bool(true)));
        let source_cli_file = source_options["debugFile"].as_string().unwrap().to_utf8().unwrap();
        let source_name = std::path::Path::new(&source_cli_file)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        let native_name = native_cli_file.file_name().unwrap().to_str().unwrap();
        assert!(source_name.ends_with("-provider-1.log"));
        assert!(native_name.ends_with("-provider-1.log"));
        assert_eq!(source_name.len(), native_name.len());
    }

    #[test]
    fn claude_bridge_debug_log_keeps_source_prefix_and_node_utf8_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bridge.log");
        let message = JsString::from_utf16(vec![65, 0xd800]);
        append_debug(&path, "abc123", "2026-10-25T12:00:00.000Z", &message).unwrap();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "[2026-10-25T12:00:00.000Z] [abc123] A�\n"
        );
    }
}
