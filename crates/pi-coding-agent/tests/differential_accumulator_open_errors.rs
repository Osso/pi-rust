use crate::shared_oracle as oracle;

use pi_coding_agent::core::tools::output_accumulator::{OutputAccumulator, OutputAccumulatorOptions, OutputSnapshot};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn events(output: &Output) -> Vec<String> {
    String::from_utf8(output.stdout.clone())
        .unwrap()
        .lines()
        .filter(|line| line.contains("\"event\""))
        .map(|line| {
            let frame: Value = serde_json::from_str(&line[line.find('{').unwrap()..]).expect("event frame");
            frame["event"].as_str().unwrap().to_owned()
        })
        .collect()
}

fn snapshot_frame(output: &Output) -> Value {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains("\"event\""))
        .map(|line| serde_json::from_str::<Value>(&line[line.find('{').unwrap()..]).expect("event frame"))
        .find(|frame| frame["event"] == json!("snapshot"))
        .and_then(|frame| frame.get("snapshot").cloned())
        .expect("snapshot frame")
}

fn normalize_snapshot(mut snapshot: Value) -> Value {
    if let Some(path) = snapshot.get("fullOutputPath").and_then(Value::as_str) {
        assert!(path.contains("pi-acc"), "{snapshot}");
        snapshot["fullOutputPath"] = json!("<artifact>");
    }
    if let Some(message) = snapshot
        .get("fullOutputError")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        snapshot["fullOutputError"] = json!(normalize_error_path(&message));
    }
    snapshot
}

fn normalize_error_path(message: &str) -> String {
    let Some(path_start) = message.find(" '").map(|index| index + 2) else {
        return message.to_owned();
    };
    let Some(path_end) = message[path_start..].find('\'').map(|index| path_start + index) else {
        return message.to_owned();
    };
    let path = &message[path_start..path_end];
    assert!(path.contains("pi-acc"), "{message}");
    message.replace(path, "<artifact>")
}

fn native_snapshot_value(snapshot: OutputSnapshot) -> Value {
    let mut value = json!({
        "content": snapshot.content.to_utf8().expect("snapshot content is valid UTF-8"),
        "truncation": pi_js_compat::js_json::to_value(&snapshot.truncation).expect("truncation serializes"),
    });
    if let Some(path) = snapshot.full_output_path {
        value["fullOutputPath"] = json!(path.to_utf8().expect("output path is valid UTF-8"));
    }
    if let Some(error) = snapshot.full_output_error {
        value["fullOutputError"] = json!(error.to_utf8().expect("output error is valid UTF-8"));
    }
    value
}

fn compile_fault_fixture(root: &Path) -> OsString {
    let library = root.join("accumulator-fault.so");
    let compilation = Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .arg(&library)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/bash_spill_failure.c"
        ))
        .arg("-ldl")
        .output()
        .unwrap();
    assert!(
        compilation.status.success(),
        "{}",
        String::from_utf8_lossy(&compilation.stderr)
    );
    library.into_os_string()
}

