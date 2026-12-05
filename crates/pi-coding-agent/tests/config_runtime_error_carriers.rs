#[test]
fn source_less_callback_messages_keep_raw_utf16_units() {
    use pi_ai::request::CallbackError;
    use pi_js_compat::js_json::JsString;
    for raw in [
        JsString::from_utf16(vec![0xd800, 0x61]),
        JsString::from_utf16(vec![0x61, 0xdc00]),
    ] {
        let errors: Vec<CallbackError> = vec![
            pi_coding_agent::core::agent_session::AgentSessionError::new(raw.clone()).into(),
            pi_coding_agent::core::session_manager::SessionManagerError::new(raw.clone()).into(),
            pi_coding_agent::core::sqlite::ControlDbError::new(raw.clone()).into(),
            pi_coding_agent::core::multi_agent_store::MultiAgentStoreError::new(raw.clone()).into(),
            pi_coding_agent::core::package_manager::PackageManagerError::new(raw.clone()).into(),
            pi_coding_agent::utils::git_worktree::WorktreeStartupError::new(raw.clone()).into(),
            pi_coding_agent::modes::interactive::theme::ThemeError::Syntax { message: raw.clone() }.into(),
        ];
        for error in errors {
            assert_eq!(error.message, raw);
            assert!(error.original.is_some());
        }
    }
}
