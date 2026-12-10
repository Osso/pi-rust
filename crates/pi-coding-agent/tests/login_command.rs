//! Terminal login through the frozen OAuth registry and AuthStorage boundaries.
#[path = "support/env_probe.rs"]
mod env_probe;

use pi_ai::auth::AuthError;
use pi_ai::oauth::{
    OAuthAuthInfo, OAuthCredentials, OAuthDeviceCodeInfo, OAuthLoginCallbacks, OAuthPrompt, OAuthProviderInterface,
    OAuthSelectOption, OAuthSelectPrompt, register_oauth_provider,
};
use pi_ai::request::{BoxFuture, CallbackError};
use pi_coding_agent::cli::login_command::{
    LoginCommandDependencies, LoginIo, RunLoginCommandOptions, StdioLoginIo, handle_login_command, run_login_command,
};
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_js_compat::js_json::JsString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct TestIo {
    lines: Mutex<std::collections::VecDeque<JsString>>,
    stdout: Mutex<JsString>,
    stderr: Mutex<JsString>,
}
impl TestIo {
    fn new(lines: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            lines: Mutex::new(lines.iter().map(|line| (*line).into()).collect()),
            ..Default::default()
        })
    }
    fn output(&self) -> JsString {
        self.stdout.lock().unwrap().clone()
    }
    fn error(&self) -> JsString {
        self.stderr.lock().unwrap().clone()
    }
}
impl LoginIo for TestIo {
    fn stdout(&self, text: &JsString) {
        self.stdout.lock().unwrap().push_str(text);
    }
    fn stderr(&self, text: &JsString) {
        self.stderr.lock().unwrap().push_str(text);
    }
    fn read_line<'a>(&'a self, prompt: &'a JsString) -> BoxFuture<'a, Result<JsString, JsString>> {
        self.stdout(prompt);
        let answer = self.lines.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move { Ok(answer) })
    }
}
type Login =
    Box<dyn Fn(Arc<dyn OAuthLoginCallbacks>) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> + Send + Sync>;
struct TestOAuth {
    id: String,
    name: String,
    login: Mutex<Option<Login>>,
}
impl OAuthProviderInterface for TestOAuth {
    fn id(&self) -> &str {
        &self.id
    }
    fn name(&self) -> &str {
        &self.name
    }
    fn login(
        &self,
        callbacks: Arc<dyn OAuthLoginCallbacks>,
    ) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        self.login.lock().unwrap().take().expect("login runs once")(callbacks)
    }
    fn refresh_token(&self, credentials: OAuthCredentials) -> BoxFuture<'static, Result<OAuthCredentials, AuthError>> {
        Box::pin(async move { Ok(credentials) })
    }
    fn get_api_key(&self, credentials: &OAuthCredentials) -> Result<JsString, CallbackError> {
        Ok(credentials.access.clone())
    }
}
fn register(id: &str, name: &str, login: Login) {
    register_oauth_provider(Arc::new(TestOAuth {
        id: id.into(),
        name: name.into(),
        login: Mutex::new(Some(login)),
    }));
}
fn storage() -> AuthStorage {
    AuthStorage::in_memory([] as [(&str, serde_json::Value); 0])
}
fn credential(access: JsString) -> OAuthCredentials {
    OAuthCredentials::new("refresh-token", access, 9999999999999.0)
}
fn options(id: &str, storage: AuthStorage, io: Arc<TestIo>) -> RunLoginCommandOptions {
    RunLoginCommandOptions {
        auth_storage: storage,
        provider_id: id.into(),
        io,
        use_browser_cli: false,
        open_browser_cli_url: None,
    }
}

