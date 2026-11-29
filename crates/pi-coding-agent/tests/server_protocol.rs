#[path = "support/oracle.rs"]
mod oracle;

use std::ffi::OsString;
use std::fs;
use std::ops::ControlFlow;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::Mutex;

#[cfg(unix)]
use pi_coding_agent::cli::server_launch::remove_stale_socket;
use pi_coding_agent::cli::server_launch::worker_launch_prefix;
use pi_coding_agent_base::server_wire::{
    DecodedFrame, FrameDecoder, MAX_FRAME_BYTES, ServerWireError, encode_frame, server_host_id, socket_path,
};
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, parse_lossless};
use serde_json::json;

static ENVIRONMENT_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn server_frames_match_the_pinned_typescript_encoder_and_decoder() {
    let mut source = oracle::TsOracle::spawn("server-wire-oracle.ts", "packages/coding-agent/src/cli/server-wire.ts");
    let frame = parse_lossless("{\"type\":\"hello\",\"id\":\"request-1\",\"label\":\"café\u{2028}line\u{2029}two\"}")
        .expect("frame JSON is valid");
    let encoded = encode_frame(&frame).expect("frame encodes");
    let frozen_encoded: serde_json::Value = source.request(&json!({
        "id": 1,
        "operation": "encode",
        "frame": frame.clone(),
    }));
    let frozen_line = frozen_encoded["line"].as_str().expect("frozen line");
    assert_eq!(JsString::from(encoded.as_str()), JsString::from(frozen_line));

    let decoded_by_rust = decode_in_chunks(frozen_line.as_bytes());
    assert_eq!(decoded_by_rust, vec![DecodedFrame::Object(frame.clone())]);
    let decoded_by_source: serde_json::Value = source.request(&json!({
        "id": 2,
        "operation": "decode",
        "chunks": [encoded],
    }));
    assert_eq!(decoded_by_source["frames"], json!([frame]));
    assert_eq!(decoded_by_source["invalid"], json!([]));

    let invalid_wire = "{\"type\":\"hello\"}\r\n\n{\"bad\":}\n[1]\n";
    let decoded = decode_in_chunks(invalid_wire.as_bytes());
    assert_eq!(decoded.len(), 3);
    assert!(
        matches!(&decoded[0], DecodedFrame::Object(value) if value.get("type") == Some(&JsValue::String(JsString::from("hello"))))
    );
    assert!(matches!(&decoded[1], DecodedFrame::Invalid(line) if line == "{\"bad\":}"));
    assert!(matches!(&decoded[2], DecodedFrame::Invalid(line) if line == "[1]"));
    let frozen_invalid: serde_json::Value = source.request(&json!({
        "id": 3,
        "operation": "decode",
        "chunks": [invalid_wire],
    }));
    assert_eq!(frozen_invalid["frames"], json!([{"type": "hello"}]));
    assert_eq!(frozen_invalid["invalid"], json!(["{\"bad\":}", "[1]"]));
}

#[test]
fn server_host_and_socket_paths_match_the_pinned_typescript_helpers() {
    let _environment_guard = ENVIRONMENT_LOCK.lock().expect("environment test lock");
    let host_id = "wire-test-host";
    let runtime_dir = "/tmp/pi-server-wire-test";
    let mut source = oracle::TsOracle::spawn_with_environment(
        "server-wire-oracle.ts",
        "packages/coding-agent/src/cli/server-wire.ts",
        &[
            ("PI_SERVER_HOST_ID", OsString::from(host_id)),
            ("XDG_RUNTIME_DIR", OsString::from(runtime_dir)),
        ],
    );
    let frozen: serde_json::Value = source.request(&json!({
        "id": 4,
        "operation": "identity",
    }));

    let previous_host = pi_js_compat::process_env::get_native("PI_SERVER_HOST_ID");
    let previous_runtime = pi_js_compat::process_env::get_native("XDG_RUNTIME_DIR");
    pi_js_compat::process_env::set("PI_SERVER_HOST_ID", host_id);
    pi_js_compat::process_env::set("XDG_RUNTIME_DIR", runtime_dir);
    let actual_host = server_host_id();
    let actual_socket = socket_path().expect("runtime path is configured");
    restore_environment("PI_SERVER_HOST_ID", previous_host);
    restore_environment("XDG_RUNTIME_DIR", previous_runtime);

    assert_eq!(
        encode_node_utf8(&actual_host),
        frozen["hostId"].as_str().expect("frozen host ID")
    );
    assert_eq!(
        actual_socket,
        PathBuf::from(frozen["socketPath"].as_str().expect("frozen socket path"))
    );
}

