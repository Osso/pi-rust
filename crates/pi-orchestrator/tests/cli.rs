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

mod rpc_stream_socket {
    use super::{args, encode_node_utf8};
    use pi_orchestrator::{cli::run_cli, config::Config};
    use std::time::Duration;
    use tokio::{
        io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
        net::UnixListener,
        time::timeout,
    };

    const OPEN_REQUEST: &[u8] = b"{\"type\":\"rpc_stream\",\"instanceId\":\"i\"}\n";
    const STDOUT_PREFIX: &str =
        "\u{feff}{\"type\":\"rpc_ready\",\"ok\":true,\"instance\":{\"id\":\"i\",\"label\":\"caf";
    const STDOUT_SUFFIX: &str = "é\"}}\n{\"message\":\"";
    const CONNECTED: &str = "connected to rpc stream i; send JSONL RpcCommand or extension_ui_response on stdin\n";

    const READY: &str = "{\"type\":\"rpc_ready\",\"ok\":true,\"instance\":{\"id\":\"i\"}}\n";
    const REPLY: &str = "{\"type\":\"response\",\"success\":true}\n";

    #[tokio::test]
    async fn skips_invalid_records_and_reports_malformed_final_input() {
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
        let (code, native_errors) = timeout(EXCHANGE_TIMEOUT, async {
            tokio::join!(
                run_cli(&command, &config.dir, config.clone(), input, &mut stdout, stderr),
                reply_and_wait_for_final_diagnostic(&listener, errors),
            )
        })
        .await
        .expect("timed out forwarding malformed record");
        assert_eq!(code, 0);
        assert_eq!(stdout, format!("{READY}{REPLY}").as_bytes());

        assert_eq!(
            native_errors,
            format!(
                "{CONNECTED}Invalid RPC command: expected a JSON object\nInvalid RPC command JSON: Unexpected end of JSON input\n"
            )
        );
    }

    async fn reply_and_wait_for_final_diagnostic(listener: &UnixListener, errors: impl AsyncRead + Unpin) -> String {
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

    const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(20);
    const FIRST: &str = "{\"type\":\"get_state\",\"id\":\"first\"}\n";
    const LAST: &str = "{\"type\":\"get_messages\",\"id\":\"中\u{2028}文\"}";
    const FIRST_REPLY: &str = "{\"type\":\"response\",\"id\":\"first\",\"command\":\"get_state\",\"success\":true}\n";
    const LAST_REPLY: &str =
        "{\"type\":\"response\",\"id\":\"中\u{2028}文\",\"command\":\"get_messages\",\"success\":true}\n";

    #[tokio::test]
    async fn forwards_final_command_once_and_accepts_late_reply_after_stdin_eof() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config {
            dir: dir.path().to_str().unwrap().into(),
        };
        let listener = UnixListener::bind(encode_node_utf8(&config.socket_path())).unwrap();
        let (to_cli, stdin) = tokio::io::duplex(256);
        let (stdout, from_cli) = tokio::io::duplex(256);
        let mut stderr = Vec::new();
        let command = args(&["rpc-stream", "i"]);
        let (output, code, ()) = timeout(EXCHANGE_TIMEOUT, async {
            let peer = async {
                let (socket, _) = listener.accept().await.unwrap();
                reply_to_commands(socket).await;
            };
            tokio::join!(
                write_commands_through_eof(to_cli, from_cli),
                run_cli(&command, &config.dir, config.clone(), stdin, stdout, &mut stderr),
                peer,
            )
        })
        .await
        .expect("timed out forwarding final command");
        assert_eq!(code, 0);
        assert_eq!(output, format!("{FIRST_REPLY}{LAST_REPLY}"));
        assert_eq!(stderr, CONNECTED.as_bytes());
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
            assert_eq!(run_native(&listener, &config, &end).await, expected);
        })
        .await
        .expect("timed out driving rpc-stream over the Unix socket");
    }

    async fn reply_to_commands(mut socket: tokio::net::UnixStream) {
        let mut opening = [0; OPEN_REQUEST.len()];
        socket.read_exact(&mut opening).await.unwrap();
        assert_eq!(opening, OPEN_REQUEST);
        for (command, reply) in [(FIRST.to_owned(), FIRST_REPLY), (format!("{LAST}\n"), LAST_REPLY)] {
            let mut wire = vec![0; command.len()];
            socket.read_exact(&mut wire).await.unwrap();
            assert_eq!(wire, command.as_bytes());
            socket.write_all(reply.as_bytes()).await.unwrap();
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
