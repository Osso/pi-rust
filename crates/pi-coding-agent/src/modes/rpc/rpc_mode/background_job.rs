//! `backgroundJob` payload for detached Bash/Pyrun agents in RPC `get_agent_messages`.
//!
//! Detached jobs have no transcript, so desktop clients cannot show their
//! command or output from `messages`. The runtime reads the job artifacts
//! named by the snapshot's `result.fileRefs` and sends them inline.

use std::io::{Read, Seek, SeekFrom};

use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, parse_lossless};

use crate::core::multi_agent_store::{AgentFileReference, AgentSnapshot};

/// Maximum output bytes sent for a background job; the same tail rule and
/// prefix as the TUI live-agent log preview (`MAX_AGENT_LOG_VIEW_BYTES`).
/// That constant is private to the interactive crate, so it is restated here.
const MAX_BACKGROUND_JOB_OUTPUT_BYTES: usize = 64 * 1024;
/// A Pyrun output file has JSON records, which need more space than the text that they contain.
const MAX_PYRUN_RECORD_BYTES: usize = 4 * 1024 * 1024;

pub(super) fn background_job_value(agent: &AgentSnapshot) -> Option<JsValue> {
    let refs = agent.result.as_ref()?.file_refs.as_deref()?;
    if let Some(output_ref) = find_ref(refs, "Pyrun output") {
        return Some(pyrun_job(refs, output_ref));
    }
    let output_ref = find_ref(refs, "Bash output")?;
    Some(bash_job(output_ref))
}

fn find_ref<'a>(refs: &'a [AgentFileReference], label: &str) -> Option<&'a AgentFileReference> {
    refs.iter()
        .find(|file_ref| file_ref.label.as_ref().is_some_and(|value| value == label))
}

fn pyrun_job(refs: &[AgentFileReference], output_ref: &AgentFileReference) -> JsValue {
    let command = find_ref(refs, "Pyrun script").and_then(|script| read_text_file(&script.path));
    let output = read_tail(&output_ref.path, MAX_PYRUN_RECORD_BYTES).map_or_else(String::new, |tail| {
        cap_output(&decode_pyrun_output(&tail.text), tail.is_partial)
    });
    job_value("pyrun_eval", command, output)
}

fn bash_job(output_ref: &AgentFileReference) -> JsValue {
    let command = bash_command(&output_ref.path);
    let output = read_tail(&output_ref.path, MAX_BACKGROUND_JOB_OUTPUT_BYTES)
        .map_or_else(String::new, |tail| cap_output(&tail.text, tail.is_partial));
    job_value("bash", command, output)
}

fn job_value(tool_name: &str, command: Option<String>, output: String) -> JsValue {
    if let Some(command) = command {
        pi_js_compat::js_json!({
            "toolName": tool_name,
            "command": command,
            "output": output,
        })
    } else {
        pi_js_compat::js_json!({
            "toolName": tool_name,
            "output": output,
        })
    }
}

fn bash_command(output_path: &JsString) -> Option<String> {
    let output_path = encode_node_utf8(output_path);
    let directory = std::path::Path::new(&output_path).parent()?;
    let launch_path = directory.join("launch.json");
    let text = std::fs::read_to_string(launch_path).ok()?;
    let launch = parse_lossless(&*text).ok()?;
    let args = launch.get("args")?.as_array()?;
    if args.len() != 2 || args[0].as_string().is_none_or(|value| value != "-c") {
        return None;
    }
    Some(args[1].as_string()?.to_utf8_lossy())
}

fn decode_pyrun_output(text: &str) -> String {
    let mut output = String::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let Ok(record) = parse_lossless(line) else {
            continue;
        };
        append_pyrun_record(&record, &mut output);
    }
    output
}

fn append_pyrun_record(record: &JsValue, output: &mut String) {
    match record.get("kind").and_then(JsValue::as_string) {
        Some(kind) if kind == "progress" => {
            let update = record.get("update");
            let is_console = update.and_then(|value| value.get("type")).and_then(JsValue::as_string)
                == Some(&JsString::from("console"));
            if is_console && let Some(text) = update.and_then(|value| value.get("text")).and_then(JsValue::as_string) {
                output.push_str(&text.to_utf8_lossy());
            }
        }
        Some(kind) if kind == "truncation" => {
            if let Some(message) = record.get("message").and_then(JsValue::as_string) {
                if !output.is_empty() && !output.ends_with('\n') {
                    output.push('\n');
                }
                output.push_str(&message.to_utf8_lossy());
                output.push('\n');
            }
        }
        _ => {}
    }
}

