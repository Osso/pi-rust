use super::*;

#[test]
fn file_settings_storage_reloads_a_file_created_before_lock_acquisition() {
    let temp = TempDir::new().unwrap();
    let agent_dir = temp.path().join("agent");
    let project_dir = temp.path().join("project");
    fs::create_dir_all(&project_dir).unwrap();
    let agent_dir_js = JsString::from(agent_dir.to_string_lossy().as_ref());
    let project_dir_js = JsString::from(project_dir.to_string_lossy().as_ref());
    let mut storage = FileSettingsStorage::new(&project_dir_js, &agent_dir_js).unwrap();
    let settings_path = agent_dir.join("settings.json");
    let mut calls = 0;

    storage
        .with_lock(SettingsScope::Global, &mut |current| {
            calls += 1;
            if calls == 1 {
                fs::create_dir_all(&agent_dir).unwrap();
                fs::write(&settings_path, r#"{"theme":"light"}"#).unwrap();
            }
            let mut settings = current.map_or_else(|| json!({}), |text| serde_json::from_str(text).unwrap());
            settings["defaultModel"] = json!("model-a");
            Some(settings.to_string())
        })
        .unwrap();

    assert_eq!(calls, 2, "storage must reload after the file appears");
    assert_eq!(
        read_json(&settings_path),
        json!({"theme":"light","defaultModel":"model-a"})
    );
}

#[test]
fn four_second_settings_lock_blocks_global_save() {
    let workspace = Workspace::new();
    let original_settings = "{ \"theme\": \"light\" }\n";
    workspace.write_global(original_settings);
    let mut manager = workspace.manager();
    let lock_path = workspace.agent_dir.join("settings.json.lock");
    fs::create_dir(&lock_path).unwrap();
    let lock = fs::File::open(&lock_path).unwrap();
    lock.set_modified(SystemTime::now() - Duration::from_secs(4)).unwrap();
    let lock_mtime = lock.metadata().unwrap().modified().unwrap();

    manager.set_theme(&JsString::from("dark"));
    manager.flush();

    let errors = manager.drain_errors();
    assert_eq!(errors.len(), 1, "a four-second-old lock must block the save");
    assert_eq!(errors[0].scope, SettingsScope::Global);
    assert_eq!(errors[0].message, "Lock file is already being held");
    let settings_path = workspace.agent_dir.join("settings.json");
    assert_eq!(fs::read(settings_path).unwrap(), original_settings.as_bytes());
    assert_eq!(fs::metadata(lock_path).unwrap().modified().unwrap(), lock_mtime);
}

#[test]
fn mermaid_mode_defaults_merges_and_persists_without_losing_siblings() {
    use pi_coding_agent::core::settings_manager::MermaidRenderingMode::{Final, Off, Streaming};
    let workspace = Workspace::new();
    assert_eq!(workspace.manager().get_mermaid_rendering_mode(), Streaming);
    workspace.write_global(r#"{"markdown":{"mermaid":"off","codeBlockIndent":"--","extra":1}}"#);
    workspace.write_project(r#"{"markdown":{"mermaid":"final","projectExtra":2}}"#);
    let mut manager = workspace.manager();
    assert_eq!(manager.get_mermaid_rendering_mode(), Final);
    assert_eq!(workspace.untrusted().get_mermaid_rendering_mode(), Off);
    manager.set_mermaid_rendering_mode(Streaming);
    manager.flush();
    assert_eq!(
        workspace.global()["markdown"],
        json!({"mermaid":"streaming","codeBlockIndent":"--","extra":1})
    );
    assert_eq!(manager.get_mermaid_rendering_mode(), Final);
    workspace.write_project(r#"{"markdown":{"mermaid":"invalid"}}"#);
    assert_eq!(workspace.manager().get_mermaid_rendering_mode(), Streaming);
}

#[test]
fn preserves_external_settings_added_after_startup() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"theme":"dark","defaultModel":"claude-sonnet"}"#);
    let mut manager = workspace.manager();

    workspace.write_global(r#"{"theme":"dark","defaultModel":"claude-sonnet","enabledModels":["claude-opus-4-5"]}"#);
    manager.set_default_thinking_level(pi_agent_core::harness::ThinkingLevel::High);
    manager.flush();

    let saved = workspace.global();
    assert_eq!(saved["enabledModels"], json!(["claude-opus-4-5"]));
    assert_eq!(saved["defaultThinkingLevel"], "high");
    assert_eq!(saved["theme"], "dark");
    assert_eq!(saved["defaultModel"], "claude-sonnet");
}

#[test]
fn save_keeps_a_settings_file_that_became_empty() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"theme":"dark"}"#);
    let mut manager = workspace.manager();

    workspace.write_global("");
    manager.set_default_thinking_level(pi_agent_core::harness::ThinkingLevel::High);
    manager.flush();

    assert_eq!(
        fs::read_to_string(workspace.agent_dir.join("settings.json")).unwrap(),
        ""
    );
    assert_eq!(
        manager.drain_errors().len(),
        1,
        "the empty file is reported as invalid JSON"
    );
}

#[test]
fn in_memory_changes_override_file_changes_for_the_same_key() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"theme":"dark"}"#);
    let mut manager = workspace.manager();

    workspace.write_global(r#"{"theme":"dark","defaultThinkingLevel":"low"}"#);
    manager.set_default_thinking_level(pi_agent_core::harness::ThinkingLevel::High);
    manager.flush();

    assert_eq!(workspace.global()["defaultThinkingLevel"], "high");
}