#[tokio::test]
async fn runs_oauth_login_interactions_from_terminal_io_and_persists_credentials() {
    let id = "test-cli-login";
    register(
        id,
        "Test CLI Login",
        Box::new(|callbacks| {
            Box::pin(async move {
                callbacks.on_auth(OAuthAuthInfo {
                    url: "https://example.invalid/login".into(),
                    instructions: Some("Open browser".into()),
                })?;
                callbacks.on_device_code(OAuthDeviceCodeInfo {
                    verification_uri: "https://example.invalid/device".into(),
                    user_code: "ABCD-EFGH".into(),
                    interval_seconds: None,
                    expires_in_seconds: None,
                })?;
                callbacks.on_progress(&"Waiting for login".into())?;
                let typed = callbacks
                    .on_prompt(OAuthPrompt {
                        message: "Enter token".into(),
                        placeholder: Some("token".into()),
                        allow_empty: None,
                    })
                    .await
                    .map_err(AuthError::from)?;
                let manual = callbacks
                    .on_manual_code_input()
                    .unwrap()
                    .await
                    .map_err(AuthError::from)?;
                let selected = callbacks
                    .on_select(OAuthSelectPrompt {
                        message: "Select account:".into(),
                        options: vec![
                            OAuthSelectOption {
                                id: "first".into(),
                                label: "First Account".into(),
                            },
                            OAuthSelectOption {
                                id: "second".into(),
                                label: "Second Account".into(),
                            },
                        ],
                    })
                    .await
                    .map_err(AuthError::from)?
                    .unwrap();
                Ok(credential(pi_js_compat::js_format!(
                    "{}:{}:{}", typed, manual, selected
                )))
            })
        }),
    );
    let storage = storage();
    let io = TestIo::new(&["typed-token", "manual-code", "2"]);
    assert_eq!(run_login_command(options(id, storage.clone(), io.clone())).await, 0);
    assert_eq!(
        pi_coding_agent::utils::ansi::strip_ansi(&io.output()),
        concat!(
            "Logging in to Test CLI Login (test-cli-login)...\n",
            "\nOpen this URL in your browser:\nhttps://example.invalid/login\nOpen browser\n\n",
            "\nOpen this URL in your browser:\nhttps://example.invalid/device\nEnter code: ABCD-EFGH\n\n",
            "Waiting for login\nEnter token (token): Paste authorization code or redirect URL: ",
            "Select account:\n  1. First Account (first)\n  2. Second Account (second)\nEnter number or id (default: first): ",
            "Credentials saved for test-cli-login.\n",
        )
    );
    assert!(io.error().is_empty());
    let stored = storage.get(id).unwrap();
    assert_eq!(
        stored.get("access").unwrap().as_string().unwrap(),
        "typed-token:manual-code:second"
    );
    assert_eq!(stored.get("refresh").unwrap().as_string().unwrap(), "refresh-token");
}
#[tokio::test]
async fn login_persists_after_another_task_releases_the_auth_file_lock() {
    let id = "test-login-file-lock";
    register(
        id,
        "Lock Fixture",
        Box::new(|_| Box::pin(async { Ok(credential("new-access".into())) })),
    );
    let dir = tempfile::tempdir().unwrap();
    let auth_path = dir.path().join("auth.json");
    std::fs::write(&auth_path, r#"{"other":{"type":"api_key","key":"keep"}}"#).unwrap();
    let storage = AuthStorage::create(Some(&auth_path.to_str().unwrap().into())).unwrap();
    let lock_path = dir.path().join("auth.json.lock");
    std::fs::create_dir(&lock_path).unwrap();
    let release = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::fs::remove_dir(lock_path).unwrap();
    });
    assert_eq!(run_login_command(options(id, storage, TestIo::new(&[]))).await, 0);
    release.await.unwrap();
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(auth_path).unwrap()).unwrap();
    assert_eq!(stored[id]["access"], "new-access");
    assert_eq!(stored[id]["type"], "oauth");
    assert_eq!(stored["other"]["key"], "keep");
}

