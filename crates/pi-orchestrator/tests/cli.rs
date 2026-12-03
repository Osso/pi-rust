use pi_js_compat::{
    js_json as json,
    js_json::{JsString, encode_node_utf8},
};
use pi_orchestrator::cli::{CliAction, parse_args};
fn args(args: &[&str]) -> Vec<JsString> {
    args.iter().map(|s| JsString::from(*s)).collect()
}
#[test]
fn cli_actions_preserve_first_flags_usage_and_json() {
    assert_eq!(
        parse_args(&args(&["--version"]), &JsString::from("/cwd")).unwrap(),
        CliAction::Output {
            stdout: "1.0.0\n".into(),
            stderr: JsString::from(String::new()),
            exit_code: 0
        }
    );
    assert_eq!(
        parse_args(
            &args(&["spawn", "--cwd", "/a", "--cwd", "/b", "--label", "x"]),
            &JsString::from("/cwd")
        )
        .unwrap(),
        CliAction::Request(json!({"type":"spawn","cwd":"/a","label":"x"}))
    );
    assert_eq!(
        parse_args(&args(&["spawn", "--cwd"]), &JsString::from("/cwd")).unwrap(),
        CliAction::Request(json!({"type":"spawn","cwd":"/cwd"}))
    );
    assert_eq!(
        parse_args(
            &args(&["rpc", "i", "{\"type\":\"get_state\"}"]),
            &JsString::from("/cwd")
        )
        .unwrap(),
        CliAction::Request(json!({"type":"rpc","instanceId":"i","command":{"type":"get_state"}}))
    );
    assert_eq!(
        parse_args(&args(&["status"]), &JsString::from("/cwd")).unwrap(),
        CliAction::Output {
            stdout: JsString::from(String::new()),
            stderr: "Usage: orchestrator status <instance-id>\n".into(),
            exit_code: 1
        }
    );
}

#[tokio::test]
async fn cli_text_and_exit_codes_match_frozen_entry() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("docs/porting/source-lock.json")).unwrap()).unwrap();
    let source = std::path::Path::new(lock["worktree"].as_str().unwrap());
    for case in [
        vec![],
        vec!["--help"],
        vec!["-h"],
        vec!["--version"],
        vec!["-v"],
        vec!["status"],
        vec!["stop"],
        vec!["rpc"],
        vec!["rpc", "i"],
        vec!["rpc-stream"],
        vec!["not-real"],
    ] {
        let output = tokio::process::Command::new(source.join("node_modules/.bin/tsx"))
            .arg("--tsconfig")
            .arg(source.join("tsconfig.json"))
            .arg(source.join("packages/orchestrator/src/cli.ts"))
            .args(&case)
            .output()
            .await
            .unwrap();
        let CliAction::Output {
            stdout,
            stderr,
            exit_code,
        } = parse_args(&args(&case), &JsString::from("/cwd")).unwrap()
        else {
            panic!("expected output")
        };
        assert_eq!(encode_node_utf8(&stdout).as_bytes(), output.stdout, "{case:?}");
        assert_eq!(encode_node_utf8(&stderr).as_bytes(), output.stderr, "{case:?}");
        assert_eq!(exit_code, output.status.code().unwrap(), "{case:?}");
    }
}
#[tokio::test]
async fn parity_unknown_command_prints_diagnostic_before_usage() {
    use pi_orchestrator::{cli, config::Config};
    use tokio::{
        fs::File,
        io::{AsyncWriteExt, BufWriter},
    };

    let merged = tempfile::NamedTempFile::new().unwrap();
    // Like 2>&1, both streams write to the same open file.
    let mut stdout = BufWriter::new(File::from_std(merged.as_file().try_clone().unwrap()));
    let mut stderr = BufWriter::new(File::from_std(merged.as_file().try_clone().unwrap()));
    let cwd: JsString = merged.path().parent().unwrap().to_str().unwrap().into();
    let code = cli::run_cli(
        &args(&["stats"]),
        &cwd,
        Config { dir: cwd.clone() },
        tokio::io::empty(),
        &mut stdout,
        &mut stderr,
    )
    .await;
    stdout.flush().await.unwrap();
    stderr.flush().await.unwrap();

    assert_eq!(code, 1);
    let expected = format!("Unknown command: stats\n{}", encode_node_utf8(&cli::help()));
    assert_eq!(std::fs::read_to_string(merged.path()).unwrap(), expected);
}