#[test]
fn repinned_settings_merge_recursively_and_keep_runtime_overrides() {
    let workspace = Workspace::new();
    workspace.write_global(
        r#"{"nested":{"child":{"global":1,"shared":"global"}},"compaction":{"keepRecentMessages":7,"thresholdTokens":90000},"supervisorModel":"openai/global","sandboxProfile":"read-only"}"#,
    );
    workspace.write_project(
        r#"{"nested":{"child":{"project":2,"shared":"project"}},"compaction":{"backgroundStartTokens":50000}}"#,
    );
    let mut manager = workspace.manager();
    let overrides = settings(json!({
        "nested": {"child": {"override": 3}},
        "compaction": {"thresholdTokens": 120000},
        "supervisorModel": "openai/override",
        "sandboxProfile": "full-access"
    }));
    manager.apply_overrides(&overrides);

    let merged = manager.get_merged_settings();
    assert_eq!(merged["nested"]["child"]["global"], JsValue::from(json!(1)));
    assert_eq!(merged["nested"]["child"]["project"], JsValue::from(json!(2)));
    assert_eq!(merged["nested"]["child"]["override"], JsValue::from(json!(3)));
    assert_eq!(merged["nested"]["child"]["shared"], JsValue::from(json!("project")));
    assert_eq!(manager.get_supervisor_model(), Some(&JsString::from("openai/override")));
    assert_eq!(manager.get_configured_sandbox_profile(), SandboxProfileName::FullAccess);
    assert_eq!(manager.get_sandbox_profile(), SandboxProfileName::FullAccess);
    let compaction = manager.get_compaction_settings().unwrap();
    assert_eq!(compaction.threshold_tokens, Some(120000.0));
    assert_eq!(
        merged["compaction"]["backgroundStartTokens"],
        JsValue::from(json!(50000))
    );
    assert_eq!(compaction.keep_recent_messages, 7.0);

    manager.reload();
    assert_eq!(
        manager.get_merged_settings()["nested"]["child"]["override"],
        JsValue::from(json!(3))
    );
    manager.set_theme(&JsString::from("light"));
    manager.flush();
    assert_eq!(workspace.global()["compaction"]["thresholdTokens"], 90000);
    assert_eq!(workspace.global()["compaction"]["keepRecentMessages"], 7);
    assert_eq!(workspace.project()["compaction"]["backgroundStartTokens"], 50000);
}

#[test]
fn removed_compaction_percentage_is_reported_on_load() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"compaction":{"thresholdPercent":50,"enabled":true}}"#);
    let mut manager = workspace.manager();
    let errors = manager.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].scope, SettingsScope::Global);
    assert_eq!(
        errors[0].message,
        "compaction.thresholdPercent was removed and is ignored; set compaction.thresholdTokens"
    );
}