#[tokio::test]
async fn browser_open_success_and_failure_do_not_change_login_success() {
    for failed in [false, true] {
        let id = if failed {
            "test-cli-browser-failure"
        } else {
            "test-cli-browser-success"
        };
        register(
            id,
            "Browser Fixture",
            Box::new(|callbacks| {
                Box::pin(async move {
                    callbacks.on_auth(OAuthAuthInfo {
                        url: "https://example.invalid/browser-login".into(),
                        instructions: None,
                    })?;
                    callbacks.on_device_code(OAuthDeviceCodeInfo {
                        verification_uri: "https://example.invalid/device".into(),
                        user_code: "ABCD-EFGH".into(),
                        interval_seconds: None,
                        expires_in_seconds: None,
                    })?;
                    Ok(credential("browser-access".into()))
                })
            }),
        );
        let io = TestIo::new(&[]);
        let opened = Arc::new(Mutex::new(Vec::new()));
        let captured = opened.clone();
        let mut options = options(id, storage(), io.clone());
        options.use_browser_cli = true;
        options.open_browser_cli_url = Some(Arc::new(move |url| {
            captured.lock().unwrap().push(url);
            Box::pin(async move { if failed { Err("exit code 2".into()) } else { Ok(()) } })
        }));
        assert_eq!(run_login_command(options).await, 0);
        assert_eq!(
            *opened.lock().unwrap(),
            vec![
                JsString::from("https://example.invalid/browser-login"),
                JsString::from("https://example.invalid/device"),
            ]
        );
        let expected = if failed {
            "browser-cli open failed: exit code 2"
        } else {
            "Opened auth URL with browser-cli."
        };
        assert!(io.output().contains(expected));
    }
}
#[tokio::test]
async fn returns_nonzero_and_prints_provider_list_for_unknown_providers() {
    let storage = storage();
    let io = TestIo::new(&[]);
    assert_eq!(
        run_login_command(options("missing-provider", storage.clone(), io.clone())).await,
        1
    );
    assert!(io.error().contains("Unknown OAuth provider: missing-provider"));
    assert!(io.error().contains("Available OAuth providers:"));
    assert!(storage.get("missing-provider").is_none());
}
#[test]
fn login_command_provider_order_and_select_credentials() {
    let output = env_probe::run_probe("provider_order_and_select_child", &[("FORCE_COLOR", "0".into())]);
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("login fixture completed")
    );
}

#[tokio::test]
#[ignore = "isolates the OAuth registry and color environment"]
async fn provider_order_and_select_child() {
    if !env_probe::in_probe() {
        return;
    }
    let io = TestIo::new(&[]);
    for id in ["z-fixture", "a-fixture"] {
        register(id, "Fixture", Box::new(|_| unreachable!()));
    }
    assert_eq!(fixture_login("--help", storage(), io.clone()).await, 0);
    assert_eq!(
        io.output(),
        concat!(
            "Usage: pi login <provider> [--browser-cli]\n",
            "Available OAuth providers:\n",
            "  anthropic            Anthropic (Claude Pro/Max)\n",
            "  openai-codex         ChatGPT Plus/Pro (Codex Subscription)\n",
            "  openai-codex-gc      ChatGPT Plus/Pro (Codex Subscription, GlobalComix)\n",
            "  openai-codex-team    ChatGPT (Codex Subscription, Team)\n",
            "  z-fixture            Fixture\n",
            "  a-fixture            Fixture\n",
        )
    );
    assert!(io.error().is_empty());
    for (answer, empty, selected) in [
        ("2suffix", false, "second"),
        ("second", false, "second"),
        ("", false, "first"),
        ("bogus", false, "none"),
        ("1", true, "none"),
        ("", true, "none"),
    ] {
        assert_select_credential(answer, empty, selected).await;
    }
    println!("login fixture completed");
}

async fn fixture_login(id: &str, storage: AuthStorage, io: Arc<TestIo>) -> i32 {
    let outcome = handle_login_command(
        &["login".into(), id.into()],
        LoginCommandDependencies {
            auth_storage: Some(storage),
            io: Some(io),
            use_browser_cli: None,
            open_browser_cli_url: None,
        },
    )
    .await
    .unwrap();
    assert!(outcome.handled);
    outcome.exit_code.unwrap()
}

