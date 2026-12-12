//! Sample process memory with every parallel call waiting, before any after-hook starts.
use super::*;
use std::time::Duration;
use tokio::sync::{Barrier, Notify};

fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn pending_parallel_tools_bound_resident_history() {
    const CHILD: &str = "PI_PARALLEL_TOOL_RSS";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.contains("parallel tool RSS"),
            "{stderr}"
        );
        eprint!("{stderr}");
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(15), measure_waiting_tools())
                .await
                .expect("parallel calls did not settle");
        });
}

async fn measure_waiting_tools() {
    const COUNT: usize = 16;
    let ready = Arc::new(Barrier::new(COUNT + 1));
    let release = Arc::new(Notify::new());
    let mut tool = echo_tool_with_mode(Some(ToolExecutionMode::Parallel));
    tool.execute = {
        let ready = Arc::clone(&ready);
        let release = Arc::clone(&release);
        Arc::new(move |id, _, _, _| {
            let ready = Arc::clone(&ready);
            let release = Arc::clone(&release);
            Box::pin(async move {
                let wait = release.notified();
                ready.wait().await;
                wait.await;
                Ok(text_result(id))
            })
        })
    };
    let mut config = config();
    config.after_tool_call = Some(Arc::new(|hook, _| {
        assert!(matches!(&hook.context.messages[0], AgentMessage::User(message)
            if matches!(&message.content, UserContent::Text(text) if text.len() == 2 * 1024 * 1024)));
        assert_eq!(hook.assistant_message.content.len(), COUNT);
        Box::pin(async {
            Ok(Some(AfterToolCallResult {
                terminate: Some(true),
                ..Default::default()
            }))
        })
    }));
    let history = agent_message(user(&"a".repeat(2 * 1024 * 1024)));
    let calls = (0..COUNT)
        .map(|n| AssistantContent::ToolCall(tool_call(&format!("call-{n}"), "echo", json!({"value":"ready"}))))
        .collect();
    let stream_fn = scripted_stream_fn(vec![Script::message(tool_use(calls))]);
    let baseline = rss_kib();
    let stream = agent_loop(
        vec![agent_message(user("echo"))],
        context(vec![history], vec![Arc::new(tool)]),
        config,
        None,
        Some(stream_fn),
    );
    ready.wait().await;
    let growth = rss_kib().saturating_sub(baseline);
    release.notify_waiters();
    let (events, result) = collect_events(stream).await;
    result.unwrap();
    let mut ids = tool_event_ids(&events, false);
    ids.sort();
    let mut expected = (0..COUNT).map(|n| format!("call-{n}")).collect::<Vec<_>>();
    expected.sort();
    assert_eq!(ids, expected);
    eprintln!("parallel tool RSS +{growth} KiB");
    assert!(growth < 32 * 1024, "waiting calls retained more than 32 MiB");
}