#[test]
fn removed_compaction_percentage_is_reported_when_trusted_and_on_reload() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"compaction":{"thresholdTokens":500000}}"#);
    workspace.write_project("{}");
    let mut manager = workspace.manager();

    manager.set_project_trusted(false);
    workspace.write_project(r#"{"compaction":{"thresholdPercent":40}}"#);
    manager.set_project_trusted(true);

    let removed = "compaction.thresholdPercent was removed and is ignored; set compaction.thresholdTokens";
    let trust_errors = manager.drain_errors();
    assert_eq!(trust_errors.len(), 1);
    assert_eq!(trust_errors[0].scope, SettingsScope::Project);
    assert_eq!(trust_errors[0].message, removed);

    workspace.write_global(r#"{"compaction":{"thresholdPercent":50}}"#);
    manager.reload();
    let reload_errors = manager.drain_errors();
    assert_eq!(reload_errors.len(), 2);
    assert_eq!(reload_errors[0].scope, SettingsScope::Global);
    assert_eq!(reload_errors[1].scope, SettingsScope::Project);
    assert!(reload_errors.iter().all(|error| error.message == removed));
}

#[test]
fn higher_scope_approval_policy_replaces_a_conflicting_preset() {
    for (global, project, expected) in [
        (
            r#"{"approvalPreset":"never-ask-deny","approvalPolicy":"never"}"#,
            r#"{"approvalPolicy":"auto-approve"}"#,
            ApprovalPresetName::AutoApprove,
        ),
        (
            r#"{"approvalPreset":"auto-approve","approvalPolicy":"auto-approve"}"#,
            r#"{"approvalPolicy":"never"}"#,
            ApprovalPresetName::NeverAskDeny,
        ),
        (
            r#"{"approvalPreset":"llm-approved-ask","approvalPolicy":"on-request"}"#,
            "{}",
            ApprovalPresetName::LlmApprovedAsk,
        ),
    ] {
        let workspace = Workspace::new();
        workspace.write_global(global);
        workspace.write_project(project);
        assert_eq!(workspace.manager().get_approval_preset(), expected);
    }
}

#[test]
fn empty_and_non_object_settings_files_are_reported() {
    let workspace = Workspace::new();
    workspace.write_global("");
    let mut manager = workspace.manager();
    let errors = manager.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].scope, SettingsScope::Global);
    assert!(manager.get_global_settings().is_empty());

    workspace.write_global("[]");
    manager.reload();
    let errors = manager.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].scope, SettingsScope::Global);
    assert_eq!(errors[0].message, "Settings must be a JSON object");
}

#[test]
fn non_object_settings_files_report_errors_for_both_scopes() {
    let workspace = Workspace::new();
    workspace.write_global("[]");
    workspace.write_project("null");
    let mut manager = workspace.manager();

    let errors = manager.drain_errors();
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0].scope, SettingsScope::Global);
    assert_eq!(errors[1].scope, SettingsScope::Project);
    assert!(
        errors
            .iter()
            .all(|error| error.message == "Settings must be a JSON object")
    );
}

#[test]
fn retry_defaults_match_the_source() {
    let manager = SettingsManager::in_memory(Settings::new(), SettingsManagerCreateOptions::default());
    let retry = manager.get_retry_settings().unwrap();
    assert!(retry.enabled);
    assert_eq!(retry.max_retries, 30.0);
    assert_eq!(retry.base_delay_ms, 30_000.0);
    assert_eq!(manager.get_provider_retry_settings().max_retry_delay_ms, 60_000.0);
}

