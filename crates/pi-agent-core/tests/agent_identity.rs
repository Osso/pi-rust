use pi_agent_core::agent::{Agent, AgentMessage, AgentOptions};
use pi_ai::{AssistantMessage, UserContent, UserMessage, UserRole};

fn user(text: &str) -> AgentMessage {
    UserMessage {
        role: UserRole::Tag,
        content: UserContent::Text(text.into()),
        input_source: None,
        provider_native: None,
        timestamp: 0.0,
    }
    .into()
}

#[test]
fn conditional_assistant_removal_only_changes_a_matching_tail() {
    let agent = Agent::new(AgentOptions::default()).unwrap();
    let mut interrupted = AssistantMessage::empty("faux", "faux", "model", 0.0);
    interrupted.stop_reason = pi_ai::StopReason::Aborted;
    let prefix = agent.append_message(user("keep"));
    let reply = agent.append_message(interrupted.into());
    agent.remove_last_assistant_if(|stop| stop == pi_ai::StopReason::Error);
    let user_tail = agent.append_message(user("follow-up"));
    agent.remove_last_assistant_if(|_| true);
    assert_eq!(
        agent.identity_snapshot(|_| true).message_tokens(),
        &[prefix.clone(), reply, user_tail]
    );
    agent.truncate_messages(2);
    agent.remove_last_assistant_if(|stop| stop == pi_ai::StopReason::Aborted);
    assert_eq!(agent.identity_snapshot(|_| true).message_tokens(), &[prefix]);
    assert_eq!(agent.messages(), vec![user("keep")]);
}
