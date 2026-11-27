#[path = "support/oracle.rs"]
mod oracle;

use std::ffi::OsString;
use std::path::PathBuf;

use pi_coding_agent::cli::server_wire::{
    DecodedFrame, FrameDecoder, MAX_FRAME_BYTES, ServerWireError, encode_frame, server_host_id, socket_path,
};
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8, parse_lossless};
use serde_json::json;

#[test]
fn server_frames_match_the_pinned_typescript_encoder_and_decoder() {
    let mut source = oracle::TsOracle::spawn("server-wire-oracle.ts", "packages/coding-agent/src/cli/server-wire.ts");
    let frame = parse_lossless(r#"{"type":"hello","id":"request-1","label":"café"}"#).expect("frame JSON is valid");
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
fn server_decoder_rejects_frames_above_the_frozen_limit() {
    let oversized = vec![b'x'; MAX_FRAME_BYTES + 1];
    let error = FrameDecoder::default()
        .push(&oversized)
        .expect_err("oversized frame must close the stream");
    assert_eq!(error, ServerWireError::FrameTooLarge);
    assert_eq!(error.to_string(), "Frame exceeds 64 MiB");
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
    let mut decoded = decoder.push(&wire[..split]).expect("first chunk decodes");
    decoded.extend(decoder.push(&wire[split..]).expect("second chunk decodes"));
    decoded
}
