//! Differential test for `migrations.ts` against fixture agent directories.

use crate::shared_oracle as oracle;

use std::fs;
use std::path::{Path, PathBuf};

use oracle::TsOracle;
use std::cell::RefCell;

use pi_coding_agent::migrations::{MigrationOutput, run_migrations_with};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use tempfile::TempDir;

#[derive(Default)]
struct RecordingOutput(RefCell<Vec<String>>);

impl MigrationOutput for RecordingOutput {
    fn line(&self, text: &JsString) {
        self.0.borrow_mut().push(text.to_utf8_lossy());
    }
}

#[cfg(unix)]
#[test]
fn blocked_project_commands_rename_warns_with_both_paths_in_node_fs_error() {
    use std::os::unix::fs::PermissionsExt;

    use pi_coding_agent::utils::chalk::Chalk;

    if rustix::process::geteuid().is_root() {
        return;
    }
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project");
    let config_dir = project.join(".pi");
    let commands = config_dir.join("commands");
    let prompts = config_dir.join("prompts");
    fs::create_dir_all(&commands).unwrap();
    fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o555)).unwrap();

    let output = RecordingOutput::default();
    let result = run_migrations_with(
        temp.path(),
        &temp.path().join("bin"),
        &project.to_str().unwrap().into(),
        &output,
    );
    fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o755)).unwrap();
    result.unwrap();

    let warning = format!(
        "Warning: Could not migrate Project commands/ to prompts/: EACCES: permission denied, rename '{}' -> '{}'",
        commands.display(),
        prompts.display()
    );
    assert_eq!(output.0.into_inner(), [Chalk::stdout().yellow(warning).to_utf8_lossy()]);
    assert!(commands.is_dir());
    assert!(!prompts.exists());
}

fn write(root: &Path, relative: &str, contents: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn snapshot(root: &Path) -> Vec<Value> {
    let mut entries = Vec::new();
    collect_entries(root, root, &mut entries);
    entries
}

fn collect_entries(root: &Path, dir: &Path, entries: &mut Vec<Value>) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = read_dir.filter_map(Result::ok).map(|entry| entry.path()).collect();
    // Directory entry order is filesystem-dependent; snapshots are compared sorted.
    paths.sort();
    for path in paths {
        let relative = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        let metadata = fs::metadata(&path).unwrap();
        if metadata.is_dir() {
            entries.push(json!({"path": relative, "kind": "dir"}));
            collect_entries(root, &path, entries);
        } else if metadata.is_file() {
            entries.push(json!({
                "path": relative,
                "kind": "file",
                "contents": pi_js_compat::base64::buffer_to_base64(&fs::read(&path).unwrap()),
            }));
        }
    }
}

fn run_case(name: &str, files: &[(&str, &str)]) {
    let temp = TempDir::new().unwrap();
    let oracle_agent = temp.path().join("oracle-agent");
    let oracle_cwd = temp.path().join("oracle-project");
    let rust_agent = temp.path().join("rust-agent");
    let rust_cwd = temp.path().join("rust-project");
    for dir in [&oracle_agent, &oracle_cwd, &rust_agent, &rust_cwd] {
        fs::create_dir_all(dir).unwrap();
    }
    for (relative, contents) in files {
        write(&oracle_agent, relative, contents);
        write(&rust_agent, relative, contents);
    }

    let mut oracle = TsOracle::spawn_with_environment(
        "migrations-oracle.ts",
        "packages/coding-agent/src/migrations.ts",
        &[("PI_CODING_AGENT_DIR", oracle_agent.clone().into_os_string())],
    );
    let response = oracle.request(&json!({
        "id": name,
        "cwd": oracle_cwd.to_string_lossy(),
        "roots": [oracle_agent.to_string_lossy(), oracle_cwd.join(".pi").to_string_lossy()],
    }));
    assert_eq!(response["ok"], true, "oracle failed for {name}: {response}");

    let output_sink = RecordingOutput::default();
    let result = run_migrations_with(
        &rust_agent,
        &rust_agent.join("bin"),
        &JsString::from(rust_cwd.to_str().unwrap()),
        &output_sink,
    )
    .unwrap();
    let output = &response["output"];
    assert_eq!(
        output["migratedAuthProviders"],
        json!(result.migrated_auth_providers),
        "provider list differs for {name}"
    );
    assert_eq!(
        output["deprecationWarnings"],
        json!(result.deprecation_warnings),
        "warnings differ for {name}"
    );
    assert_eq!(
        output["consoleLog"],
        json!(output_sink.0.borrow().clone()),
        "console output differs for {name}"
    );
    assert_eq!(
        output["trees"][0]["entries"],
        json!(snapshot(&rust_agent)),
        "agent tree differs for {name}"
    );
    assert_eq!(
        output["trees"][1]["entries"],
        json!(snapshot(&rust_cwd.join(".pi"))),
        "project tree differs for {name}"
    );
}

