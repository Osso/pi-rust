use super::*;
use std::io::Write;

fn peak_rss_kib() -> u64 {
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    peak.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[test]
fn inspecting_a_large_session_keeps_only_the_message_tail_in_memory() {
    // Isolate peak RSS from other tests running in parallel.
    const PROBE: &str = "PI_TEST_INSPECTION_PEAK";
    if std::env::var_os(PROBE).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(PROBE, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.contains("inspection peak growth:"),
            "{stderr}"
        );
        eprint!("{stderr}");
        return;
    }

    let mut file = tempfile::NamedTempFile::new().unwrap();
    let padding = "x".repeat(8192);
    for id in 0..2048 {
        writeln!(
            file,
            r#"{{"type":"message","message":{{"role":"user","content":"{id}","metadata":"{padding}"}}}}"#
        )
        .unwrap();
    }
    let baseline = peak_rss_kib();
    let tail = read_transcript_tail(&file.path().to_str().unwrap().into()).unwrap();
    let growth = peak_rss_kib().saturating_sub(baseline);
    eprintln!("inspection peak growth: {growth} KiB");
    assert_eq!(tail.len(), 30);
    assert_eq!(tail[0], "[user] 2018");
    assert_eq!(tail[29], "[user] 2047");
    assert!(growth < 16 * 1024, "inspection retained a full 16 MiB transcript");
}
