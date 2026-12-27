use serde_json::json;

use super::{RealDaemonFixture, daemon_data, daemon_event, daemon_request};

#[tokio::test]
async fn controller_can_cancel_delete_before_prompt_acknowledgement() {
    use tokio::io::AsyncWriteExt;
    use tokio::time::{Duration, timeout};

    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("keep");
    let (mut server, mut client) = fixture.start().await;
    let start = json!({"type":"start_session","id":"start","cwd":fixture.path("work"),"resumeSessionId":"keep"});
    let session = &daemon_data(daemon_request(&mut client, start).await)["session"];
    let attach = json!({"type":"attach_session","id":"attach","sessionId":"keep","mode":"control"});
    daemon_data(daemon_request(&mut client, attach.clone()).await);
    let rpc = |id: &str, command: serde_json::Value| {
        json!({"type":"session_rpc","id":id,"sessionId":"keep",
        "runtimeInstanceId":session["runtimeInstanceId"],"command":command})
    };
    let prompt = rpc(
        "submit",
        json!({"type":"prompt","message":"/delete","streamingBehavior":"steer","id":"composer-1"}),
    );
    client
        .get_mut()
        .write_all(format!("{prompt}\n").as_bytes())
        .await
        .unwrap();
    let event = daemon_event(&mut client, |f| f["event"]["method"] == "confirm").await;
    let dialog = &event["event"];
    assert_eq!(dialog["type"], "extension_ui_request");
    timeout(Duration::from_secs(5), async {
        let snapshot = daemon_data(daemon_request(&mut client, attach).await);
        assert_eq!(snapshot["snapshot"]["pending_dialogs"], json!([dialog]));
        let cancel = rpc(
            "cancel",
            json!({"type":"extension_ui_response","id":dialog["id"],"cancelled":true}),
        );
        client
            .get_mut()
            .write_all(format!("{cancel}\n").as_bytes())
            .await
            .unwrap();
        let mut pending = vec!["cancel", "submit"];
        while !pending.is_empty() {
            let frame = daemon_event(&mut client, |f| f["type"] == "response").await;
            let id = frame["id"].as_str().unwrap();
            assert!(pending.contains(&id));
            pending.retain(|item| *item != id);
            assert_eq!(daemon_data(frame)["response"]["success"], true);
        }
    })
    .await
    .expect("pending prompt must not block reattachment or cancellation");
    assert!(path.exists());
    assert_eq!(
        super::daemon_rpc(&mut client, session, json!({"type":"get_state"})).await["response"]["success"],
        true
    );
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn thinking_rates_survive_jsonl_reload_and_attach() {
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("rates");
    let seed = std::fs::read_to_string(&path).unwrap();
    let mut entries: Vec<serde_json::Value> = seed.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let thinking = json!({"type":"thinking","thinking":"plan","tokensPerSecond":4.5,"tokensPerSecondEstimated":false});
    entries[2]["message"]["content"]
        .as_array_mut()
        .unwrap()
        .insert(0, thinking.clone());
    entries[2]["message"]["usage"]["reasoning"] = json!(1);
    let records: String = entries.iter().map(|entry| format!("{entry}\n")).collect();
    std::fs::write(path, records).unwrap();
    let (mut server, mut client) = fixture.start().await;
    let start = json!({"type":"start_session","id":"start","cwd":fixture.path("work"),"resumeSessionId":"rates"});
    let session = &daemon_data(daemon_request(&mut client, start).await)["session"];
    let attach = json!({"type":"attach_session","id":"attach","sessionId":"rates","mode":"observe"});
    let attached = daemon_data(daemon_request(&mut client, attach).await);
    let rpc = super::daemon_rpc(&mut client, session, json!({"type":"get_messages"})).await;
    fixture.stop(&mut server).await;
    let messages = &attached["snapshot"]["get_messages"]["messages"];
    assert_eq!(messages[1]["content"][0], thinking);
    assert_eq!(&rpc["response"]["data"]["messages"], messages);
}

#[cfg(target_os = "linux")]
fn worker_reads(pid: i32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/io"))
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("rchar: "))
        .unwrap()
        .parse()
        .unwrap()
}

