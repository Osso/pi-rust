use super::*;
use pi_ai::types::{UserMessage, UserRole};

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

#[test]
fn compacted_context_skips_unrelated_payloads() {
    const PROBE: &str = "PI_TEST_CONTEXT_PEAK";
    if std::env::var_os(PROBE).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(PROBE, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success() && stderr.contains("context peak:"), "{stderr}");
        eprint!("{stderr}");
        return;
    }

    let mut session = SessionManager::in_memory(None, None).unwrap();
    let root = session.append_thinking_level_change(&"high".into()).unwrap();
    for index in 0..32 {
        if index == 16 {
            session.branch(&root).unwrap();
        }
        let data = JsValue::Array(vec![JsValue::Number(7.0); 8192]);
        session.append_custom_entry(&"graph".into(), Some(data)).unwrap();
    }
    let question = AgentMessage::User(UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text("kept question".into()),
        input_source: None,
        provider_native: None,
        timestamp: 123.0,
    });
    let kept = session.append_message(question.clone()).unwrap();
    let summary = session
        .append_compaction(&"notes".into(), &kept, 500.0, Default::default())
        .unwrap();

    let before = peak_kib();
    let (context, ids) = session.build_session_context_with_identities();
    assert_eq!(context.thinking_level, "high");
    assert_eq!(context.messages.len(), 2);
    assert_eq!(context.messages[1], question);
    assert_eq!(ids.len(), context.messages.len());
    assert_eq!(session.message_entry_id(&ids[1]), Some(&kept));
    let (_, rebuilt) = session.build_session_context_with_identities();
    assert_ne!(ids[0], rebuilt[0]);
    assert_eq!(ids[1], rebuilt[1]);
    assert_eq!(session.build_session_context(), context);
    let entries = session.build_context_entries();
    assert_eq!(
        entries.iter().filter_map(SessionEntry::id).collect::<Vec<_>>(),
        [&summary, &kept]
    );
    let growth = peak_kib().saturating_sub(before);
    eprintln!("context peak: +{growth} KiB");
    assert!(growth < 4096, "small context exceeded 4 MiB");
}