#[cfg(unix)]
#[test]
fn auth_write_failure_preserves_legacy_credentials_for_retry() {
    use std::os::unix::fs::PermissionsExt;

    fn seed(agent: &Path, cwd: &Path, auth_mode: u32) {
        if agent.exists() {
            fs::remove_dir_all(agent).unwrap();
        }
        let project_data = cwd.join(".pi");
        if project_data.exists() {
            fs::remove_dir_all(project_data).unwrap();
        }
        fs::create_dir_all(agent).unwrap();
        fs::create_dir_all(cwd).unwrap();
        let auth = agent.join("auth.json");
        fs::write(&auth, "{}").unwrap();
        fs::write(agent.join("oauth.json"), r#"{"openai-codex":{"access":"legacy"}}"#).unwrap();
        fs::write(agent.join("settings.json"), r#"{"apiKeys":{"openai":"openai-key"}}"#).unwrap();
        fs::set_permissions(&auth, fs::Permissions::from_mode(auth_mode)).unwrap();
    }

    let temp = TempDir::new().unwrap();
    let agent = temp.path().join("agent");
    let cwd = temp.path().join("project");
    seed(&agent, &cwd, 0o400);

    let mut oracle = TsOracle::spawn_with_environment(
        "migrations-oracle.ts",
        "packages/coding-agent/src/migrations.ts",
        &[("PI_CODING_AGENT_DIR", agent.clone().into_os_string())],
    );
    let request = |id| {
        json!({
            "id": id,
            "cwd": cwd.to_string_lossy(),
            "roots": [agent.to_string_lossy(), cwd.join(".pi").to_string_lossy()]
        })
    };
    let source_failure = oracle.request(&request("auth-write-failure"));
    assert_eq!(source_failure["ok"], false);
    assert!(source_failure["error"]["message"].as_str().unwrap().contains("EACCES"));

    let cwd_text = JsString::from(cwd.to_str().unwrap());
    let rust_failure =
        run_migrations_with(&agent, &agent.join("bin"), &cwd_text, &RecordingOutput::default()).unwrap_err();
    assert_eq!(source_failure["error"]["name"].as_str(), Some(rust_failure.label()));
    let rust_message = rust_failure.message().to_utf8_lossy();
    assert_eq!(source_failure["error"]["message"].as_str(), Some(rust_message.as_ref()));
    assert!(agent.join("oauth.json").exists());
    assert!(!agent.join("oauth.json.migrated").exists());
    assert_eq!(
        fs::read_to_string(agent.join("settings.json")).unwrap(),
        r#"{"apiKeys":{"openai":"openai-key"}}"#
    );
    assert_eq!(fs::read_to_string(agent.join("auth.json")).unwrap(), "{}");

    seed(&agent, &cwd, 0o600);
    let output_sink = RecordingOutput::default();
    let rust = run_migrations_with(&agent, &agent.join("bin"), &cwd_text, &output_sink).unwrap();
    let rust_agent_tree = snapshot(&agent);
    let rust_project_tree = snapshot(&cwd.join(".pi"));

    seed(&agent, &cwd, 0o600);
    let source_success = oracle.request(&request("auth-write-retry"));
    assert_eq!(source_success["ok"], true, "source retry failed: {source_success}");
    let output = &source_success["output"];
    assert_eq!(output["migratedAuthProviders"], json!(rust.migrated_auth_providers));
    assert_eq!(output["deprecationWarnings"], json!(rust.deprecation_warnings));
    assert_eq!(output["consoleLog"], json!(output_sink.0.borrow().clone()));
    assert_eq!(output["trees"][0]["entries"], json!(rust_agent_tree));
    assert_eq!(output["trees"][1]["entries"], json!(rust_project_tree));
}

#[test]
fn differential_empty_agent_directory() {
    run_case("empty", &[]);
}

#[test]
fn differential_oauth_and_settings_api_keys() {
    run_case(
        "auth",
        &[
            ("oauth.json", r#"{"anthropic":{"refresh":"r1","access":"a1"},"bad":7}"#),
            (
                "settings.json",
                r#"{"theme":"dark","apiKeys":{"openai":"sk-1","skipped":false},"packages":["npm:x"]}"#,
            ),
        ],
    );
}

#[test]
fn differential_existing_auth_wins() {
    run_case(
        "existing-auth",
        &[
            ("auth.json", r#"{"anthropic":{"type":"api_key","key":"keep"}}"#),
            (
                "oauth.json",
                r#"{"anthropic":{"refresh":"n"},"openai":{"refresh":"o"}}"#,
            ),
        ],
    );
}

#[test]
fn differential_invalid_auth_json() {
    run_case(
        "invalid-auth",
        &[
            ("auth.json", "{broken"),
            ("oauth.json", r#"{"openai":{"refresh":"r"}}"#),
        ],
    );
}

#[test]
fn differential_agent_root_sessions() {
    run_case(
        "sessions",
        &[
            (
                "2026-01-01T00-00-00.jsonl",
                "{\"type\":\"session\",\"cwd\":\"/work/app\",\"version\":3}\n{\"type\":\"message\"}\n",
            ),
            ("not-session.jsonl", "{\"type\":\"message\"}\n"),
            ("blank.jsonl", "\n"),
            ("number-cwd.jsonl", "{\"type\":\"session\",\"cwd\":42}\n"),
            ("object-cwd.jsonl", "{\"type\":\"session\",\"cwd\":{}}\n"),
            ("array-cwd.jsonl", "{\"type\":\"session\",\"cwd\":[]}\n"),
            ("null-cwd.jsonl", "{\"type\":\"session\",\"cwd\":null}\n"),
            ("empty-cwd.jsonl", "{\"type\":\"session\",\"cwd\":\"\"}\n"),
            ("nested/data.jsonl", "{\"type\":\"session\",\"cwd\":\"/nested\"}\n"),
        ],
    );
}

#[test]
fn differential_tools_to_bin() {
    run_case(
        "tools",
        &[
            ("tools/fd", "fd"),
            ("tools/rg", "rg"),
            ("tools/fd.exe", "fdw"),
            ("tools/keep.txt", "k"),
        ],
    );
}

#[test]
fn differential_keybindings_migration() {
    run_case(
        "keybindings",
        &[(
            "keybindings.json",
            r#"{"submit":"enter","cursorUp":["k","up"],"tui.editor.cursorDown":"j","custom.binding":"x"}"#,
        )],
    );
}

#[test]
fn differential_commands_to_prompts_and_warnings() {
    run_case(
        "commands",
        &[
            ("commands/a.md", "a"),
            ("hooks/h.ts", "h"),
            ("tools/custom.ts", "c"),
            ("tools/.DS_Store", "x"),
        ],
    );
}
