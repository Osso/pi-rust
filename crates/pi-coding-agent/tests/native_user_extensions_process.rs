//! Real `pi` startup with the user's settings shape: package entries and an
//! auto-discovered extension file resolve to native ports.

use std::path::Path;
use std::process::Command;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
    std::fs::write(path, text).expect("fixture file");
}

/// A fake (never sent) Claude subscription login for the default bridge account.
const BRIDGE_LOGIN: &str = r#"{"claude-bridge:default":{"type":"oauth","refresh":"fixture-refresh","access":"fixture-access","expires":4000000000000}}"#;

fn run_pi(agent: &Path, temp: &Path, args: &[&str]) -> (i32, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(args)
        .current_dir(temp)
        // No ambient provider keys: availability comes only from the fixtures.
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", temp)
        .env("PI_CODING_AGENT_DIR", agent)
        .env("PI_CODING_AGENT_STATE_DIR", temp.join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .output()
        .expect("pi runs");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8(output.stdout).expect("utf-8 stdout"),
        String::from_utf8(output.stderr).expect("utf-8 stderr"),
    )
}

/// QA r144 EEB-1: claude-bridge counts as configured only with a stored
/// `claude-bridge:<account>` login, not through a placeholder provider key.
#[test]
fn claude_bridge_models_are_available_only_with_a_stored_login() {
    let temp = tempfile::tempdir().unwrap();
    let agent = temp.path().join("agent");
    std::fs::create_dir_all(&agent).unwrap();
    let (code, stdout, stderr) = run_pi(&agent, temp.path(), &["--list-models", "claude-bridge"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stdout.contains("claude-opus-5-5"), "{stdout}");

    write(&agent.join("auth.json"), BRIDGE_LOGIN);
    let (code, stdout, stderr) = run_pi(&agent, temp.path(), &["--list-models", "claude-bridge"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("claude-opus-5-5"), "{stdout}");
}

/// QA r144 EEB-1: a new session whose default model has no usable key reports
/// that, instead of silently selecting claude-bridge without a login.
#[test]
fn new_session_with_unusable_default_does_not_fall_back_to_claude_bridge() {
    let temp = tempfile::tempdir().unwrap();
    let agent = temp.path().join("agent");
    write(
        &agent.join("models.json"),
        r#"{"providers":{"mock":{"baseUrl":"http://127.0.0.1:9","api":"openai-completions","apiKey":"$EEB_MISSING","models":[{"id":"mock-a"}]}}}"#,
    );
    write(
        &agent.join("settings.json"),
        r#"{"defaultProvider":"mock","defaultModel":"mock-a"}"#,
    );
    let (code, _, stderr) = run_pi(&agent, temp.path(), &["-p", "--no-session", "hi"]);
    assert_eq!(code, 1, "{stderr}");
    assert!(!stderr.contains("claude-bridge"), "{stderr}");
    assert!(stderr.contains("No models available."), "{stderr}");

    let (code, _, stderr) = run_pi(
        &agent,
        temp.path(),
        &["-p", "--no-session", "--model", "claude-bridge/claude-opus-5-5", "hi"],
    );
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("No API key found for claude-bridge:default."),
        "an explicit bridge model names the login to create: {stderr}"
    );
}

fn run_startup(agent: &Path, temp: &Path) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args([
            "-p",
            "hi",
            "--provider",
            "startup-fixture-missing",
            "--model",
            "missing",
        ])
        .current_dir(temp)
        .env("HOME", temp)
        .env("PI_CODING_AGENT_DIR", agent)
        .env("PI_CODING_AGENT_STATE_DIR", temp.join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .output()
        .expect("pi runs");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8(output.stderr).expect("utf-8 stderr"),
    )
}

#[test]
fn bug_hunt_addons_load_together_with_the_normal_extension_set() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    let agent = temp.path().join("agent");
    write(&root.join("package.json"), r#"{"name":"pi-monorepo"}"#);
    let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
    for file in ["prompt-url-widget.ts", "redraws.ts", "tps.ts"] {
        let path = root.join(".pi/extensions").join(file);
        write(&path, "export default function () {}\n");
        command.arg("-e").arg(path);
    }
    write(&agent.join("extensions/lt-watch.ts"), "export default function () {}\n");
    write(&agent.join("auth.json"), BRIDGE_LOGIN);
    let output = command
        .args(["--list-models", "claude-bridge"])
        .current_dir(root)
        .env("HOME", temp.path())
        .env("PI_CODING_AGENT_DIR", agent)
        .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
        .env("PI_OFFLINE", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    assert!(!stderr.contains("Failed to load extension"), "{stderr}");
    assert!(String::from_utf8(output.stdout).unwrap().contains("claude-bridge"));
}

#[test]
fn startup_rejects_removed_disable_broadcast_extension() {
    let temp = tempfile::tempdir().expect("temp dir");
    let agent = temp.path().join("agent");
    write(
        &agent.join("extensions/disable-broadcast.ts"),
        "export default function () {}\n",
    );
    let (code, stderr) = run_startup(&agent, temp.path());
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("Extension does not export a valid factory function:")
            && stderr.contains("disable-broadcast.ts"),
        "{stderr}"
    );
}