#[test]
fn server_socket_path_normalizes_the_runtime_directory_like_path_join() {
    let _environment_guard = ENVIRONMENT_LOCK.lock().expect("environment test lock");
    let runtime_dir = "/run/user/1000/../1000//pi-test/.";
    let mut source = oracle::TsOracle::spawn("server-wire-oracle.ts", "packages/coding-agent/src/cli/server-wire.ts");
    let frozen: serde_json::Value = source.request(&json!({
        "id": 9,
        "operation": "socket-path",
        "runtimeDirectory": runtime_dir,
    }));
    let previous_runtime = pi_js_compat::process_env::get_native("XDG_RUNTIME_DIR");
    pi_js_compat::process_env::set("XDG_RUNTIME_DIR", runtime_dir);
    let actual = socket_path().expect("runtime path is configured");
    restore_environment("XDG_RUNTIME_DIR", previous_runtime);

    assert_eq!(actual, PathBuf::from("/run/user/1000/pi-test/pi/server.sock"));
    assert_eq!(
        actual,
        PathBuf::from(frozen["socketPath"].as_str().expect("frozen socket path"))
    );
}

#[test]
fn server_socket_path_rejects_missing_and_empty_runtime_directories() {
    let _environment_guard = ENVIRONMENT_LOCK.lock().expect("environment test lock");
    let mut source = oracle::TsOracle::spawn("server-wire-oracle.ts", "packages/coding-agent/src/cli/server-wire.ts");
    let frozen_empty: serde_json::Value = source.request(&json!({
        "id": 7,
        "operation": "socket-path",
        "runtimeDirectory": "",
    }));
    let frozen_missing: serde_json::Value = source.request(&json!({
        "id": 8,
        "operation": "socket-path",
        "runtimeDirectory": null,
    }));

    let previous_runtime = pi_js_compat::process_env::get_native("XDG_RUNTIME_DIR");
    pi_js_compat::process_env::set("XDG_RUNTIME_DIR", "");
    let empty_error = socket_path().expect_err("empty runtime directory must fail");
    pi_js_compat::process_env::remove("XDG_RUNTIME_DIR");
    let missing_error = socket_path().expect_err("missing runtime directory must fail");
    restore_environment("XDG_RUNTIME_DIR", previous_runtime);

    assert_eq!(
        empty_error.to_string(),
        frozen_empty["errorMessage"].as_str().expect("frozen empty-path error")
    );
    assert_eq!(
        missing_error.to_string(),
        frozen_missing["errorMessage"]
            .as_str()
            .expect("frozen missing-path error")
    );
    assert_eq!(empty_error, ServerWireError::RuntimeDirectoryRequired);
    assert_eq!(missing_error, ServerWireError::RuntimeDirectoryRequired);
}

#[test]
fn server_encoder_rejects_frames_above_the_frozen_output_limit() {
    let mut source = oracle::TsOracle::spawn("server-wire-oracle.ts", "packages/coding-agent/src/cli/server-wire.ts");
    let frozen: serde_json::Value = source.request(&json!({
        "id": 9,
        "operation": "frame-size",
        "size": MAX_FRAME_BYTES,
    }));
    let frame = JsValue::Object(
        [("payload".into(), JsValue::String("x".repeat(MAX_FRAME_BYTES).into()))]
            .into_iter()
            .collect(),
    );
    let error = encode_frame(&frame).expect_err("oversized output must fail");

    assert_eq!(error, ServerWireError::OutputBufferTooLarge);
    assert_eq!(
        error.to_string(),
        frozen["errorMessage"].as_str().expect("frozen output-limit error")
    );
    assert_eq!(frozen["written"], false);
    assert_eq!(frozen["destroyed"], true);
}

