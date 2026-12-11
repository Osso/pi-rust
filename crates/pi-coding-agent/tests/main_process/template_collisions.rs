//! Prompt templates named like a built-in or skill command are skipped in every mode
//! (user decision 2026-12-11, QA r142 EDW F2/F3).

use super::*;

fn write_template(fixture: &Fixture, file_name: &str, body: &str) -> PathBuf {
    let prompts = fixture.agent_dir.join("prompts");
    std::fs::create_dir_all(&prompts).expect("prompts directory");
    let path = prompts.join(file_name);
    std::fs::write(&path, format!("---\ndescription: tpl\n---\n{body}\n")).expect("template");
    path
}

/// The text blocks of the last user message in an OpenAI chat-completions request.
fn last_user_text(request: &[u8]) -> Vec<String> {
    let request: Value = serde_json::from_slice(request).expect("provider request JSON");
    let user = request["messages"]
        .as_array()
        .expect("request messages")
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .expect("user message")
        .clone();
    let blocks = user["content"].as_array().expect("user content blocks");
    blocks
        .iter()
        .map(|block| block["text"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn print_skips_template_named_like_builtin_and_warns() {
    let fixture = fixture();
    let (port, requests) = spawn_sse_capture_server();
    write_models(&fixture, port);
    let template = write_template(&fixture, "compact.md", "TEMPLATE-COMPACT $@");
    let args = [
        "-p",
        "--no-session",
        "--no-supervisor",
        "--model",
        "demo/demo-model",
        "--api-key",
        "test",
        "/compact now",
    ];
    let output = run_rust(&fixture, &args);
    assert_eq!(output.code, 0, "{}", output.stderr);
    let request = requests.recv_timeout(Duration::from_secs(5)).expect("provider request");
    assert_eq!(last_user_text(&request), ["/compact now"]);
    let warnings: Vec<&str> = output
        .stderr
        .lines()
        .filter(|line| line.starts_with("Warning:"))
        .collect();
    let warning = format!(
        "Warning: name \"/compact\" collision with built-in command: {}",
        template.display()
    );
    assert_eq!(warnings, [warning.as_str()], "{}", output.stderr);
}

#[test]
fn rpc_get_commands_lists_skill_once_when_template_has_its_name() {
    let fixture = fixture();
    let skill_dir = fixture.agent_dir.join("skills/alpha");
    std::fs::create_dir_all(&skill_dir).expect("skill directory");
    let skill = skill_dir.join("SKILL.md");
    std::fs::write(&skill, "---\nname: alpha\ndescription: Alpha skill.\n---\nBody\n").expect("skill");
    let template = write_template(&fixture, "skill:alpha.md", "TEMPLATE-ALPHA");
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    command.args(["--mode", "rpc", "--offline", "--no-session", "--no-supervisor"]);
    let mut process = spawn_rpc_command(&fixture, command);
    process.send(serde_json::json!({"id": "commands", "type": "get_commands"}));
    let response = process.response("commands");
    let alpha: Vec<&Value> = response["data"]["commands"]
        .as_array()
        .unwrap_or_else(|| panic!("{response}"))
        .iter()
        .filter(|command| command["name"] == "skill:alpha")
        .collect();
    assert_eq!(alpha.len(), 1, "{response}");
    assert_eq!(alpha[0]["source"], "skill");
    let stderr = process.terminate_and_read_stderr();
    let warning = format!(
        "Warning: name \"/skill:alpha\" collision with skill {}: {}\n",
        skill.display(),
        template.display()
    );
    assert_eq!(stderr, warning);
}