fn read_text_file(path: &JsString) -> Option<String> {
    let bytes = std::fs::read(encode_node_utf8(path)).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

struct FileTail {
    text: String,
    is_partial: bool,
}

/// Reads only the end of a file: a job log can have several GiB.
fn read_tail(path: &JsString, limit: usize) -> Option<FileTail> {
    let mut file = std::fs::File::open(encode_node_utf8(path)).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(limit as u64);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes).ok()?;
    let is_partial = start > 0;
    let is_continuation = |byte: &u8| is_partial && byte & 0b1100_0000 == 0b1000_0000;
    let cut_character = bytes.iter().take(3).take_while(|byte| is_continuation(byte)).count();
    Some(FileTail {
        text: String::from_utf8_lossy(&bytes[cut_character..]).into_owned(),
        is_partial,
    })
}

fn cap_output(text: &str, is_partial: bool) -> String {
    if !is_partial && text.len() <= MAX_BACKGROUND_JOB_OUTPUT_BYTES {
        return text.to_owned();
    }
    let mut start = text.len().saturating_sub(MAX_BACKGROUND_JOB_OUTPUT_BYTES);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    format!(
        "[Showing last {} bytes]\n{}",
        MAX_BACKGROUND_JOB_OUTPUT_BYTES,
        &text[start..]
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use pi_js_compat::js_json::{JsObject, JsString, JsValue};

    use super::*;
    use crate::core::multi_agent_store::{
        AgentFileReference, AgentLifecycle, AgentPermission, AgentResult, MultiAgentStore,
    };

    fn file_ref(path: &std::path::Path, label: &str) -> AgentFileReference {
        AgentFileReference {
            path: JsString::from(path.display().to_string()),
            label: Some(JsString::from(label)),
        }
    }

    fn job_snapshot(id: JsString, refs: Option<Vec<AgentFileReference>>) -> AgentSnapshot {
        AgentSnapshot {
            key_order: Vec::new(),
            copy_extras: Vec::new(),
            id,
            parent_id: Some("root".into()),
            display_name: "Pyrun evaluation".into(),
            agent_type: "background".into(),
            origin: None,
            lifecycle: AgentLifecycle::Running,
            revision: 1,
            created_at: "2026-11-27T00:00:00.000Z".into(),
            updated_at: "2026-11-27T00:00:00.000Z".into(),
            cwd: "/repo".into(),
            model: None,
            account: None,
            permission: AgentPermission {
                policy: "on-request".into(),
                inherited_from: None,
                narrowed: true,
            },
            network_access: None,
            slot: None,
            transcript: None,
            event_stream: None,
            worker: None,
            detached: None,
            current_activity: None,
            last_activity: None,
            result: refs.map(|file_refs| AgentResult {
                duration_ms: None,
                file_refs: Some(file_refs),
                summary: None,
                tool_call_id: None,
            }),
            error: None,
            extra: JsObject::new(),
        }
    }

    fn store_with_refs(refs: Option<Vec<AgentFileReference>>) -> (Arc<MultiAgentStore>, JsString) {
        let store = Arc::new(MultiAgentStore::new(Default::default()));
        let id = store
            .allocate_agent_id_for_lifecycle_coordinator("background")
            .expect("agent id");
        store
            .publish_lifecycle_coordinator_snapshot(&job_snapshot(id.clone(), refs))
            .expect("publish snapshot");
        (store, id)
    }

    async fn get_messages(store: Arc<MultiAgentStore>, id: &JsString) -> JsValue {
        let controls = super::super::RpcAgentControls {
            store,
            child_sessions: super::super::ChildSessions::default(),
            steer_multi_agent: None,
            wake_wait_agents_after_steering: None,
        };
        super::super::agents::dispatch_agent_command(
            Some(&controls),
            &"main".into(),
            &"sessions".into(),
            &pi_js_compat::js_json!({"id":"m","type":"get_agent_messages","agentId":id.clone()}),
            "get_agent_messages",
        )
        .await
        .expect("messages command")
        .expect("response")
    }

    #[tokio::test]
    async fn pyrun_background_job_reports_script_and_console_output() {
        let root = tempfile::tempdir().expect("temporary root");
        let dir = root.path().join("job");
        std::fs::create_dir_all(&dir).expect("job directory");
        let script = dir.join("script.py");
        std::fs::write(&script, "print('hi')\n").expect("script file");
        let output = dir.join("output.log");
        let lines = [
            r#"{"kind":"progress","update":{"type":"console","stream":"stdout","text":"hello\n"}}"#,
            r#"{"kind":"progress","update":{"type":"console","text":"world"}}"#,
            r#"{"kind":"progress","update":{"type":"thinking","text":"skip me"}}"#,
            r#"{"kind":"truncation","message":"Middle progress records omitted from capped Pyrun output."}"#,
            r#"{"kind":"result","result":{"type":"undefined"}}"#,
        ];
        std::fs::write(&output, format!("{}\n", lines.join("\n"))).expect("output log");

        let (store, id) = store_with_refs(Some(vec![
            file_ref(&script, "Pyrun script"),
            file_ref(&output, "Pyrun output"),
        ]));
        let response = get_messages(store, &id).await;

        assert_eq!(response["success"], JsValue::Bool(true));
        assert_eq!(response["data"]["messages"], pi_js_compat::js_json!([]));
        assert_eq!(
            response["data"]["backgroundJob"],
            pi_js_compat::js_json!({
                "toolName": "pyrun_eval",
                "command": "print('hi')\n",
                "output": "hello\nworld\nMiddle progress records omitted from capped Pyrun output.\n"
            })
        );
    }

    #[tokio::test]
    async fn bash_background_job_reports_launch_command_and_output() {
        let root = tempfile::tempdir().expect("temporary root");
        let dir = root.path().join("job");
        std::fs::create_dir_all(&dir).expect("job directory");
        std::fs::write(dir.join("launch.json"), r#"{"args":["-c","echo hi && sleep 1"]}"#).expect("launch file");
        let output = dir.join("output.log");
        std::fs::write(&output, "hi\n").expect("output log");

        let (store, id) = store_with_refs(Some(vec![file_ref(&output, "Bash output")]));
        let response = get_messages(store, &id).await;

        assert_eq!(response["success"], JsValue::Bool(true));
        assert_eq!(response["data"]["messages"], pi_js_compat::js_json!([]));
        assert_eq!(
            response["data"]["backgroundJob"],
            pi_js_compat::js_json!({
                "toolName": "bash",
                "command": "echo hi && sleep 1",
                "output": "hi\n"
            })
        );
    }

    #[tokio::test]
    async fn background_job_output_is_capped_to_the_last_64_kib_on_a_char_boundary() {
        let root = tempfile::tempdir().expect("temporary root");
        let dir = root.path().join("job");
        std::fs::create_dir_all(&dir).expect("job directory");
        let output = dir.join("output.log");
        // 30_000 three-byte chars = 90_000 bytes; the 64 KiB cut at byte 24_464
        // falls inside a char and must advance to the next boundary at 24_465.
        std::fs::write(&output, "€".repeat(30_000)).expect("output log");

        let (store, id) = store_with_refs(Some(vec![file_ref(&output, "Bash output")]));
        let response = get_messages(store, &id).await;

        assert_eq!(
            response["data"]["backgroundJob"],
            pi_js_compat::js_json!({
                "toolName": "bash",
                "output": format!("[Showing last 65536 bytes]\n{}", "€".repeat(21_845))
            })
        );
    }

    #[tokio::test]
    async fn pyrun_background_job_shows_the_end_of_a_large_record_file() {
        let root = tempfile::tempdir().expect("temporary root");
        let output = root.path().join("output.log");
        let record =
            |text: &str| format!(r#"{{"kind":"progress","update":{{"type":"console","text":"{text}"}}}}"#) + "\n";
        let filler = record(&"x".repeat(1_000));
        std::fs::write(&output, filler.repeat(5_000) + &record("the end")).expect("output log");

        let (store, id) = store_with_refs(Some(vec![file_ref(&output, "Pyrun output")]));
        let response = get_messages(store, &id).await;
        let shown = response["data"]["backgroundJob"]["output"]
            .as_string()
            .expect("output")
            .to_utf8_lossy();
        assert!(shown.starts_with("[Showing last 65536 bytes]\nxxx") && shown.ends_with("xthe end"));
    }

    #[tokio::test]
    async fn agent_without_output_ref_has_no_background_job() {
        let (store, id) = store_with_refs(None);
        let response = get_messages(store, &id).await;

        assert_eq!(response["data"]["messages"], pi_js_compat::js_json!([]));
        assert!(response["data"].get("backgroundJob").is_none());
    }
}