#[test]
fn worker_launch_prefix_matches_the_pinned_typescript_helper() {
    let mut source = oracle::TsOracle::spawn(
        "server-launch-oracle.ts",
        "packages/coding-agent/src/cli/server-launch.ts",
    );
    let bun_argv = vec!["bun".into(), "/$bunfs/root/pi".into(), "server".into()];
    let bun_result: serde_json::Value = source.request(&json!({
        "id": 1,
        "operation": "prefix",
        "isBunBinary": true,
        "argv": ["bun", "/$bunfs/root/pi", "server"],
        "execArgv": [],
    }));
    assert_eq!(bun_result["prefix"], json!([]));
    assert!(worker_launch_prefix(true, &bun_argv, &[]).unwrap().is_empty());

    let argv = vec!["/usr/bin/node".into(), "/repo/src/cli.ts".into(), "server".into()];
    let exec_argv = vec!["--experimental-strip-types".into()];
    let source_result: serde_json::Value = source.request(&json!({
        "id": 2,
        "operation": "prefix",
        "isBunBinary": false,
        "argv": ["/usr/bin/node", "/repo/src/cli.ts", "server"],
        "execArgv": ["--experimental-strip-types"],
    }));
    let native_result = worker_launch_prefix(false, &argv, &exec_argv).unwrap();
    let native_prefix: Vec<_> = native_result.iter().map(encode_node_utf8).collect();
    assert_eq!(source_result["prefix"], json!(native_prefix));

    let missing_entry: serde_json::Value = source.request(&json!({
        "id": 3,
        "operation": "prefix",
        "isBunBinary": false,
        "argv": ["/usr/bin/node"],
        "execArgv": [],
    }));
    let native_error = worker_launch_prefix(false, &["/usr/bin/node".into()], &[]).unwrap_err();
    assert_eq!(encode_node_utf8(&native_error), missing_entry["error"]);
}

#[cfg(unix)]
#[tokio::test]
async fn stale_socket_removal_matches_the_pinned_typescript_boundary() {
    let directory = tempfile::tempdir().expect("temporary server directory");
    let mut source = oracle::TsOracle::spawn(
        "server-launch-oracle.ts",
        "packages/coding-agent/src/cli/server-launch.ts",
    );
    let missing = directory.path().join("missing.sock");
    let frozen_missing: serde_json::Value = source.request(&json!({
        "id": 3,
        "operation": "remove",
        "path": missing.to_str().expect("temporary path is UTF-8"),
    }));
    assert_eq!(remove_stale_socket(&missing).await, Ok(()));
    assert_eq!(frozen_missing, json!({"id": 3, "ok": true, "exists": false}));

    let regular_file = directory.path().join("regular-file");
    fs::write(&regular_file, "not a socket").expect("create regular file");
    let frozen_file: serde_json::Value = source.request(&json!({
        "id": 4,
        "operation": "remove",
        "path": regular_file.to_str().expect("temporary path is UTF-8"),
    }));
    let native_file_error = remove_stale_socket(&regular_file).await.unwrap_err();
    assert_eq!(
        native_file_error,
        format!("Refusing to replace non-socket at {}", regular_file.display())
    );
    assert_eq!(
        frozen_file["error"].as_str().expect("frozen file error"),
        encode_node_utf8(&native_file_error)
    );
    assert_eq!(frozen_file["exists"], true);

    let live_socket = directory.path().join("live.sock");
    let listener = UnixListener::bind(&live_socket).expect("bind live socket");
    let frozen_live: serde_json::Value = source.request(&json!({
        "id": 5,
        "operation": "remove",
        "path": live_socket.to_str().expect("temporary path is UTF-8"),
    }));
    let native_live_error = remove_stale_socket(&live_socket).await.unwrap_err();
    assert_eq!(
        native_live_error,
        format!("A pi server is already running on {}", live_socket.display())
    );
    assert_eq!(
        frozen_live["error"].as_str().expect("frozen live error"),
        encode_node_utf8(&native_live_error)
    );
    drop(listener);

    let native_stale = directory.path().join("native-stale.sock");
    drop(UnixListener::bind(&native_stale).expect("bind stale socket"));
    remove_stale_socket(&native_stale).await.expect("remove stale socket");
    assert!(!native_stale.exists());

    let frozen_stale = directory.path().join("frozen-stale.sock");
    drop(UnixListener::bind(&frozen_stale).expect("bind frozen stale socket"));
    let frozen_removed: serde_json::Value = source.request(&json!({
        "id": 6,
        "operation": "remove",
        "path": frozen_stale.to_str().expect("temporary path is UTF-8"),
    }));
    assert_eq!(frozen_removed, json!({"id": 6, "ok": true, "exists": false}));
    assert!(!frozen_stale.exists());
}