#[test]
fn accumulator_spill_errors_match_frozen_snapshots_and_close_behavior() {
    let lock = oracle::read_source_lock();
    oracle::verify_source_head(&lock);
    let mut healthy = oracle::TsOracle::spawn(
        "coding-agent-output-accumulator-oracle.ts",
        "packages/coding-agent/src/core/tools/output-accumulator.ts",
    );
    let control = healthy.request(&json!({"id": 27008, "cases": [{"name": "healthy-spill", "maxBytes": 1,
        "chunks": [b"payload"], "finish": true, "persistIfTruncated": true}]}));
    assert_eq!(control["ok"], true, "{control}");
    assert_eq!(control["output"][0]["tempFileHex"], "7061796c6f6164");
    let fixture_root = tempfile::tempdir().unwrap();
    let library = compile_fault_fixture(fixture_root.path());
    for (fault, close) in [
        ("open", false),
        ("open", true),
        ("write", false),
        ("write", true),
        ("replay-write", false),
        ("replay-write", true),
        ("close", true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut env = vec![
            ("TMPDIR", root.path().into()),
            ("PI_ACC_FAULT", fault.into()),
            ("PI_ACC_CLOSE", if close { "1" } else { "0" }.into()),
        ];
        if fault != "open" {
            env.extend([
                ("LD_PRELOAD", library.clone()),
                ("PI_BASH_SPILL_PATH", "/pi-acc".into()),
                (
                    "PI_BASH_SPILL_FAIL",
                    if fault == "close" { "close" } else { "write" }.into(),
                ),
            ]);
        }
        let expected = oracle::spawn_oracle_process(
            &lock,
            "output-accumulator-open-error-oracle.mts",
            "packages/coding-agent/src/core/tools/output-accumulator.ts",
            &env,
            Stdio::piped(),
        )
        .wait_with_output()
        .unwrap();
        let expected_events = events(&expected);
        let mut source_events = vec!["append-start", "append-returned"];
        if close {
            source_events.extend(["close-start", "close-resolved"]);
            if fault == "close" {
                source_events.push("second-close-resolved");
            }
        }
        source_events.push("snapshot");
        assert_eq!(
            expected_events,
            source_events,
            "{fault}: {}",
            String::from_utf8_lossy(&expected.stderr)
        );
        assert_eq!(expected.status.code(), Some(0));
        let expected_snapshot = normalize_snapshot(snapshot_frame(&expected));
        assert!(expected_snapshot.get("fullOutputPath").is_none(), "{expected_snapshot}");
        let code = match fault {
            "open" => "ENOENT",
            "close" => "EBADF",
            _ => "EIO",
        };
        assert!(
            expected_snapshot["fullOutputError"]
                .as_str()
                .is_some_and(|message| message.contains(code)),
            "{expected_snapshot}"
        );
        assert_eq!(expected_snapshot["truncation"]["truncated"], json!(true));
        let path = if fault == "open" {
            root.path().join("missing/pi-acc-native.log")
        } else {
            root.path().join("pi-acc-native.log")
        };
        let actual = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "accumulator_stream_failure_child",
                "--nocapture",
            ])
            .envs(env.iter().map(|(key, value)| (key, value)))
            .env("PI_ACC_FAILURE_PATH", path)
            .output()
            .unwrap();
        let actual_events = events(&actual);
        let actual_snapshot = normalize_snapshot(snapshot_frame(&actual));
        assert_eq!(actual_events, expected_events, "{fault} event sequence");
        assert_eq!(actual.status.code(), Some(0), "{actual:?}");
        assert_eq!(actual_snapshot, expected_snapshot, "{fault} snapshot");
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "real isolated accumulator spill-error snapshot"]
async fn accumulator_stream_failure_child() {
    let Some(path) = std::env::var_os("PI_ACC_FAILURE_PATH") else {
        return;
    };
    let fault = std::env::var("PI_ACC_FAULT").unwrap();
    pi_coding_agent::utils::uncaught::install_uncaught_handler();
    pi_coding_agent::utils::uncaught::set_process_crash_handler(Some(std::sync::Arc::new(|payload| {
        if let Some(error) = payload.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
            println!("{}", json!({"event": "uncaught", "error": error.value()}));
        }
    })));
    let mut output = OutputAccumulator::new_with_temp_file_path(
        OutputAccumulatorOptions {
            max_bytes: if fault == "replay-write" { 4.0 } else { 1.0 },
            ..Default::default()
        },
        path.to_str().unwrap(),
    );
    println!("{}", json!({"event": "append-start"}));
    if fault == "replay-write" {
        output.append(b"ab").unwrap();
    }
    output.append(b"payload").unwrap();
    println!("{}", json!({"event": "append-returned"}));
    output.finish().unwrap();
    if std::env::var("PI_ACC_CLOSE").as_deref() == Ok("1") {
        println!("{}", json!({"event": "close-start"}));
        match output.close_temp_file() {
            Ok(()) => {
                println!("{}", json!({"event": "close-resolved"}));
                if fault == "close" {
                    output.close_temp_file().unwrap();
                    println!("{}", json!({"event": "second-close-resolved"}));
                }
            }
            Err(error) => println!("{}", json!({"event": "close-rejected", "error": error.value()})),
        }
    }
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let snapshot = output.snapshot(Default::default()).unwrap();
    println!(
        "{}",
        json!({"event": "snapshot", "snapshot": native_snapshot_value(snapshot)})
    );
}

// Shared support is compiled once per integration target.
#[path = "support/oracle.rs"]
pub mod shared_oracle;
