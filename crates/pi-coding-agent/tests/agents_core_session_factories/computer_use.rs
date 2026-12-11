//! A sub-agent's tools follow its main session's computer use flag, including a sub-agent started
//! before the toggle, for the bash tool and user `!` commands alike.

use super::*;
use pi_coding_agent::core::session_control_db::write_session_computer_use;

const PROBE: &str = "printf '%s' \"${PI_COMPUTER_USE-absent}\"";

async fn bash_tool_probe(session: &AgentSession) -> String {
    let result = session
        .call_active_tool("bash", json!({"command": PROBE}), None, None)
        .await
        .expect("bash tool result");
    serde_json::to_value(&result.content).unwrap()[0]["text"]
        .as_str()
        .expect("bash text")
        .to_owned()
}

async fn user_bash_probe(session: &AgentSession) -> String {
    let result = session
        .execute_bash(&PROBE.into(), None, Default::default())
        .await
        .expect("user bash result");
    result.output.to_utf8_lossy()
}

async fn probes(session: &AgentSession) -> [String; 2] {
    [bash_tool_probe(session).await, user_bash_probe(session).await]
}

#[tokio::test]
async fn subagent_tools_follow_the_main_sessions_computer_use_flag() {
    // An inherited value must never reach a tool process.
    pi_js_compat::process_env::set("PI_COMPUTER_USE", "1");
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    factory
        .call(child_input(
            &env,
            child_agent(&env, "child_computer", "Computer use child"),
            SpawnContext::Fresh,
            "Inspect the screen",
        ))
        .await
        .expect("child");
    // The session the production factory would run, from the options it built, in the parent's
    // control DB (in production both use the default one).
    let mut child_options = captured.options.lock().unwrap().take().expect("child session options");
    child_options.control_db_path = Some(env.control_db.as_str().into());
    let child = create_agent_session(child_options)
        .await
        .expect("child session")
        .session;
    let (parent_file, parent_id) = {
        let manager = lock_session_manager(&env.session_manager);
        (
            manager.get_session_file().cloned().expect("parent file"),
            manager.get_session_id().clone(),
        )
    };
    let set_parent_flag = |enabled| {
        write_session_computer_use(env.control_db.as_str(), parent_file.clone(), parent_id.clone(), enabled)
            .expect("write computer use");
    };

    assert_eq!(probes(&child).await, ["absent", "absent"]);
    assert_eq!(probes(&env.session).await, ["absent", "absent"]);
    set_parent_flag(true);
    assert_eq!(
        probes(&child).await,
        ["1", "1"],
        "a running sub-agent gets it at its next call"
    );
    assert_eq!(probes(&env.session).await, ["1", "1"]);
    set_parent_flag(false);
    assert_eq!(probes(&child).await, ["absent", "absent"]);
    assert_eq!(probes(&env.session).await, ["absent", "absent"]);
}