#[test]
fn server_decoder_rejects_frames_above_the_frozen_limit() {
    let mut oversized = b"{\"type\":\"small\"}\n".to_vec();
    oversized.extend(std::iter::repeat_n(b'x', MAX_FRAME_BYTES + 1));
    let mut frames = Vec::new();
    let error = FrameDecoder::default()
        .push(&oversized, |frame| {
            frames.push(frame);
            ControlFlow::Continue(())
        })
        .expect_err("oversized frame must close the stream");
    assert_eq!(
        frames,
        [DecodedFrame::Object(parse_lossless("{\"type\":\"small\"}").unwrap())]
    );
    assert_eq!(error, ServerWireError::FrameTooLarge);
    assert_eq!(error.to_string(), "Frame exceeds 64 MiB");
}

#[test]
fn server_decoder_reads_large_unicode_frame_and_later_invalid_and_valid_frames() {
    let text = "x\u{2028}".repeat(10_000_000);
    let mut wire = format!("{{\"type\":\"response\",\"id\":\"a\",\"data\":{{\"text\":\"{text}\"}}}}\r\n");
    wire.push_str("not json\n{\"type\":\"next\"}\n");
    let mut decoder = FrameDecoder::default();
    let started = std::time::Instant::now();
    let mut frames = Vec::new();
    for chunk in wire.as_bytes().chunks(65_536) {
        let flow = decoder
            .push(chunk, |frame| {
                frames.push(frame);
                ControlFlow::Continue(())
            })
            .unwrap();
        assert!(flow.is_continue());
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(frames.len(), 3);
    let DecodedFrame::Object(snapshot) = &frames[0] else {
        panic!("expected snapshot")
    };
    assert_eq!(
        snapshot.get("data").and_then(|data| data.get("text")),
        Some(&JsValue::String(text.into()))
    );
    assert_eq!(frames[1], DecodedFrame::Invalid("not json".into()));
    assert_eq!(
        frames[2],
        DecodedFrame::Object(parse_lossless("{\"type\":\"next\"}").unwrap())
    );
}

fn restore_environment(name: &str, previous: Option<JsString>) {
    match previous {
        Some(value) => pi_js_compat::process_env::set(name, &encode_node_utf8(&value)),
        None => pi_js_compat::process_env::remove(name),
    }
}

fn decode_in_chunks(wire: &[u8]) -> Vec<DecodedFrame> {
    let split = wire
        .windows(2)
        .position(|pair| pair == [0xc3, 0xa9])
        .map_or(wire.len() / 2, |index| index + 1);
    let mut decoder = FrameDecoder::default();
    let mut decoded = Vec::new();
    for chunk in [&wire[..split], &wire[split..]] {
        let flow = decoder
            .push(chunk, |frame| {
                decoded.push(frame);
                ControlFlow::Continue(())
            })
            .expect("chunk decodes");
        assert!(flow.is_continue());
    }
    decoded
}
