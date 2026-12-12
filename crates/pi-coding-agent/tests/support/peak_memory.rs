//! Linux peak RSS is process-wide. Measure each case in a fresh test process.
use std::{env, fs, process::Command, thread};

pub fn run_isolated() -> bool {
    const PROBE: &str = "PI_TEST_PEAK_MEMORY";
    let current = thread::current();
    let name = current.name().expect("named Rust test");
    if env::var(PROBE).as_deref() == Ok(name) {
        return false;
    }
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(PROBE, name)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stderr.contains("peak growth:"),
        "{name}: {stderr}"
    );
    eprint!("{stderr}");
    true
}

fn peak_kib() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// Reset the high water mark after setup. Call the returned function just after the operation.
pub fn measure_growth_kib() -> impl FnOnce() -> u64 {
    fs::write("/proc/self/clear_refs", "5").unwrap();
    let baseline = peak_kib();
    move || peak_kib().saturating_sub(baseline)
}
