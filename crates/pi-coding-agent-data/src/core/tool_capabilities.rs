//! Tool capability name lists (`core/tool-capabilities.ts`).

pub const CHILD_DISABLED_AGENT_TOOL_NAMES: [&str; 9] = [
    "agent_viewer",
    "answer_question",
    "answer_user_question",
    "attach_session_agent",
    "close_agent",
    "set_agent_model",
    "rename_agent",
    "steer_agent",
    "manage_questions",
];

pub const SUPERVISOR_ONLY_TOOL_NAMES: [&str; 2] = ["ask_supervisor", "manage_goal"];

/// Tools a `networkAccess: "disabled"` session cannot have: they reach the network or run
/// processes from the Pi host process, where bwrap cannot contain them.
pub const NETWORK_DISABLED_TOOL_NAMES: [&str; 8] = [
    "web_search",
    "subscription_quota",
    "image_gen",
    "browser-cli",
    "ask_secret",
    "outline",
    "symbol",
    "references",
];

pub static STANDALONE_DISABLED_TOOL_NAMES: std::sync::LazyLock<indexmap::IndexSet<&'static str>> =
    std::sync::LazyLock::new(|| {
        CHILD_DISABLED_AGENT_TOOL_NAMES
            .into_iter()
            .chain(SUPERVISOR_ONLY_TOOL_NAMES)
            .chain([
                "wait_agent",
                "spawn_agent",
                "list_agents",
                "send_agent_message",
                "contact_parent",
                "list_sessions",
                "channel_post",
                "resume_session",
            ])
            .collect()
    });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_disabled_tools_have_exact_order_and_membership() {
        assert_eq!(
            STANDALONE_DISABLED_TOOL_NAMES.iter().copied().collect::<Vec<_>>(),
            [
                "agent_viewer",
                "answer_question",
                "answer_user_question",
                "attach_session_agent",
                "close_agent",
                "set_agent_model",
                "rename_agent",
                "steer_agent",
                "manage_questions",
                "ask_supervisor",
                "manage_goal",
                "wait_agent",
                "spawn_agent",
                "list_agents",
                "send_agent_message",
                "contact_parent",
                "list_sessions",
                "channel_post",
                "resume_session",
            ]
        );
        for name in [
            "Spawn_agent",
            "spawn_agent ",
            " spawn_agent",
            "constructor",
            "__proto__",
            "toString",
            "",
        ] {
            assert!(
                !STANDALONE_DISABLED_TOOL_NAMES.contains(name),
                "unexpected member {name:?}"
            );
        }
    }
}
