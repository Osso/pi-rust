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
