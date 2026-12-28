use super::*;
use crate::core::session_manager::SessionManager;
use std::io::Write;

fn write_history(file: &mut File) {
    writeln!(
        file,
        r#"{{"type":"session","version":3,"id":"large","cwd":"/repo","timestamp":"2026-01-01T00:00:00Z"}}"#
    )
    .unwrap();
    writeln!(file, r#"{{"type":"custom_message","customType":"cwd_changed","id":"cwd","timestamp":"2026-01-01T00:00:01Z","parentId":null,"details":{{"cwd":"/old"}}}}"#).unwrap();
    write!(file, r#"{{"type":"message","id":"large","timestamp":"2026-01-01T00:00:00Z","parentId":"cwd","message":{{"role":"user","content":""#).unwrap();
    const RECORD_BYTES: usize = 14 * 1024 * 1024;
    let block = vec![b'x'; 64 * 1024];
    for _ in 0..RECORD_BYTES / block.len() {
        file.write_all(&block).unwrap();
    }
    writeln!(file, r#""}}}}"#).unwrap();
    writeln!(
        file,
        r#"{{"type":"message","id":"kept","parentId":"large","message":{{"role":"user","content":"yes"}}}}"#
    )
    .unwrap();
    writeln!(file, r#"{{"type":"compaction","id":"cut","parentId":"kept","summary":"summary","firstKeptEntryId":"kept","tokensBefore":1}}"#).unwrap();
}

fn peak_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn isolated_probe(measure: impl FnOnce()) {
    // The process high-water mark must not include a concurrent test.
    const CHILD: &str = "PI_TEST_HISTORY_PEAK";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success() && stderr.contains("record peak"), "{stderr}");
        eprint!("{stderr}");
        return;
    }
    measure();
}

#[test]
fn custom_lookup_skips_unrelated_loaded_data() {
    use crate::core::readonly_session_manager::create_readonly_session_manager;
    use pi_js_compat::js_json::JsValue;

    isolated_probe(|| {
        let mut manager = SessionManager::in_memory(None, None).unwrap();
        manager
            .append_custom_entry(&"wanted".into(), Some(JsValue::Bool(true)))
            .unwrap();
        for _ in 0..32 {
            let data = JsValue::Array(vec![JsValue::Number(7.0); 8192]);
            manager.append_custom_entry(&"ignored".into(), Some(data)).unwrap();
        }
        let view = create_readonly_session_manager(Arc::new(std::sync::Mutex::new(manager)));
        let baseline = peak_kib();
        let values = view
            .custom_entry_data_reverse("wanted")
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let growth = peak_kib().saturating_sub(baseline);
        eprintln!("custom record peak +{growth} KiB");
        assert_eq!(values, [Some(JsValue::Bool(true))]);
        assert!(growth < 4096, "custom lookup exceeded 4 MiB");
    });
}

fn probe(scan: impl FnOnce(JsString)) {
    isolated_probe(|| {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        write_history(file.as_file_mut());
        let baseline = peak_kib();
        let start = std::time::Instant::now();
        scan(file.path().to_str().unwrap().into());
        let growth = peak_kib().saturating_sub(baseline);
        eprintln!("record peak +{growth} KiB, elapsed {:?}", start.elapsed());
        assert!(growth < 23 * 1024, "excess scratch for one 14 MiB record");
    });
}

#[test]
fn history_walk_bounds_large_reverse_record_scratch() {
    probe(|path| {
        let mut ids = Vec::new();
        let parent = HistorySession::Parent { path };
        let since = pi_js_compat::date::date_parse_utf16(JsString::from("2026-01-01T00:00:01Z").units());
        parent
            .scan_reverse(
                Some(since),
                None,
                |_| true,
                |_, entry| {
                    if let super::ScannedEntry::Decoded(entry) = entry {
                        ids.push(entry.id().unwrap().clone());
                    }
                },
            )
            .unwrap();
        assert_eq!(ids, ["cwd"]);
    });
}

#[test]
fn restore_bounds_large_reverse_record_scratch() {
    probe(|path| {
        let manager = SessionManager::open_read_only(&path, None).unwrap();
        assert_eq!(manager.get_cwd(), "/old");
        assert_eq!(manager.get_entries().len(), 2);
    });
}