async fn assert_select_credential(answer: &str, empty: bool, selected: &str) {
    register(
        "lane-login",
        "Lane Login",
        Box::new(move |callbacks| {
            Box::pin(async move {
                let options = if empty {
                    vec![]
                } else {
                    vec![
                        OAuthSelectOption {
                            id: "first".into(),
                            label: "First".into(),
                        },
                        OAuthSelectOption {
                            id: "second".into(),
                            label: "Second".into(),
                        },
                    ]
                };
                let selected = callbacks
                    .on_select(OAuthSelectPrompt {
                        message: "Account".into(),
                        options,
                    })
                    .await
                    .map_err(AuthError::from)?
                    .unwrap_or_else(|| "none".into());
                let mut credential = OAuthCredentials::new("refresh-token", selected, 4_000_000_000_000.0);
                credential
                    .extra
                    .insert("account".into(), pi_js_compat::js_json!("test-account"));
                credential.key_order = ["type", "expires", "account", "access", "refresh"]
                    .map(JsString::from)
                    .to_vec();
                Ok(credential)
            })
        }),
    );
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("auth.json");
    std::fs::write(&path, r#"{"keep":{"type":"api_key","key":"kept"}}"#).unwrap();
    let storage = AuthStorage::create(Some(&path.to_str().unwrap().into())).unwrap();
    let io = TestIo::new(&[answer]);
    assert_eq!(fixture_login("lane-login", storage, io.clone()).await, 0);
    assert!(io.error().is_empty());
    let selection = if empty {
        "Account\nEnter number or id (default: none): "
    } else {
        "Account\n  1. First (first)\n  2. Second (second)\nEnter number or id (default: first): "
    };
    assert_eq!(
        io.output(),
        format!("Logging in to Lane Login (lane-login)...\n{selection}Credentials saved for lane-login.\n")
    );
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        format!(
            concat!(
                "{{\n  \"keep\": {{\n    \"type\": \"api_key\",\n    \"key\": \"kept\"\n  }},\n",
                "  \"lane-login\": {{\n    \"type\": \"oauth\",\n    \"expires\": 4000000000000,\n",
                "    \"account\": \"test-account\",\n    \"access\": \"{}\",\n    \"refresh\": \"refresh-token\"\n  }}\n}}"
            ),
            selected
        )
    );
}

#[cfg(unix)]
/// `pi --help` says login also works after options; the options must not change its behavior.
#[test]
fn login_after_options_behaves_like_login_first() {
    use std::process::{Command, Stdio};
    let root = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_pi"))
            .args(args)
            .env_clear()
            .env("TERM", "dumb")
            .env("HOME", root.path())
            .env("PI_CODING_AGENT_DIR", root.path())
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let unknown = run(&["--no-extensions", "--offline", "login", "missing-provider"]);
    let stderr = String::from_utf8(unknown.stderr).unwrap();
    assert_eq!(unknown.status.code(), Some(1), "{stderr}");
    assert_eq!(
        stderr.lines().next(),
        Some("Unknown OAuth provider: missing-provider"),
        "{stderr}"
    );

    let help = run(&["--no-extensions", "login", "--help"]);
    let stdout = String::from_utf8(help.stdout).unwrap();
    assert_eq!(help.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("login <provider>"), "{stdout}");
    assert!(help.stderr.is_empty(), "{:?}", String::from_utf8_lossy(&help.stderr));
}