#[tokio::test]
async fn cli_one_shot_request_outputs_match_frozen() {
    use pi_js_compat::js_json::{JsString, JsValue as Value};
    use pi_orchestrator::{
        cli::run_cli,
        config::Config,
        ipc::server::{IpcRequestHandler, OnMessage, RpcStream, start_ipc_server},
    };
    use std::sync::Arc;
    struct Echo;
    impl IpcRequestHandler for Echo {
        fn handle(&self, mut request: Value) -> pi_ai::request::BoxFuture<'_, Result<Value, JsString>> {
            Box::pin(async move {
                request["ok"] = json!(true);
                Ok(request)
            })
        }
        fn open_rpc_stream(&self, _id: &JsString, _callback: OnMessage) -> Option<Arc<dyn RpcStream>> {
            None
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("docs/porting/source-lock.json")).unwrap()).unwrap();
    let source = std::path::Path::new(lock["worktree"].as_str().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        dir: JsString::from(dir.path().to_str().expect("utf-8 test path")),
    };
    let server = start_ipc_server(&config.socket_path(), Arc::new(Echo)).await.unwrap();
    for case in [
        vec!["list"],
        vec!["spawn"],
        vec!["spawn", "--cwd", "/中", "--label", "work"],
        vec!["status", "i"],
        vec!["stop", "i"],
        vec!["rpc", "i", r#"{"type":"get_state","id":"r"}"#],
    ] {
        let output = tokio::process::Command::new(source.join("node_modules/.bin/tsx"))
            .arg("--tsconfig")
            .arg(source.join("tsconfig.json"))
            .arg(source.join("packages/orchestrator/src/cli.ts"))
            .args(&case)
            .current_dir(dir.path())
            .env("PI_ORCHESTRATOR_DIR", dir.path())
            .output()
            .await
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let mut stdout = vec![];
        let mut stderr = vec![];
        assert_eq!(
            run_cli(
                &args(&case),
                &JsString::from(dir.path().to_str().unwrap()),
                config.clone(),
                tokio::io::empty(),
                &mut stdout,
                &mut stderr
            )
            .await,
            0
        );
        assert_eq!(stdout, output.stdout, "{case:?}");
        assert!(stderr.is_empty());
    }
    server.close().await;
}

#[tokio::test]
async fn rpc_stream_reports_malformed_final_stdin_record_and_receives_replies() {
    rpc_stream_socket::compare_malformed_final_record().await;
}

#[tokio::test]
async fn one_shot_rpc_validation_errors_match_frozen_cli() {
    use pi_orchestrator::{cli::run_cli, config::Config};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("docs/porting/source-lock.json")).unwrap()).unwrap();
    let source = std::path::Path::new(lock["worktree"].as_str().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        dir: JsString::from(dir.path().to_str().expect("utf-8 test path")),
    };

    for command in [
        r#"{"type":"extension_ui_response","id":"ui"}"#,
        "[]",
        r#"{"type":""}"#,
        "{",
    ] {
        let arguments = ["rpc", "i", command];
        let expected = tokio::process::Command::new(source.join("node_modules/.bin/tsx"))
            .arg("--tsconfig")
            .arg(source.join("tsconfig.json"))
            .arg(source.join("packages/orchestrator/src/cli.ts"))
            .args(arguments)
            .env("PI_ORCHESTRATOR_DIR", dir.path())
            .output()
            .await
            .unwrap();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_cli(
            &args(&arguments),
            &config.dir,
            config.clone(),
            tokio::io::empty(),
            &mut stdout,
            &mut stderr,
        )
        .await;
        assert_eq!(stdout, expected.stdout, "{command}");
        assert_eq!(stderr, expected.stderr, "{command}");
        assert_eq!(code, expected.status.code().unwrap(), "{command}");
    }
}

mod rpc_stream_socket {
    use super::{args, encode_node_utf8};
    use pi_orchestrator::{cli::run_cli, config::Config};
    use std::{path::PathBuf, process::Stdio, time::Duration};
    use tokio::{
        io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
        net::UnixListener,
        process::Command,
        time::timeout,
    };

    const OPEN_REQUEST: &[u8] = b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n";
    const STDOUT_PREFIX: &str =
        "\u{feff}{\"type\":\"rpc_ready\",\"ok\":true,\"instance\":{\"id\":\"i\",\"label\":\"caf";
    const STDOUT_SUFFIX: &str = "é\"}}\n{\"message\":\"";
    const CONNECTED: &str = "connected to rpc stream i; send JSONL RpcCommand or extension_ui_response on stdin\n";

    const READY: &str = "{\"type\":\"rpc_ready\",\"ok\":true,\"instance\":{\"id\":\"i\"}}\n";
    const REPLY: &str = "{\"type\":\"response\",\"success\":true}\n";

