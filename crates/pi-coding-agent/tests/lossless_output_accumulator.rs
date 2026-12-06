use pi_coding_agent::core::tools::output_accumulator::{OutputAccumulator, OutputAccumulatorOptions, SnapshotOptions};
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};

fn run_spill_error_child(path: &Path) -> Output {
    Command::new(std::env::current_exe().unwrap())
        .env("PI_SPILL_FAILURE_PATH", path)
        .args([
            "--ignored",
            "--exact",
            "spill_error_child",
            "--test-threads=1",
            "--nocapture",
        ])
        .output()
        .unwrap()
}

fn spill_error_snapshot(output: Output) -> Value {
    assert!(
        output.status.success(),
        "spill failure must be recorded, not uncaught: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .find_map(|line| line.split_once("SPILL_SNAPSHOT:").map(|(_, payload)| payload))
        .map_or_else(
            || panic!("child must print spill snapshot, stdout={stdout:?}"),
            |json| serde_json::from_str(json).expect("snapshot JSON"),
        )
}

#[test]
fn spill_create_error_is_recorded_in_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let blocked_parent = directory.path().join("not-a-directory");
    std::fs::write(&blocked_parent, b"blocker").unwrap();
    let path = blocked_parent.join("output.log");
    let snapshot = spill_error_snapshot(run_spill_error_child(&path));

    assert_eq!(
        snapshot["fullOutputError"],
        format!("ENOTDIR: not a directory, open '{}'", path.display())
    );
    assert_eq!(snapshot["fullOutputPath"], Value::Null);
}

#[test]
fn spill_write_error_is_recorded_in_snapshot() {
    let snapshot = spill_error_snapshot(run_spill_error_child(Path::new("/dev/full")));

    assert_eq!(snapshot["fullOutputError"], "ENOSPC: no space left on device, write");
    assert_eq!(snapshot["fullOutputPath"], Value::Null);
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "subprocess entry point for spill-error snapshots"]
async fn spill_error_child() {
    let Some(path) = std::env::var_os("PI_SPILL_FAILURE_PATH") else {
        return;
    };
    let mut output = OutputAccumulator::new_with_temp_file_path(
        OutputAccumulatorOptions {
            max_bytes: 1.0,
            ..OutputAccumulatorOptions::default()
        },
        path.to_string_lossy().into_owned(),
    );
    output.append(b"too large").unwrap();
    let snapshot = output
        .snapshot(SnapshotOptions {
            persist_if_truncated: true,
        })
        .unwrap();
    println!(
        "SPILL_SNAPSHOT:{}",
        serde_json::json!({
            "fullOutputError": snapshot.full_output_error.map(|error| error.to_utf8().expect("UTF-8 error")),
            "fullOutputPath": snapshot.full_output_path.map(|path| path.to_utf8().expect("UTF-8 path")),
        })
    );
}

#[test]
fn output_snapshot_keeps_raw_artifact_path_until_file_creation() {
    let directory = tempfile::tempdir().unwrap();
    let path =
        JsString::from(directory.path().to_str().unwrap()) + "/output-" + JsString::from_utf16(vec![0xd800]) + ".log";
    let mut output = OutputAccumulator::new_with_temp_file_path(
        OutputAccumulatorOptions {
            max_bytes: 2.0,
            ..OutputAccumulatorOptions::default()
        },
        &path,
    );
    output.append(b"first\nlast\n").unwrap();
    output.finish().unwrap();
    let snapshot = output
        .snapshot(SnapshotOptions {
            persist_if_truncated: true,
        })
        .unwrap();
    output.close_temp_file().unwrap();
    assert_eq!(snapshot.full_output_path, Some(path.clone()));
    assert_eq!(std::fs::read(encode_node_utf8(&path)).unwrap(), b"first\nlast\n");
    assert_eq!(snapshot.content, snapshot.truncation.content);
}
