use super::*;
use std::collections::HashSet;

#[test]
fn issued_execution_capability_is_required_only_for_orchestrators() {
    let issued = create_multi_agent_execution_capability();
    assert!(validate_multi_agent_runtime_role(None, None).is_ok());
    assert!(validate_multi_agent_runtime_role(Some(MultiAgentRuntimeRole::Orchestrator), None).is_err());
    assert!(validate_multi_agent_runtime_role(Some(MultiAgentRuntimeRole::Orchestrator), Some(issued)).is_ok());

    for (role, name) in [
        (None, "standalone"),
        (Some(MultiAgentRuntimeRole::Standalone), "standalone"),
        (Some(MultiAgentRuntimeRole::Child), "child"),
        (Some(MultiAgentRuntimeRole::Observer), "observer"),
    ] {
        let error = validate_multi_agent_runtime_role(role, Some(issued)).expect_err(name);
        assert_eq!(
            error.message(),
            &JsString::from(format!(
                "Multi-agent {name} runtime cannot receive execution capability"
            ))
        );
    }
}

#[test]
fn session_tool_filter_preserves_standalone_and_end_turn_precedence() {
    let allowed = HashSet::from(["agent_viewer".to_owned(), "rename_agent".to_owned(), "read".to_owned()]);
    let excluded = HashSet::from(["read".to_owned(), "end_turn".to_owned()]);

    assert!(!is_allowed_session_tool("agent_viewer", Some(&allowed), None, true));
    assert!(is_allowed_session_tool("agent_viewer", Some(&allowed), None, false));
    assert!(!is_allowed_session_tool("rename_agent", Some(&allowed), None, true));
    assert!(is_allowed_session_tool("rename_agent", Some(&allowed), None, false));
    assert!(is_allowed_session_tool("read", Some(&allowed), None, false));
    assert!(!is_allowed_session_tool("read", Some(&allowed), Some(&excluded), false));
    assert!(is_allowed_session_tool("grep", None, None, false));
    assert!(is_allowed_session_tool(
        "end_turn",
        Some(&HashSet::new()),
        Some(&excluded),
        true
    ));
}
