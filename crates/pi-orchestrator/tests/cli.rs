use pi_js_compat::{
    js_json as json,
    js_json::{JsString, JsValue as Value, encode_node_utf8},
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
async fn rpc_stream_only_forwards_complete_jsonl_stdin_lines() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let config = pi_orchestrator::config::Config {
        dir: JsString::from(dir.path().to_str().expect("utf-8 test path")),
    };
    let listener = tokio::net::UnixListener::bind(encode_node_utf8(&config.socket_path())).unwrap();
    let task = tokio::spawn(async move {
        let mut all_requests = vec![];
        for _ in 0..2 {
            let (socket, _) = listener.accept().await.unwrap();
            let (read, mut write) = socket.into_split();
            let mut read = BufReader::new(read);
            let mut line = String::new();
            read.read_line(&mut line).await.unwrap();
            write
                .write_all(b"{\"type\":\"rpc_ready\",\"ok\":true,\"instance\":{\"id\":\"i\"}}\n")
                .await
                .unwrap();
            let mut requests = vec![];
            loop {
                line.clear();
                if tokio::time::timeout(std::time::Duration::from_millis(100), read.read_line(&mut line))
                    .await
                    .is_err()
                {
                    break;
                }
                let request: Value = serde_json::from_str(&line).unwrap();
                requests.push(request);
                write
                    .write_all(b"{\"type\":\"response\",\"success\":true}\n")
                    .await
                    .unwrap();
            }
            write.shutdown().await.unwrap();
            all_requests.push(requests);
        }
        all_requests
    });
    let input = "\u{feff}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\n[]\n\u{feff}{\"type\":\"abort\",\"id\":\"complete\"}\u{feff}\n{\"type\":\"get_state\",\"id\":\"incomplete\"}".as_bytes();
    let mut stdout = vec![];
    let mut stderr = vec![];
    assert_eq!(
        pi_orchestrator::cli::run_cli(
            &args(&["rpc-stream", "i"]),
            &JsString::from("/tmp"),
            config.clone(),
            input,
            &mut stdout,
            &mut stderr
        )
        .await,
        0
    );
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(root.join("docs/porting/source-lock.json")).unwrap()).unwrap();
    let source = std::path::Path::new(lock["worktree"].as_str().unwrap());
    let mut child = tokio::process::Command::new(source.join("node_modules/.bin/tsx"))
        .arg("--tsconfig")
        .arg(source.join("tsconfig.json"))
        .arg(source.join("packages/orchestrator/src/cli.ts"))
        .args(["rpc-stream", "i"])
        .env("PI_ORCHESTRATOR_DIR", encode_node_utf8(&config.dir))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).await.unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success());
    assert_eq!(stdout, output.stdout);
    assert_eq!(stderr, output.stderr);
    let expected = vec![json!({"type":"abort","id":"complete"})];
    assert_eq!(task.await.unwrap(), vec![expected.clone(), expected]);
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