#[test]
fn startup_resolves_atlas_from_user_settings_package_path() {
    let temp = tempfile::tempdir().expect("temp dir");
    let agent = temp.path().join(".config/pi/agent");
    let package = temp.path().join("Repos/pi-atlas");
    write(
        &package.join("package.json"),
        r#"{"name":"@mohndoe/pi-atlas","pi":{"extensions":["./src/index.ts"]}}"#,
    );
    write(&package.join("src/index.ts"), "export default function () {}\n");
    write(
        &agent.join("settings.json"),
        r#"{"packages":["../../../Repos/pi-atlas"]}"#,
    );
    let (_, stderr) = run_startup(&agent, temp.path());
    assert!(!stderr.contains("Failed to load extension"), "{stderr}");
    assert!(
        !stderr.contains("Extension does not export a valid factory function"),
        "{stderr}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn startup_claude_bridge_discovers_sdk_executable_from_installed_package() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let agent = temp.path().join(".config/pi/agent");
    let package = temp.path().join(".local/share/pi-claude-bridge");
    let platform_arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let sdk_binary = format!("node_modules/@anthropic-ai/claude-agent-sdk-linux-{platform_arch}/claude");
    let executable = package.join(&sdk_binary);
    write(
        &package.join("package.json"),
        r#"{"name":"pi-claude-bridge","pi":{"extensions":["./src/index.ts"]}}"#,
    );
    write(&package.join("src/index.ts"), "export default function () {}\n");
    write(
        &agent.join("settings.json"),
        r#"{"packages":["../../../.local/share/pi-claude-bridge"]}"#,
    );
    write(
        &executable,
        include_str!("../../pi-coding-agent-extensions/src/native_user_extensions/claude_bridge/fixtures/claude.py"),
    );
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    write(&agent.join("auth.json"), BRIDGE_LOGIN);
    write(&temp.path().join(".fixture-record-launch"), "");
    let install = temp.path().join("install");
    write(&install.join("package.json"), include_str!("../package.json"));
    write(&install.join("theme/dark.json"), include_str!("../theme/dark.json"));
    write(&install.join("theme/light.json"), include_str!("../theme/light.json"));

    let run_bridge = || {
        let output = Command::new(env!("CARGO_BIN_EXE_pi"))
            .args([
                "-p",
                "hi",
                "--provider",
                "claude-bridge",
                "--model",
                "claude-opus-5-5",
                "--no-session",
            ])
            .current_dir(temp.path())
            .env("HOME", temp.path())
            .env("PI_CODING_AGENT_DIR", &agent)
            .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
            .env("CLAUDE_CONFIG_DIR", temp.path().join("claude-state"))
            .env("PI_PACKAGE_DIR", &install)
            .env("PI_OFFLINE", "1")
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(stdout.contains("launch recorded"), "{stdout}\n{stderr}");
        std::fs::remove_file(temp.path().join(".fixture-launch.json")).unwrap();
    };
    run_bridge();

    // Without the package setting, the built-in still discovers its own SDK.
    write(&agent.join("settings.json"), "{}");
    let bundled_executable = install.join(&sdk_binary);
    std::fs::create_dir_all(bundled_executable.parent().unwrap()).unwrap();
    std::fs::rename(executable, bundled_executable).unwrap();
    run_bridge();
}

#[test]
fn startup_resolves_native_ports_from_user_package_and_extension_paths() {
    let temp = tempfile::tempdir().expect("temp dir");
    let agent = temp.path().join("agent");
    let package = temp.path().join("repos/regex-replace-mcp");
    write(
        &package.join("package.json"),
        r#"{"name":"regex-replace-pi-tool","pi":{"extensions":["./extensions/regex-replace.ts"]}}"#,
    );
    write(
        &package.join("extensions/regex-replace.ts"),
        "export default function () {}\n",
    );
    let bridge = temp.path().join("repos/pi-claude-bridge");
    write(
        &bridge.join("package.json"),
        r#"{"name":"pi-claude-bridge","pi":{"extensions":["./src/index.ts"]}}"#,
    );
    write(&bridge.join("src/index.ts"), "export default function () {}\n");
    write(
        &agent.join("settings.json"),
        &format!(r#"{{"packages":["{}","{}"]}}"#, package.display(), bridge.display()),
    );

    let (_, stderr) = run_startup(&agent, temp.path());
    assert!(!stderr.contains("Failed to load extension"), "{stderr}");

    write(&agent.join("auth.json"), BRIDGE_LOGIN);
    let models = Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(["--list-models", "claude-bridge"])
        .current_dir(temp.path())
        .env("HOME", temp.path())
        .env("PI_CODING_AGENT_DIR", &agent)
        .env("PI_CODING_AGENT_STATE_DIR", temp.path().join("state"))
        .env("PI_OFFLINE", "1")
        .env("NO_COLOR", "1")
        .output()
        .expect("pi lists models");
    let stdout = String::from_utf8(models.stdout).expect("utf-8 models");
    let stderr = String::from_utf8(models.stderr).expect("utf-8 stderr");
    assert!(models.status.success(), "{stderr}");
    assert!(stdout.contains("claude-bridge"), "{stdout}");
    assert!(stdout.contains("claude-opus-5-5"), "{stdout}");
    assert!(stdout.contains("claude-haiku-5-5"), "{stdout}");
    assert!(!stderr.contains("Failed to load extension"), "{stderr}");

    write(&agent.join("extensions/unported.ts"), "export default function () {}\n");
    let (code, stderr) = run_startup(&agent, temp.path());
    assert_eq!(code, 1, "{stderr}");
    assert!(
        stderr.contains("Extension does not export a valid factory function:") && stderr.contains("unported.ts"),
        "{stderr}"
    );
}