    pub(super) async fn compare_malformed_final_record() {
        let input = concat!(
            "\u{feff}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\n",
            "[]\n\u{feff}{\"type\":\"abort\",\"id\":\"complete\"}\u{feff}\n{\"type\":\"get_state\",\"id\":"
        ).as_bytes();
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            dir: dir.path().to_str().unwrap().into(),
        };
        let listener = UnixListener::bind(encode_node_utf8(&config.socket_path())).unwrap();
        let mut stdout = vec![];
        let (stderr, errors) = tokio::io::duplex(1024);
        let command = args(&["rpc-stream", "i"]);
        let (code, native_errors) = tokio::join!(
            run_cli(&command, &config.dir, config.clone(), input, &mut stdout, stderr),
            reply_and_wait_for_final_diagnostic(&listener, errors),
        );
        assert_eq!(code, 0);
        assert_eq!(stdout, format!("{READY}{REPLY}").as_bytes());

        let mut child = spawn_reference(&config);
        child.stdin.take().unwrap().write_all(input).await.unwrap();
        let errors = child.stderr.take().unwrap();
        let (output, frozen_errors) = tokio::join!(
            child.wait_with_output(),
            reply_and_wait_for_final_diagnostic(&listener, errors)
        );
        let output = output.unwrap();
        assert!(output.status.success(), "{frozen_errors}");
        assert_eq!(stdout, output.stdout);
        assert_eq!(native_errors, frozen_errors);
    }

    async fn reply_and_wait_for_final_diagnostic(listener: &UnixListener, errors: impl AsyncRead + Unpin) -> String {
        // Cold TS startup is not part of the socket exchange.
        let (socket, _) = listener.accept().await.unwrap();
        timeout(Duration::from_secs(20), exchange_malformed_record(socket, errors))
            .await
            .expect("missing RPC command, final stdin diagnostic, or socket close")
    }

    async fn exchange_malformed_record(mut socket: tokio::net::UnixStream, errors: impl AsyncRead + Unpin) -> String {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let mut opening = [0; OPEN_REQUEST.len()];
        socket.read_exact(&mut opening).await.unwrap();
        assert_eq!(opening, OPEN_REQUEST);
        socket.write_all(READY.as_bytes()).await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut command = String::new();
        socket.read_line(&mut command).await.unwrap();
        assert_eq!(command, "{\"type\":\"abort\",\"id\":\"complete\"}\n");
        socket.get_mut().write_all(REPLY.as_bytes()).await.unwrap();

        let mut errors = BufReader::new(errors);
        let mut stderr = String::new();
        while !stderr.contains("Invalid RPC command JSON:") {
            assert_ne!(
                errors.read_line(&mut stderr).await.unwrap(),
                0,
                "early stderr EOF: {stderr}"
            );
        }
        socket.get_mut().shutdown().await.unwrap();
        let mut extra = Vec::new();
        socket.read_to_end(&mut extra).await.unwrap();
        assert!(extra.is_empty(), "unexpected RPC bytes: {extra:?}");
        errors.read_to_string(&mut stderr).await.unwrap();
        stderr
    }

    enum SocketEnd {
        Eof,
        Reset,
    }

    #[derive(Debug, PartialEq, Eq)]
    struct CliOutput {
        stdout: String,
        stderr: String,
        code: i32,
    }

    #[tokio::test]
    async fn preserves_split_utf8_and_replaces_eof_tail() {
        assert_stream_output(
            SocketEnd::Eof,
            CliOutput {
                stdout: format!("{STDOUT_PREFIX}{STDOUT_SUFFIX}\u{fffd}"),
                stderr: CONNECTED.into(),
                code: 0,
            },
        )
        .await;
    }

    const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
    const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(20);
    const FIRST: &str = "{\"type\":\"get_state\",\"id\":\"first\"}\n";
    const LAST: &str = "{\"type\":\"get_messages\",\"id\":\"中\u{2028}文\"}";
    const FIRST_REPLY: &str = "{\"type\":\"response\",\"id\":\"first\",\"command\":\"get_state\",\"success\":true}\n";
    const LAST_REPLY: &str =
        "{\"type\":\"response\",\"id\":\"中\u{2028}文\",\"command\":\"get_messages\",\"success\":true}\n";

    #[tokio::test]
    async fn forwards_final_command_once_and_accepts_the_late_reply_in_both_directions() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            dir: dir.path().to_str().unwrap().into(),
        };
        let path = encode_node_utf8(&config.socket_path());
        let listener = UnixListener::bind(&path).unwrap();
        let mut child = spawn_reference(&config);
        let (socket, _) = timeout(STARTUP_TIMEOUT, listener.accept())
            .await
            .expect("TypeScript CLI did not connect")
            .unwrap();
        let reference = timeout(EXCHANGE_TIMEOUT, async {
            let drive = write_commands_through_eof(child.stdin.take().unwrap(), child.stdout.take().unwrap());
            let (stdout, ()) = tokio::join!(drive, reply_to_ts_commands(socket));
            collect_output(child, stdout).await
        })
        .await
        .expect("TypeScript CLI did not complete the EOF exchange");
        assert_eq!(
            reference,
            CliOutput {
                stdout: format!("{FIRST_REPLY}{LAST_REPLY}"),
                stderr: CONNECTED.into(),
                code: 0
            }
        );
        drop(listener);
        std::fs::remove_file(path).unwrap();
        assert_eq!(run_native_with_ts_peer(&config).await, reference);
    }

    #[tokio::test]
    async fn reports_read_error_without_flushing_utf8_tail() {
        assert_stream_output(
            SocketEnd::Reset,
            CliOutput {
                stdout: format!("{STDOUT_PREFIX}{STDOUT_SUFFIX}"),
                stderr: format!("{CONNECTED}read ECONNRESET\n"),
                code: 1,
            },
        )
        .await;
    }

    async fn assert_stream_output(end: SocketEnd, expected: CliOutput) {
        timeout(Duration::from_secs(15), async {
            let dir = tempfile::tempdir().unwrap();
            let config = Config {
                dir: dir.path().to_str().unwrap().into(),
            };
            let listener = UnixListener::bind(encode_node_utf8(&config.socket_path())).unwrap();
            let reference = run_reference(&listener, &config, &end).await;
            assert_eq!(reference, expected, "common-pin TypeScript CLI");
            assert_eq!(run_native(&listener, &config, &end).await, reference, "Rust CLI");
        })
        .await
        .expect("timed out driving rpc-stream over the Unix socket");
    }

    fn reference_checkout() -> PathBuf {
        let lock: serde_json::Value =
            serde_json::from_str(include_str!("../../../docs/porting/source-lock.json")).unwrap();
        lock["worktree"].as_str().unwrap().into()
    }

    async fn run_reference(listener: &UnixListener, config: &Config, end: &SocketEnd) -> CliOutput {
        let mut child = spawn_reference(config);
        let stdout = drive_socket(listener, child.stdin.take().unwrap(), child.stdout.take().unwrap(), end).await;
        collect_output(child, stdout).await
    }

    fn spawn_reference(config: &Config) -> tokio::process::Child {
        Command::new("node")
            .args(["--import", "tsx", "packages/orchestrator/src/cli.ts", "rpc-stream", "i"])
            .current_dir(reference_checkout())
            .env("PI_ORCHESTRATOR_DIR", encode_node_utf8(&config.dir))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    async fn collect_output(child: tokio::process::Child, stdout: String) -> CliOutput {
        let output = child.wait_with_output().await.unwrap();
        CliOutput {
            stdout,
            stderr: String::from_utf8(output.stderr).unwrap(),
            code: output.status.code().unwrap(),
        }
    }

    async fn reply_to_ts_commands(mut socket: tokio::net::UnixStream) {
        use pi_orchestrator::ipc::protocol::{encode_message, parse_rpc_client_message};
        let mut opening = [0; OPEN_REQUEST.len()];
        socket.read_exact(&mut opening).await.unwrap();
        assert_eq!(opening, OPEN_REQUEST);
        for command in [FIRST.to_owned(), format!("{LAST}\n")] {
            let mut wire = vec![0; command.len()];
            socket.read_exact(&mut wire).await.unwrap();
            assert_eq!(wire, command.as_bytes());
            let parsed = parse_rpc_client_message(&String::from_utf8(wire).unwrap().into()).unwrap();
            let reply =
                pi_js_compat::js_json!({"type":"response","id":parsed["id"],"command":parsed["type"],"success":true});
            socket
                .write_all(encode_node_utf8(&encode_message(&reply)).as_bytes())
                .await
                .unwrap();
        }
        socket.shutdown().await.unwrap();
        let mut extra = Vec::new();
        socket.read_to_end(&mut extra).await.unwrap();
        assert!(extra.is_empty());
    }

    async fn write_commands_through_eof(
        mut stdin: impl AsyncWrite + Unpin,
        mut stdout: impl AsyncRead + Unpin,
    ) -> String {
        let split = LAST.find('中').unwrap() + 1;
        stdin
            .write_all(&[FIRST.as_bytes(), &LAST.as_bytes()[..split]].concat())
            .await
            .unwrap();
        let mut output = vec![0; FIRST_REPLY.len()];
        stdout.read_exact(&mut output).await.unwrap();
        assert_eq!(output, FIRST_REPLY.as_bytes());
        stdin.write_all(&LAST.as_bytes()[split..]).await.unwrap();
        drop(stdin);
        stdout.read_to_end(&mut output).await.unwrap();
        String::from_utf8(output).unwrap()
    }

    async fn run_native_with_ts_peer(config: &Config) -> CliOutput {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let source = reference_checkout();
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../oracle/orchestrator-eof-peer.mjs");
        let mut peer = Command::new("node")
            .args(["--import", "tsx"])
            .arg(script)
            .arg(&source)
            .arg(encode_node_utf8(&config.socket_path()))
            .current_dir(&source)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut errors = BufReader::new(peer.stderr.take().unwrap());
        let mut banner = String::new();
        timeout(STARTUP_TIMEOUT, errors.read_line(&mut banner))
            .await
            .expect("TypeScript peer did not announce readiness")
            .unwrap();
        assert_eq!(banner, "ready\n");
        timeout(EXCHANGE_TIMEOUT, exchange_with_ready_peer(config, peer))
            .await
            .expect("Rust CLI did not complete the EOF exchange")
    }

    async fn exchange_with_ready_peer(config: &Config, peer: tokio::process::Child) -> CliOutput {
        let (to_cli, stdin) = tokio::net::unix::pipe::pipe().unwrap();
        let (stdout, from_cli) = tokio::net::unix::pipe::pipe().unwrap();
        let mut stderr = Vec::new();
        let command = args(&["rpc-stream", "i"]);
        let (stdout, code) = tokio::join!(
            write_commands_through_eof(to_cli, from_cli),
            run_cli(&command, &config.dir, config.clone(), stdin, stdout, &mut stderr)
        );
        let output = peer.wait_with_output().await.unwrap();
        assert!(output.status.success());
        assert_eq!(
            output.stdout,
            [OPEN_REQUEST, FIRST.as_bytes(), LAST.as_bytes(), b"\n"].concat()
        );
        CliOutput {
            stdout,
            stderr: String::from_utf8(stderr).unwrap(),
            code,
        }
    }

    async fn run_native(listener: &UnixListener, config: &Config, end: &SocketEnd) -> CliOutput {
        let (to_cli, stdin) = tokio::io::duplex(256);
        let (stdout, from_cli) = tokio::io::duplex(256);
        let mut stderr = Vec::new();
        let command = args(&["rpc-stream", "i"]);
        let (stdout, code) = tokio::join!(
            drive_socket(listener, to_cli, from_cli, end),
            run_cli(&command, &config.dir, config.clone(), stdin, stdout, &mut stderr),
        );
        CliOutput {
            stdout,
            stderr: String::from_utf8(stderr).unwrap(),
            code,
        }
    }

    async fn drive_socket(
        listener: &UnixListener,
        mut stdin: impl AsyncWrite + Unpin,
        mut stdout: impl AsyncRead + Unpin,
        end: &SocketEnd,
    ) -> String {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; OPEN_REQUEST.len()];
        socket.read_exact(&mut request).await.unwrap();
        assert_eq!(request.as_slice(), OPEN_REQUEST);

        socket
            .write_all(&[STDOUT_PREFIX.as_bytes(), b"\xc3"].concat())
            .await
            .unwrap();
        let mut output = vec![0; STDOUT_PREFIX.len()];
        // Wait for stdout before sending the UTF-8 continuation byte.
        stdout.read_exact(&mut output).await.unwrap();
        let tail: &[u8] = match end {
            SocketEnd::Eof => b"\xf0\x9f\x92",
            SocketEnd::Reset => b"\xed\xa0",
        };
        socket
            .write_all(&[b"\xa9\"}}\n{\"message\":\"", tail].concat())
            .await
            .unwrap();
        output.resize(STDOUT_PREFIX.len() + STDOUT_SUFFIX.len(), 0);
        stdout.read_exact(&mut output[STDOUT_PREFIX.len()..]).await.unwrap();

        match end {
            SocketEnd::Eof => socket.shutdown().await.unwrap(),
            SocketEnd::Reset => {
                stdin.write_all(b"{\"type\":\"get_state\"}\n").await.unwrap();
                // Closing a Linux Unix socket with unread input resets its peer.
                assert_eq!(socket.read_u8().await.unwrap(), b'{');
            }
        }
        drop(socket);
        stdout.read_to_end(&mut output).await.unwrap();
        String::from_utf8(output).unwrap()
    }
}
