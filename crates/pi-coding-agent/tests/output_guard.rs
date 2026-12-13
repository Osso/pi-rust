#[path = "support/env_probe.rs"]
mod env_probe;

use std::ffi::OsString;

use pi_coding_agent::core::output_guard::{
    flush_raw_stdout, is_stdout_taken_over, restore_stdout, take_over_stdout, wait_for_raw_stdout_backpressure,
    write_raw_stdout,
};

const PREFIX: &str = "OUTPUT_GUARD_PROBE:";

#[cfg(target_os = "linux")]
#[path = "support/peak_memory.rs"]
mod peak_memory;

#[cfg(target_os = "linux")]
#[test]
fn large_stdout_line_avoids_a_full_utf16_copy() {
    if peak_memory::run_isolated() {
        return;
    }
    let line = "a".repeat(8 * 1024 * 1024);
    let measure = peak_memory::measure_growth_kib();
    write_raw_stdout(&line);
    let growth = measure();
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    runtime.block_on(flush_raw_stdout());
    eprintln!("raw stdout peak growth: {growth} KiB");
    assert!(growth < 16 * 1024, "stdout scratch space: {growth} KiB");
}

fn probe() -> (String, String) {
    let output = env_probe::run_probe("output_guard_probe_child", &[] as &[(&str, OsString)]);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    let states: Vec<&str> = stderr
        .lines()
        .filter_map(|line| line.split_once(PREFIX).map(|(_, rest)| rest))
        .collect();
    assert_eq!(states.len(), 1, "probe must report one state line: {stderr}");
    (stdout, states[0].to_owned())
}

#[test]
fn writes_raw_stdout_in_order_and_reports_takeover_state() {
    let (stdout, states) = probe();
    assert_eq!(states, "true,false,false,false");
    let lines = "one\ntwo\nthree";
    let long_line = format!("{}\n", "b".repeat(2050));
    let first = stdout.find(lines).expect("short text must be written");
    let second = stdout.find(&long_line).expect("long text must be written");
    assert!(first < second, "chunks must keep their order: {stdout:?}");
    assert_eq!(stdout.matches(&long_line).count(), 1, "no duplicated output");
}

/// Frozen output-guard replaces `process.stdout.write`, so `console.log` lands on stderr while taken over.
#[test]
fn console_writes_go_to_stderr_while_stdout_is_taken_over() {
    let output = env_probe::run_probe("output_guard_probe_child", &[] as &[(&str, OsString)]);
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stdout.contains("console line while taken over"), "{stdout:?}");
    assert!(stderr.contains("console line while taken over\n"), "{stderr:?}");
}

#[test]
fn preserves_an_astral_character_at_a_raw_stdout_chunk_boundary() {
    let (stdout, _) = probe();
    let text = format!("{}😀Z\n", "a".repeat(1023));
    assert!(
        stdout.contains(&text),
        "raw stdout must preserve the complete UTF-8 character"
    );
}

#[test]
#[ignore = "child process probe"]
fn output_guard_probe_child() {
    if !env_probe::in_probe() {
        return;
    }
    take_over_stdout();
    let after_takeover = is_stdout_taken_over();
    pi_coding_agent::main_runner::console_log("console line while taken over");
    write_raw_stdout("one\ntwo\nthree");
    restore_stdout();
    let after_restore = is_stdout_taken_over();
    restore_stdout();
    let after_second_restore = is_stdout_taken_over();
    write_raw_stdout(&format!("{}\n", "b".repeat(2050)));
    write_raw_stdout(&format!("{}😀Z\n", "a".repeat(1023)));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("probe runtime must build");
    runtime.block_on(async {
        wait_for_raw_stdout_backpressure().await;
        flush_raw_stdout().await;
    });
    eprintln!(
        "{PREFIX}{after_takeover},{after_restore},{after_second_restore},{}",
        is_stdout_taken_over()
    );
}