#[test]
fn project_enabled_models_override_global() {
    let mut storage = pi_coding_agent::core::settings_manager::InMemorySettingsStorage::new();
    storage.set(
        SettingsScope::Global,
        Some(r#"{"enabledModels":["global/model"]}"#.to_owned()),
    );
    storage.set(SettingsScope::Project, Some(r#"{"enabledModels":[]}"#.to_owned()));
    let mut manager = SettingsManager::from_storage(Box::new(storage), SettingsManagerCreateOptions::default());

    assert_eq!(manager.get_enabled_models(), Some(Vec::new()));
    manager
        .set_enabled_models(Some(&[JsString::from("faux/faux-1")]), SettingsScope::Project)
        .unwrap();
    assert_eq!(manager.get_enabled_models(), Some(vec![JsString::from("faux/faux-1")]));
}

#[test]
fn project_settings_cannot_configure_the_supervisor_session() {
    for (global, expected) in [
        ("{}", None),
        (r#"{"supervisor":{"sessionId":"global"}}"#, Some("global")),
    ] {
        let mut storage = pi_coding_agent::core::settings_manager::InMemorySettingsStorage::new();
        storage.set(SettingsScope::Global, Some(global.to_owned()));
        storage.set(
            SettingsScope::Project,
            Some(r#"{"supervisor":{"sessionId":"project"}}"#.to_owned()),
        );
        let manager = SettingsManager::from_storage(Box::new(storage), SettingsManagerCreateOptions::default());
        assert_eq!(
            manager.get_supervisor_session_id(),
            expected.map(JsString::from).as_ref()
        );
    }
}

#[test]
fn agent_profiles_use_builtin_defaults_and_overrides() {
    let manager = SettingsManager::in_memory(Settings::new(), SettingsManagerCreateOptions::default());
    let explore = manager.get_agent_profile(&JsString::from("explore")).unwrap();
    assert_eq!(explore["model"], JsValue::String("openai/gpt-5-mini".into()));
    assert_eq!(explore["thinkingLevel"], JsValue::String("low".into()));
    let browser = manager.get_agent_profile(&JsString::from("browser")).unwrap();
    assert_eq!(
        browser["tools"],
        JsValue::Array(vec![JsValue::String("browser-cli".into())])
    );
    assert!(manager.get_agent_profile(&JsString::from("unknown")).is_none());
    assert!(manager.get_agent_profile(&JsString::from("   ")).is_none());

    let manager = SettingsManager::in_memory(
        settings(json!({"agents": {"explore": {"model": "faux/explore-model", "thinkingLevel": "minimal"}}})),
        SettingsManagerCreateOptions::default(),
    );
    let explore = manager.get_agent_profile(&JsString::from("explore")).unwrap();
    assert_eq!(explore["model"], JsValue::String("faux/explore-model".into()));
}

#[test]
fn unset_approval_settings_default_to_auto_approve() {
    use pi_coding_agent::core::permissions::policy::ApprovalPolicy;
    let workspace = Workspace::new();
    let manager = workspace.manager();
    assert_eq!(manager.get_approval_policy(), ApprovalPolicy::AutoApprove);
    assert_eq!(manager.get_approval_preset(), ApprovalPresetName::AutoApprove);
    assert!(!workspace.agent_dir.join("settings.json").exists());
    assert!(!workspace.project_dir.join(".pi/settings.json").exists());
}

#[test]
fn approval_policy_persists_presets() {
    let workspace = Workspace::new();
    let mut manager = workspace.manager();
    manager.set_approval_policy(pi_coding_agent::core::permissions::policy::ApprovalPolicy::Never);
    manager.flush();
    assert_eq!(workspace.global()["approvalPolicy"], "never");

    manager
        .set_approval_preset(ApprovalPresetName::LlmApprovedAsk, SettingsScope::Global)
        .unwrap();
    manager.flush();
    let saved = workspace.global();
    assert_eq!(saved["approvalPreset"], "llm-approved-ask");
    assert_eq!(saved["approvalPolicy"], "on-request");
    assert_eq!(manager.get_approval_preset(), ApprovalPresetName::LlmApprovedAsk);
}

/// `--approval-preset` is run-only (user decision 2026-12-08); a later saved choice replaces it.
#[test]
fn approval_preset_override_is_not_saved_and_yields_to_a_later_saved_choice() {
    use pi_coding_agent::core::permissions::policy::ApprovalPolicy;
    let workspace = Workspace::new();
    let mut manager = workspace.manager();
    manager.set_approval_policy(ApprovalPolicy::AutoApprove);
    manager.flush();

    manager.override_approval_preset(ApprovalPresetName::NeverAskDeny);
    assert_eq!(manager.get_approval_preset(), ApprovalPresetName::NeverAskDeny);
    assert_eq!(manager.get_approval_policy(), ApprovalPolicy::Never);
    manager.flush();
    assert_eq!(workspace.global()["approvalPreset"], "auto-approve");

    manager.set_approval_policy(ApprovalPolicy::AutoApprove);
    assert_eq!(manager.get_approval_policy(), ApprovalPolicy::AutoApprove);

    manager.override_approval_preset(ApprovalPresetName::NeverAskDeny);
    manager
        .set_approval_preset(ApprovalPresetName::AskMe, SettingsScope::Project)
        .unwrap();
    assert_eq!(manager.get_approval_preset(), ApprovalPresetName::AskMe);
    assert_eq!(manager.get_approval_policy(), ApprovalPolicy::OnRequest);
}

#[test]
fn approval_policy_follows_a_preset_saved_without_a_policy() {
    use pi_coding_agent::core::permissions::policy::ApprovalPolicy;
    for (preset, expected) in [
        ("ask-me", ApprovalPolicy::OnRequest),
        ("llm-approved-deny", ApprovalPolicy::OnRequest),
        ("never-ask-deny", ApprovalPolicy::Never),
        ("auto-approve", ApprovalPolicy::AutoApprove),
    ] {
        let manager = SettingsManager::in_memory(
            settings(json!({"approvalPreset": preset})),
            SettingsManagerCreateOptions::default(),
        );
        assert_eq!(manager.get_approval_policy(), expected, "preset={preset}");
    }
    let explicit = SettingsManager::in_memory(
        settings(json!({"approvalPreset": "never-ask-deny", "approvalPolicy": "auto-approve"})),
        SettingsManagerCreateOptions::default(),
    );
    assert_eq!(explicit.get_approval_policy(), ApprovalPolicy::AutoApprove);
}

#[test]
fn legacy_llm_approved_preset_migrates_to_deny() {
    let manager = SettingsManager::in_memory(
        settings(json!({"approvalPreset": "llm-approved"})),
        SettingsManagerCreateOptions::default(),
    );
    assert_eq!(manager.get_approval_preset(), ApprovalPresetName::LlmApprovedDeny);
}

#[test]
fn project_approval_preset_writes_project_settings_only() {
    let workspace = Workspace::new();
    let mut manager = workspace.manager();

    manager
        .set_approval_preset(ApprovalPresetName::NeverAskDeny, SettingsScope::Project)
        .unwrap();
    manager.flush();

    assert!(!workspace.agent_dir.join("settings.json").exists());
    let project = workspace.project();
    assert_eq!(project["approvalPreset"], "never-ask-deny");
    assert_eq!(project["approvalPolicy"], "never");
    assert_eq!(
        manager.get_approval_policy(),
        pi_coding_agent::core::permissions::policy::ApprovalPolicy::Never
    );
}

#[test]
fn project_settings_directory_blocked_by_a_file_reports_the_node_mkdir_error() {
    let workspace = Workspace::new();
    let dot_pi = workspace.project_dir.join(".pi");
    fs::remove_dir(&dot_pi).unwrap();
    fs::write(&dot_pi, "not a directory").unwrap();
    let mut manager = workspace.manager();
    manager.drain_errors();

    manager
        .set_approval_preset(ApprovalPresetName::NeverAskDeny, SettingsScope::Project)
        .unwrap();
    manager.flush();

    let errors = manager.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors[0].message,
        format!("EEXIST: file already exists, mkdir '{}'", dot_pi.display()).as_str()
    );
}

#[test]
fn sandbox_profile_precedence_and_persistence() {
    let manager = SettingsManager::in_memory(Settings::new(), SettingsManagerCreateOptions::default());
    assert_eq!(manager.get_sandbox_profile(), SandboxProfileName::WorkspaceWrite);
    assert_eq!(manager.get_explicit_sandbox_profile(), None);

    let workspace = Workspace::new();
    workspace.write_global(r#"{"sandboxProfile":"read-only"}"#);
    workspace.write_project(r#"{"sandboxProfile":"full-access"}"#);
    let mut manager = workspace.manager();
    assert_eq!(manager.get_sandbox_profile(), SandboxProfileName::FullAccess);
    manager.set_session_sandbox_profile(Some(SandboxProfileName::WorkspaceWrite));
    assert_eq!(
        manager.get_session_sandbox_profile(),
        Some(SandboxProfileName::WorkspaceWrite)
    );
    assert_eq!(manager.get_configured_sandbox_profile(), SandboxProfileName::FullAccess);
    assert_eq!(
        manager.get_explicit_sandbox_profile(),
        Some(SandboxProfileName::WorkspaceWrite)
    );
    assert_eq!(
        manager.get_merged_settings()["sandboxProfile"],
        JsValue::String("workspace-write".into())
    );

    manager.set_session_sandbox_profile(None);
    assert_eq!(
        manager.get_explicit_sandbox_profile(),
        Some(SandboxProfileName::FullAccess)
    );

    manager
        .set_sandbox_profile(SandboxProfileName::ReadOnly, SettingsScope::Project)
        .unwrap();
    manager.flush();
    assert_eq!(workspace.project()["sandboxProfile"], "read-only");
}

#[test]
fn permission_membership_rejects_unpaired_settings_values_without_repair() {
    for (global, project, expected) in [
        (
            r#"{"approvalPolicy":"never","approvalPreset":"ask-me\ud800","sandboxProfile":"full-access"}"#,
            r#"{"sandboxProfile":"read-only\udc00"}"#,
            Some(SandboxProfileName::FullAccess),
        ),
        (
            r#"{"approvalPolicy":"never","approvalPreset":"\udc00","sandboxProfile":"full-access\ud800"}"#,
            r"{}",
            None,
        ),
        (
            r#"{"approvalPolicy":"never","approvalPreset":"\ud800","sandboxProfile":"\udc00"}"#,
            r#"{"sandboxProfile":"read-only"}"#,
            Some(SandboxProfileName::ReadOnly),
        ),
    ] {
        let workspace = Workspace::new();
        workspace.write_global(global);
        workspace.write_project(project);
        let manager = workspace.manager();
        assert_eq!(manager.get_approval_preset(), ApprovalPresetName::NeverAskDeny);
        assert_eq!(manager.get_explicit_sandbox_profile(), expected);
    }
}