#[test]
fn login_error_color_follows_stdout_tty_not_stderr() {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let root = tempfile::tempdir().unwrap();
    for stdout_tty in [false, true] {
        let pty = nix::pty::openpty(None, None).unwrap();
        let slave = Stdio::from(pty.slave);
        let mut command = Command::new(env!("CARGO_BIN_EXE_pi"));
        command
            .args(["login", "missing-provider"])
            .env_clear()
            .env("TERM", "xterm-256color")
            .env("PI_CODING_AGENT_DIR", root.path())
            .stdin(Stdio::null());
        if stdout_tty {
            command.stdout(slave).stderr(Stdio::piped());
        } else {
            command.stdout(Stdio::piped()).stderr(slave);
        }
        let output = command.output().unwrap();
        drop(command);
        assert_eq!(output.status.code(), Some(1));
        let error = if stdout_tty {
            String::from_utf8(output.stderr).unwrap()
        } else {
            let mut master = std::fs::File::from(pty.master);
            let mut bytes = Vec::new();
            let result = master.read_to_end(&mut bytes);
            if let Err(error) = result {
                assert_eq!(error.raw_os_error(), Some(nix::errno::Errno::EIO as i32));
            }
            String::from_utf8(bytes).unwrap().replace("\r\n", "\n")
        };
        let expected = if stdout_tty {
            "\x1b[31mUnknown OAuth provider: missing-provider\x1b[39m"
        } else {
            "Unknown OAuth provider: missing-provider"
        };
        assert_eq!(error.lines().next(), Some(expected), "{error:?}");
    }
}

#[tokio::test]
async fn reports_login_failures_with_provider_name_and_native_units() {
    let raw = JsString::from_utf16(vec![0xd800, 0x21, 0xdfff]);
    let error = raw.clone();
    register(
        "test-cli-raw-error",
        "Failing Provider",
        Box::new(move |_| {
            let error = error.clone();
            Box::pin(async move { Err(AuthError::failed(error)) })
        }),
    );
    let io = TestIo::new(&[]);
    assert_eq!(
        run_login_command(options("test-cli-raw-error", storage(), io.clone())).await,
        1
    );
    assert!(io.error().contains("Failed to login to Failing Provider:"));
    assert!(io.error().contains(&raw));
    assert!(!io.error().contains("�"));
}
#[tokio::test]
async fn prints_usage_for_help_and_unknown_flags() {
    for argv in [
        vec!["login", "--help"],
        vec!["login", "openai-codex", "--bogus"],
        vec!["login"],
        vec!["login", ""],
        vec!["login", "openai-codex", "-h"],
    ] {
        let io = TestIo::new(&[]);
        let outcome = pi_coding_agent::cli::login_command::handle_login_command(
            &argv.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>(),
            LoginCommandDependencies {
                auth_storage: Some(storage()),
                io: Some(io.clone()),
                use_browser_cli: None,
                open_browser_cli_url: None,
            },
        )
        .await
        .unwrap();
        assert!(outcome.handled);
        assert_eq!(
            outcome.exit_code,
            Some(if argv.contains(&"--help") || argv.contains(&"-h") {
                0
            } else {
                1
            })
        );
        if argv.contains(&"--help") || argv.contains(&"-h") {
            assert!(io.output().starts_with("Usage: pi login <provider> [--browser-cli]"));
            assert!(io.error().is_empty());
        } else {
            assert!(io.output().is_empty());
            assert!(io.error().starts_with("Usage: pi login <provider> [--browser-cli]"));
        }
    }
}
/// An unanswered prompt must not block the runtime or its shutdown: frozen login
/// returns once the browser callback wins, closing the pending readline question.
#[test]
fn pending_stdio_prompts_do_not_block_the_runtime_or_its_shutdown() {
    for is_tty in [true, false] {
        let (reader, writer) = std::io::pipe().expect("pipe");
        let (done_sender, done) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let io = StdioLoginIo::from_reader(reader, is_tty);
            let pending = runtime.block_on(async {
                tokio::time::timeout(Duration::from_millis(50), io.read_line(&"Code: ".into()))
                    .await
                    .is_err()
            });
            drop(runtime);
            done_sender.send(pending).unwrap();
        });
        let pending = done
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("tty={is_tty}: runtime blocked on an open stdin"));
        assert!(pending, "tty={is_tty}: no input was written");
        drop(writer);
    }
}

