use futures_util::FutureExt as _;

/// The hash that a real turn of this session would record on its assistant message.
pub fn cached_prefix_hash(session: &pi_coding_agent::core::agent_session::AgentSession) -> Option<String> {
    let request = session.agent().next_request(None).now_or_never();
    let (context, options) = request.expect("no pending context hook").expect("next request");
    Some(context.prefix_hash(options.reasoning))
}