#[cfg(target_os = "linux")]
async fn measure_compacted_restores(entries: usize) -> [u64; 2] {
    use std::io::Write;
    let fixture = RealDaemonFixture::new();
    let path = fixture.seed_ended_session("indexed");
    let now = pi_coding_agent::utils::iso_time::now_iso_string();
    let seed = std::fs::read_to_string(&path).unwrap();
    let mut answer: serde_json::Value = serde_json::from_str(seed.lines().nth(2).unwrap()).unwrap();
    // The compacted history is older than the window in which a queued question reopens.
    let old = "2026-01-01T00:00:00.000Z";
    let seeded_at = answer["timestamp"].as_str().unwrap();
    std::fs::write(&path, seed.replace(seeded_at, old)).unwrap();
    answer["id"] = json!("answer");
    answer["parentId"] = json!("cut");
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    let mode = json!({"type":"custom","id":"mode","parentId":"second","timestamp":old,
        "customType":"multi-agent-mode","data":{"mode":"disabled"}});
    writeln!(file, "{mode}").unwrap();
    let mut parent = String::from("mode");
    let padding = "x".repeat(64 * 1024);
    for index in 0..entries {
        let id = format!("old-{index}");
        let record = json!({"type":"message","id":id,"parentId":parent,"timestamp":old,
            "message":{"role":"user","content":padding,"timestamp":2}});
        writeln!(file, "{record}").unwrap();
        parent = id;
    }
    let kept = json!({"type":"message","id":"kept","parentId":parent,"timestamp":now,
        "message":{"role":"user","content":"retained prompt","timestamp":3}});
    let compact = json!({"type":"compaction","id":"cut","parentId":"kept","timestamp":now,
        "summary":"previous conversation","firstKeptEntryId":"kept","tokensBefore":100000});
    writeln!(file, "{kept}\n{compact}\n{answer}").unwrap();
    drop(file);
    let (mut server, mut client) = fixture.start().await;
    let start = json!({"type":"start_session","id":"start","cwd":fixture.path("work"),"resumeSessionId":"indexed"});
    let session = daemon_data(daemon_request(&mut client, start).await);
    assert_eq!(session["session"]["sessionId"], "indexed");
    let first = attach_compacted_session(&server, &mut client).await;
    fixture.stop(&mut server).await;
    // The next server restores the session without a request.
    let (mut server, mut client) = fixture.start().await;
    let second = attach_compacted_session(&server, &mut client).await;
    fixture.stop(&mut server).await;
    [first, second]
}

/// Checks the restored state and returns the bytes that the worker read since its start.
#[cfg(target_os = "linux")]
async fn attach_compacted_session(
    server: &tokio::process::Child,
    client: &mut tokio::io::BufReader<tokio::net::UnixStream>,
) -> u64 {
    let attach = json!({"type":"attach_session","id":"attach","sessionId":"indexed","mode":"observe"});
    let attached = daemon_data(daemon_request(client, attach).await);
    let reads = worker_reads(super::worker_child_pid(server));
    let messages = &attached["snapshot"]["get_messages"]["messages"];
    assert_eq!(messages[0]["summary"], "previous conversation");
    assert_eq!(messages[1]["content"], "retained prompt");
    let state = &attached["snapshot"]["get_state"];
    assert_eq!(state["isStreaming"], false);
    let mode = &state["extensionStatuses"]["multi-agent-mode"];
    assert!(
        mode.as_str().is_some_and(|status| status.contains("disabled")),
        "{mode}"
    );
    reads
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn indexed_worker_restore_scans_compacted_history_once() {
    let small = measure_compacted_restores(0).await;
    let large = measure_compacted_restores(256).await;
    let extra = [0, 1].map(|start| large[start].saturating_sub(small[start]));
    eprintln!("compacted prefix: {extra:?} additional logical bytes");
    // Restoration must read the older mode entry, but not scan 16 MiB once per extension or
    // for queued questions that are too old to reopen.
    assert!(extra[0] < 24 * 1024 * 1024, "restore reread the compacted prefix");
    assert!(
        extra[1] < 2 * 1024 * 1024,
        "the second start read the compacted prefix again"
    );
}

fn install_snapshot_worker(fixture: &RealDaemonFixture) {
    use std::os::unix::fs::PermissionsExt;
    let worker = fixture.path("snapshot-worker");
    std::fs::write(
        &worker,
        r#"#!/usr/bin/python3
import json, os, sys
path = sys.argv[sys.argv.index('--session') + 1]
data = {'bind_worker_pipe': None, 'get_state': {'sessionId':'snapshot', 'sessionFile':path},
        'get_messages': {'messages':[]}, 'get_agents': {'agents':[]}}
for line in sys.stdin:
    request = json.loads(line)
    command = request['type']
    reply = dict(type='response', id=request['id'], command=command, success=True, data=data[command])
    frames = [reply]
    if command == 'get_messages':
        frames = [dict(type='extension_ui_request', method='confirm', id='before'), reply,
                  dict(type='message_end', message={'role':'user', 'content':'after'}),
                  dict(type='extension_ui_dismiss', id='before')]
    os.write(1, ''.join(json.dumps(frame) + '\n' for frame in frames).encode())
"#,
    )
    .unwrap();
    std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700)).unwrap();
    let settings = json!({"server":{"workerExecutables":{"snapshot":worker}}});
    std::fs::write(fixture.path("agent/settings.json"), settings.to_string()).unwrap();
}