#[tokio::test]
async fn stdio_prompts_read_terminal_lines_and_collect_piped_input() {
    use std::io::Write;
    for (is_tty, expected) in [(true, ["a", "b", ""]), (false, ["a", "b", ""])] {
        let (reader, mut writer) = std::io::pipe().expect("pipe");
        writer.write_all(b"a\r\nb\n").unwrap();
        drop(writer);
        let io = StdioLoginIo::from_reader(reader, is_tty);
        let mut answers = Vec::new();
        for _ in 0..4 {
            answers.push(io.read_line(&"Code: ".into()).await.unwrap().to_utf8_lossy());
        }
        assert_eq!(answers[..3], expected, "tty={is_tty}");
        assert_eq!(answers[3], "", "tty={is_tty}: closed input answers empty");
    }
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;

/// Frozen `spawn` rejects a missing browser-cli with Node's `spawn browser-cli ENOENT`.
#[test]
fn missing_browser_cli_reports_the_node_spawn_error() {
    let empty = tempfile::tempdir().unwrap();
    let output = env_probe::run_probe(
        "missing_browser_cli_probe_child",
        &[("PATH", empty.path().as_os_str().to_owned())],
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("BROWSER_CLI_ERROR:spawn browser-cli ENOENT\n"),
        "{stdout:?}"
    );
}

#[test]
#[ignore = "child process probe"]
fn missing_browser_cli_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = runtime
        .block_on(pi_coding_agent::cli::login_command::open_url_with_browser_cli(
            "https://example.invalid/login".into(),
        ))
        .expect_err("browser-cli is not on PATH");
    println!("BROWSER_CLI_ERROR:{}", error.to_utf8().unwrap());
}

#[tokio::test]
async fn login_command_ignores_unrelated_invocations() {
    let io = TestIo::new(&[]);
    let outcome = pi_coding_agent::cli::login_command::handle_login_command(
        &["other".to_owned()],
        LoginCommandDependencies {
            auth_storage: Some(storage()),
            io: Some(io.clone()),
            use_browser_cli: None,
            open_browser_cli_url: None,
        },
    )
    .await
    .unwrap();
    assert!(!outcome.handled);
    assert_eq!(outcome.exit_code, None);
    assert!(io.output().is_empty());
    assert!(io.error().is_empty());
}

#[tokio::test]
async fn piped_login_input_keeps_bare_final_carriage_return() {
    use std::io::Write;
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(b"typed\r").unwrap();
    drop(writer);
    let io = StdioLoginIo::from_reader(reader, false);
    assert_eq!(io.read_line(&"Code: ".into()).await.unwrap(), "typed\r");
    assert_eq!(io.read_line(&"Code: ".into()).await.unwrap(), "");
}

#[test]
fn browser_cli_receives_open_and_url_and_reports_nonzero_exit() {
    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("argv");
    shared_executable_script::write_executable_script(
        &root.path().join("browser-cli"),
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$PI_LOGIN_BROWSER_LOG\"\nexit 7\n",
    );
    let output = env_probe::run_probe(
        "browser_cli_exit_probe_child",
        &[
            ("PATH", root.path().as_os_str().to_owned()),
            ("PI_LOGIN_BROWSER_LOG", log.as_os_str().to_owned()),
        ],
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("BROWSER_CLI_ERROR:browser-cli open failed with exit code 7\n"),
        "{stdout:?}"
    );
    assert_eq!(
        std::fs::read_to_string(log).unwrap(),
        "open\nhttps://example.invalid/login\n"
    );
}

#[test]
#[ignore = "child process probe"]
fn browser_cli_exit_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = runtime
        .block_on(pi_coding_agent::cli::login_command::open_url_with_browser_cli(
            "https://example.invalid/login".into(),
        ))
        .unwrap_err();
    println!("BROWSER_CLI_ERROR:{}", error.to_utf8().unwrap());
}
