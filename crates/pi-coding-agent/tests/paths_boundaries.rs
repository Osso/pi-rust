#![cfg(target_os = "linux")]

use std::fs;
use std::path::Path;
use std::process::Command;

fn run_cloud_sync(directory: &Path) {
    let input = fs::File::open(directory.join("input")).unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "cloud_sync_process_child", "--nocapture"])
        .current_dir(directory)
        .env("PATH", directory)
        .stdin(input)
        .output()
        .unwrap();
    let stdout = String::from_utf8(child.stdout).unwrap();
    assert!(
        child.status.success() && stdout.contains("CLOUD_SYNC_OK"),
        "{stdout} {:?}",
        child.stderr
    );
    assert!(!stdout.contains("tool stdout"));
    assert!(child.stderr.is_empty(), "{:?}", child.stderr);
}

#[test]
fn cloud_sync_is_best_effort_and_passes_the_path_as_one_argument() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path();
    let tool = directory.join("setfattr");
    fs::write(directory.join("input"), "private input\n").unwrap();
    shared_executable_script::write_executable_script(
        &tool,
        r#"#!/bin/sh
if IFS= read -r line; then exit 1; fi
printf '%s\0' "$@" > argv
printf 'tool stdout'
printf 'tool stderr' >&2
exit 23
"#,
    );
    run_cloud_sync(directory);
    let argv = fs::read_to_string(directory.join("argv")).unwrap();
    let expected = ["-n", "user.com.dropbox.ignored", "-v", "1", "a b/\u{fffd}"];
    assert_eq!(argv.split_terminator('\0').collect::<Vec<_>>(), expected);
    fs::remove_file(tool).unwrap();
    run_cloud_sync(directory);
}

#[test]
#[ignore = "run with a private PATH and preloaded stdin"]
fn cloud_sync_process_child() {
    let input = pi_js_compat::js_json::parse_lossless(r#""a b/\ud800""#).unwrap();
    pi_coding_agent::utils::paths::mark_path_ignored_by_cloud_sync(input.as_string().unwrap()).unwrap();
    println!("CLOUD_SYNC_OK");
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;

#[test]
fn cloud_sync_rejects_nul_before_spawning() {
    let error = pi_coding_agent::utils::paths::mark_path_ignored_by_cloud_sync("bad\0path").unwrap_err();
    let message = r"The argument 'args[4]' must be a string without null bytes. Received 'bad\x00path'";
    assert_eq!(
        error.constructor_class(),
        pi_js_compat::node_error::NativeErrorClass::TypeError
    );
    assert_eq!(
        error.value().to_serde().unwrap(),
        serde_json::json!({"name": "TypeError", "message": message, "code": "ERR_INVALID_ARG_VALUE"})
    );
}