#[tokio::test]
async fn attach_replays_events_in_the_same_pipe_write_after_the_messages_reply() {
    use tokio::io::AsyncWriteExt;
    let fixture = RealDaemonFixture::new();
    fixture.seed_ended_session("snapshot");
    install_snapshot_worker(&fixture);
    let (mut server, mut client) = fixture.start().await;
    let start = json!({"type":"start_session","id":"start","cwd":fixture.path("work"),"resumeSessionId":"snapshot"});
    daemon_data(daemon_request(&mut client, start).await);
    let attach = json!({"type":"attach_session","id":"attach","sessionId":"snapshot","mode":"observe"});
    client
        .get_mut()
        .write_all(format!("{attach}\n").as_bytes())
        .await
        .unwrap();
    let mut events = Vec::new();
    let response = daemon_event(&mut client, |frame| {
        if frame["type"] == "session_event" {
            events.push((frame["sequence"].clone(), frame["event"].clone()));
        }
        frame["type"] == "response" && frame["id"] == "attach"
    })
    .await;
    fixture.stop(&mut server).await;
    let data = daemon_data(response);
    assert_eq!(data["firstSequence"], 2, "snapshot: {data}, replay: {events:?}");
    assert_eq!(data["snapshot"]["get_messages"]["messages"], json!([]));
    assert_eq!(
        data["snapshot"]["pending_dialogs"],
        json!([{"type":"extension_ui_request","method":"confirm","id":"before"}])
    );
    assert_eq!(
        events,
        vec![
            (
                json!(2),
                json!({"type":"message_end","message":{"role":"user","content":"after"}})
            ),
            (json!(3), json!({"type":"extension_ui_dismiss","id":"before"})),
        ]
    );
}

/// 2026-12-10: after a host restart, a parent's reattach to its remote child got
/// "not_running" because the child's restore had not started yet; the child then
/// restored and ran on without its parent.
#[tokio::test]
async fn attach_waits_for_a_session_the_daemon_is_about_to_restore() {
    let fixture = RealDaemonFixture::new();
    let cwd = fixture.path("work");
    // More sessions than restore in parallel, so the last one waits in the queue.
    let ids: Vec<String> = (0..6).map(|index| format!("restored-{index}")).collect();
    for id in &ids {
        fixture.seed_ended_session(id);
    }
    let owned: Vec<_> = ids.iter().map(|id| json!({"sessionId":id,"cwd":cwd})).collect();
    std::fs::write(fixture.path("agent/server-sessions.json"), json!(owned).to_string()).unwrap();

    let (mut server, mut client) = fixture.start().await;
    let last = ids.last().unwrap();
    let attached = daemon_request(
        &mut client,
        json!({"id":"attach","type":"attach_session","sessionId":last,"mode":"observe"}),
    )
    .await;

    let attached = daemon_data(attached);
    assert_eq!(attached["session"]["sessionId"], *last);
    assert_eq!(attached["session"]["owner"], "server");
    fixture.stop(&mut server).await;
}

#[tokio::test]
async fn resume_with_an_existing_cwd_replaces_a_stored_cwd_that_is_gone() {
    let fixture = RealDaemonFixture::new();
    let old_cwd = fixture.path("moved-away");
    let new_cwd = fixture.path("work");
    let path = fixture.seed_session_in("moved", &old_cwd);
    let (mut server, mut client) = fixture.start().await;
    for id in ["first", "second"] {
        let start = json!({"type":"start_session","id":id,"cwd":new_cwd,"resumeSessionId":"moved"});
        let session = daemon_data(daemon_request(&mut client, start).await)["session"].clone();
        assert_eq!(session["cwd"], json!(new_cwd));
        let stop = json!({"type":"stop_session","id":format!("stop-{id}"),"sessionId":"moved",
            "runtimeInstanceId":session["runtimeInstanceId"]});
        daemon_data(daemon_request(&mut client, stop).await);
    }
    let transcript = std::fs::read_to_string(&path).unwrap();
    let changes: Vec<serde_json::Value> = transcript
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|entry: &serde_json::Value| entry["customType"] == "cwd_changed")
        .collect();
    assert_eq!(changes.len(), 1, "the second start must find the stored replacement");
    assert_eq!(changes[0]["details"], json!({"previousCwd":old_cwd,"cwd":new_cwd}));
    fixture.stop(&mut server).await;
}
