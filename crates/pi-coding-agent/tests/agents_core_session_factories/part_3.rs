use super::*;

/// A saved session name predates display-name validation: attach shows its control characters
/// as spaces, while an explicit `displayName` with control characters is refused.
#[tokio::test]
async fn attach_blanks_control_characters_in_a_saved_session_name() {
    use pi_coding_agent::bundled_extensions::agents_core::runtime::{
        MultiAgentExtensionOptions, create_multi_agent_pi_request_handler,
    };
    let env = test_env_with_settings(Some(json!({"approvalPolicy":"never"}))).await;
    let store = Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default()));
    lock_session_manager(&env.session_manager)
        .persist_for_recovery()
        .unwrap();
    store.set_persistence_session_manager(Some(&*lock_session_manager(&env.session_manager)));
    let mut target = SessionManager::create(&env.cwd.clone().into(), None, None).unwrap();
    target
        .set_metadata_control_db_path(Some(&env.control_db.clone().into()), Default::default())
        .unwrap();
    target.persist_for_recovery().unwrap();
    target
        .set_session_name(Some(&"evil\u{1b}]2;X\u{7}tail".into()), None)
        .unwrap();
    let path = target.get_session_file().cloned().unwrap();
    let handler = create_multi_agent_pi_request_handler(&MultiAgentExtensionOptions {
        store: Some(Arc::clone(&store)),
        ..Default::default()
    });
    let ctx = env.session.extension_runner().create_context();
    let before = store.list_agents().len();
    let refused = handler
        .handle(
            &json!({"method":"agents.attachSession","params":{"path":path,"displayName":"bad\nname"}}),
            &ctx,
            None,
            None,
        )
        .await
        .expect_err("a refused display name is an error for the script");
    assert!(
        refused.to_string().contains("no control or line separator"),
        "{refused}"
    );
    assert_eq!(store.list_agents().len(), before);

    let refused_type = handler
        .handle(
            &json!({"method":"agents.attachSession","params":{"path":path,"agentType":"kind\u{1b}]2;Y\u{7}"}}),
            &ctx,
            None,
            None,
        )
        .await
        .expect_err("a refused agent type is an error for the script");
    assert!(
        refused_type.to_string().contains("no control or line separator"),
        "{refused_type}"
    );
    assert_eq!(store.list_agents().len(), before);

    let details = handler
        .handle(
            &json!({"method":"agents.attachSession","params":{"path":path}}),
            &ctx,
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(details["agent"]["displayName"], json!("evil ]2;X tail"));
}

#[cfg(target_os = "linux")]
fn read_peak_rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find(|line| line.starts_with("VmHWM:")).unwrap();
    peak.split_whitespace().nth(1).unwrap().parse().unwrap()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn child_recovery_memory_excludes_unrelated_message_content() {
    // VmHWM includes other tests unless this probe runs alone.
    const PROBE: &str = "PI_CHILD_RECOVERY_RSS";
    if std::env::var_os(PROBE).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([std::thread::current().name().unwrap(), "--exact", "--nocapture"])
            .env(PROBE, "1")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stderr.contains("recovery peak growth:"),
            "{stderr}"
        );
        eprint!("{stderr}");
        return;
    }
    let env = test_env().await;
    let adapter = AgentSessionChildSession::new(env.session.clone());
    adapter.bind_extensions(None).await.unwrap();
    let agent = env.session.agent();
    use pi_ai::types::{AssistantContent, TextContent, ToolCall};
    let large_text = || {
        AssistantContent::Text(TextContent::new(JsString::from_utf16(vec![
            u16::from(b'x');
            8 * 1024 * 1024
        ])))
    };
    let mut prior = assistant_message("prior reply");
    prior.content.push(large_text());
    agent.append_message(AgentMessage::Assistant(Box::new(prior)));
    agent.append_message(user_message("read the file".into()));
    let mut batch = assistant_message("current reply");
    batch.stop_reason = StopReason::ToolUse;
    batch.content.push(large_text());
    batch.content.push(AssistantContent::ToolCall(ToolCall::new(
        "unanswered",
        "read",
        JsObject::new(),
    )));
    agent.append_message(AgentMessage::Assistant(Box::new(batch)));
    let count = agent.message_count();
    let baseline = read_peak_rss_kib();
    adapter
        .recover_foreground(pi_js_compat::abort::AbortSignal::default())
        .await
        .unwrap();
    let growth = read_peak_rss_kib().saturating_sub(baseline);
    eprintln!("recovery peak growth: {growth} KiB");
    assert_eq!(agent.message_count(), count, "must not run an unanswered read");
    assert!(growth < 8 * 1024, "recovery copied unrelated text");
}

/// A real `AgentSession` wrapped by the adapter behaves like a child session.
#[tokio::test]
async fn agent_session_child_adapter_forwards_prompt_and_transcript_state() {
    let env = test_env().await;
    let adapter = AgentSessionChildSession::new(env.session.clone());
    assert!(adapter.transcript().is_none());
    let adapter_session_id = adapter
        .session_manager()
        .lock()
        .expect("manager")
        .get_session_id()
        .to_owned();
    let env_session_id = lock_session_manager(&env.session_manager).get_session_id().to_owned();
    assert_eq!(adapter_session_id, env_session_id);
    adapter.bind_extensions(None).await.expect("bind extensions");
}
