use super::*;
use pi_ai::types::{AssistantContent, AssistantMessage, AssistantMessageEvent as Event, Context, Model};

fn reply(count: usize) -> (Model, Context, StreamOptions) {
    let item = json!({"type":"message", "id":"msg_1", "content":[]});
    let start = json!({"type":"response.output_item.added", "item":item});
    let delta = json!({"type":"response.output_text.delta", "delta":"x".repeat(96)});
    let end = json!({"type":"response.output_item.done", "item":{"type":"message","id":"msg_1",
        "content":[{"type":"output_text","text":"x".repeat(96 * count)}]}});
    let done = json!({"type":"response.completed","response":{"status":"completed"}});
    let chunks = format!("data: {delta}\n\n").repeat(count);
    let body = format!("data: {start}\n\n{chunks}data: {end}\n\ndata: {done}\n\n");
    let fetch = RecordingFetch::new(vec![ScriptedResponse::sse(&[&body])]);
    let options = stream_options(&json!({"maxRetries":0}), &json!({}), fetch, None);
    let model = serde_json::from_value(base_model("openai", "gpt-5.5", false)).unwrap();
    let context = serde_json::from_value(json!({"messages":[]})).unwrap();
    (model, context, options)
}

fn check_text(message: &AssistantMessage, count: usize) {
    let [AssistantContent::Text(block)] = message.content.as_slice() else {
        panic!("expected one text block")
    };
    assert_eq!(block.text, "x".repeat(count * 96).as_str());
}

async fn drain(mut events: AssistantMessageEventStream, count: usize) {
    assert!(matches!(events.next().await, Some(Ok(Event::Start { .. }))));
    assert!(matches!(
        events.next().await,
        Some(Ok(Event::TextStart { content_index: 0, .. }))
    ));
    for index in 1..=count {
        let Some(Ok(Event::TextDelta {
            content_index: 0,
            delta,
            partial,
        })) = events.next().await
        else {
            panic!("missing delta {index}")
        };
        assert_eq!(delta, "x".repeat(96).as_str());
        check_text(&partial, index);
    }
    assert!(matches!(events.next().await, Some(Ok(Event::TextEnd { .. }))));
    let Some(Ok(Event::Done { message, .. })) = events.next().await else {
        panic!("missing done")
    };
    check_text(&message, count);
    assert!(events.next().await.is_none());
    assert_eq!(events.result().await.unwrap(), message);
}

#[tokio::test]
async fn result_before_iteration_keeps_every_snapshot() {
    let (model, context, options) = reply(80);
    let events = pi_ai::compat::stream(model, context, options).unwrap();
    let message = tokio::time::timeout(std::time::Duration::from_secs(5), events.result())
        .await
        .unwrap()
        .unwrap();
    check_text(&message, 80);
    drain(events, 80).await;
}

#[cfg(target_os = "linux")]
fn peak_kib() -> usize {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| {
            line.strip_prefix("VmHWM:")
                .map(|v| v.split_whitespace().next().unwrap().parse().unwrap())
        })
        .unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn delayed_reader_bounds_partial_memory() {
    measure_backlog("stream").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn completion_bounds_partial_memory() {
    measure_backlog("complete").await;
}

#[cfg(target_os = "linux")]
async fn measure_backlog(case: &str) {
    const PROBE: &str = "PI_RESPONSES_MEMORY_PROBE";
    if std::env::var_os(PROBE).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(PROBE, case)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&child.stderr);
        assert!(child.status.success() && stderr.contains("partial peak:"), "{stderr}");
        eprint!("{stderr}");
        return;
    }
    let (model, context, options) = reply(1024);
    let before = peak_kib();
    if case == "stream" {
        let events = pi_ai::compat::stream(model, context, options).unwrap();
        // Give the ready SSE producer and both forwarding tasks a turn before the first read.
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        drain(events, 1024).await;
    } else {
        check_text(&pi_ai::compat::complete(model, context, options).await.unwrap(), 1024);
    }
    let growth = peak_kib().saturating_sub(before);
    eprintln!("{case:?} partial peak: +{growth} KiB");
    assert!(growth < 40 * 1024, "retained cumulative snapshots");
}
