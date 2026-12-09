use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use pi_coding_agent::core::permissions::presets::{ApprovalPresetName, SandboxProfileName};
use pi_coding_agent::core::settings_manager::{
    DefaultProjectTrust, DoubleEscapeAction, FileSettingsStorage, Settings, SettingsManager,
    SettingsManagerCreateOptions, SettingsScope, SettingsStorage, TreeFilterMode,
};
use serde_json::{Value, json};
use tempfile::TempDir;

struct Workspace {
    _temp: TempDir,
    agent_dir: PathBuf,
    project_dir: PathBuf,
}

impl Workspace {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let agent_dir = temp.path().join("agent");
        let project_dir = temp.path().join("project");
        fs::create_dir_all(&agent_dir).unwrap();
        fs::create_dir_all(project_dir.join(".pi")).unwrap();
        Self {
            _temp: temp,
            agent_dir,
            project_dir,
        }
    }

    fn manager(&self) -> SettingsManager {
        SettingsManager::create(
            &JsString::from(self.project_dir.to_string_lossy().as_ref()),
            Some(&JsString::from(self.agent_dir.to_string_lossy().as_ref())),
            SettingsManagerCreateOptions::default(),
        )
        .unwrap()
    }

    fn untrusted(&self) -> SettingsManager {
        SettingsManager::create(
            &JsString::from(self.project_dir.to_string_lossy().as_ref()),
            Some(&JsString::from(self.agent_dir.to_string_lossy().as_ref())),
            SettingsManagerCreateOptions {
                project_trusted: Some(false),
            },
        )
        .unwrap()
    }

    fn write_global(&self, content: &str) {
        fs::write(self.agent_dir.join("settings.json"), content).unwrap();
    }

    fn write_project(&self, content: &str) {
        fs::write(self.project_dir.join(".pi").join("settings.json"), content).unwrap();
    }

    fn global(&self) -> Value {
        read_json(&self.agent_dir.join("settings.json"))
    }

    fn project(&self) -> Value {
        read_json(&self.project_dir.join(".pi").join("settings.json"))
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn settings(value: Value) -> Settings {
    JsValue::from(value).as_object().unwrap().clone()
}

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

#[test]
fn packages_migration_keeps_local_extensions_and_filter_objects() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"extensions":["/local/ext.ts","./relative/ext.ts"]}"#);
    let manager = workspace.manager();
    assert_eq!(manager.get_packages().unwrap(), Vec::new());
    assert_eq!(
        manager.get_extension_paths(),
        vec!["/local/ext.ts", "./relative/ext.ts"]
    );

    workspace.write_global(
        r#"{"packages":["npm:simple-pkg",{"source":"npm:shitty-extensions","extensions":["extensions/oracle.ts"],"skills":[]}]}"#,
    );
    let manager = workspace.manager();
    let packages = manager.get_packages().unwrap();
    assert_eq!(packages.len(), 2);
    assert_eq!(
        packages[0],
        pi_coding_agent::core::settings_manager::PackageSource::Name("npm:simple-pkg".to_owned().into())
    );
    let pi_coding_agent::core::settings_manager::PackageSource::Filter(filter) = &packages[1] else {
        panic!("expected filter package");
    };
    assert_eq!(filter.source, "npm:shitty-extensions");
    assert_eq!(filter.extensions, Some(vec![JsString::from("extensions/oracle.ts")]));
    assert_eq!(filter.skills, Some(Vec::new()));
}

#[test]
fn reload_reads_disk_and_keeps_previous_settings_on_invalid_json() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"theme":"dark","extensions":["/before.ts"]}"#);
    let mut manager = workspace.manager();

    workspace.write_global(r#"{"theme":"light","extensions":["/after.ts"],"defaultModel":"claude-sonnet"}"#);
    manager.reload();
    assert_eq!(manager.get_theme(), Some(&JsString::from("light")));
    assert_eq!(manager.get_extension_paths(), vec!["/after.ts"]);
    assert_eq!(manager.get_default_model(), Some(&JsString::from("claude-sonnet")));

    workspace.write_global("{ invalid json");
    manager.reload();
    assert_eq!(manager.get_theme(), Some(&JsString::from("light")));
}

#[test]
fn slash_separated_themes_are_settings_not_fixed_themes() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"theme":"light/dark"}"#);
    let manager = workspace.manager();
    assert_eq!(manager.get_theme(), None);
    assert_eq!(manager.get_theme_setting(), Some(&JsString::from("light/dark")));
}

#[test]
fn drains_load_errors_once() {
    let workspace = Workspace::new();
    workspace.write_global("{ invalid global json");
    workspace.write_project("{ invalid project json");
    let mut manager = workspace.manager();

    let mut scopes: Vec<&str> = manager
        .drain_errors()
        .into_iter()
        .map(|error| error.scope.as_str())
        .collect();
    scopes.sort_unstable();
    assert_eq!(scopes, vec!["global", "project"]);
    assert!(manager.drain_errors().is_empty());
}

#[test]
fn untrusted_projects_skip_reads_and_reject_writes() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"theme":"global","defaultProjectTrust":"always"}"#);
    workspace.write_project(r#"{"theme":"project","defaultProjectTrust":"never","packages":["npm:existing"]}"#);
    let mut manager = workspace.untrusted();

    assert!(!manager.is_project_trusted());
    assert_eq!(manager.get_theme(), Some(&JsString::from("global")));
    assert_eq!(manager.get_project_settings(), Settings::new());
    assert_eq!(manager.get_default_project_trust(), DefaultProjectTrust::Always);

    let error = manager
        .set_project_packages(vec![pi_coding_agent::core::settings_manager::PackageSource::Name(
            "npm:new".to_owned().into(),
        )])
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Project is not trusted; refusing to write project settings"
    );
    assert_eq!(manager.get_project_settings(), Settings::new());
    assert_eq!(workspace.project()["packages"], json!(["npm:existing"]));

    manager.set_project_trusted(true);
    assert!(manager.is_project_trusted());
    assert_eq!(manager.get_theme(), Some(&JsString::from("project")));
}

#[test]
fn invalid_project_trust_defaults_to_ask() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"defaultProjectTrust":"sometimes"}"#);
    let manager = workspace.manager();
    assert_eq!(manager.get_default_project_trust(), DefaultProjectTrust::Ask);
}

#[test]
fn reading_project_settings_does_not_create_the_config_directory() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"theme":"dark"}"#);
    fs::remove_dir_all(workspace.project_dir.join(".pi")).unwrap();

    let mut manager = workspace.manager();
    assert!(!workspace.project_dir.join(".pi").exists());
    assert_eq!(manager.get_theme(), Some(&JsString::from("dark")));

    manager
        .set_project_packages(vec![pi_coding_agent::core::settings_manager::PackageSource::Name(
            "npm:test-pkg".to_owned().into(),
        )])
        .unwrap();
    manager.flush();
    assert!(workspace.project_dir.join(".pi").join("settings.json").exists());
}

#[test]
fn http_idle_timeout_defaults_merges_and_rejects_invalid_values() {
    let workspace = Workspace::new();
    let manager = workspace.manager();
    assert_eq!(
        manager.get_http_idle_timeout_ms().unwrap(),
        pi_coding_agent::core::http_dispatcher::DEFAULT_HTTP_IDLE_TIMEOUT_MS
    );

    workspace.write_global(r#"{"httpIdleTimeoutMs":300000}"#);
    workspace.write_project(r#"{"httpIdleTimeoutMs":0}"#);
    let manager = workspace.manager();
    assert_eq!(manager.get_http_idle_timeout_ms().unwrap(), 0);

    workspace.write_global(r#"{"httpIdleTimeoutMs":-1}"#);
    workspace.write_project("{}");
    let manager = workspace.manager();
    assert!(manager.get_http_idle_timeout_ms().is_err());
}

#[test]
fn output_pad_falls_back_for_unsupported_values() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"outputPad":2}"#);
    let manager = workspace.manager();
    assert_eq!(manager.get_output_pad(), 1);

    let mut manager = workspace.manager();
    manager.set_output_pad(0);
    manager.flush();
    let saved = workspace.global();
    assert_eq!(saved["outputPad"], 0);
}

#[test]
fn shell_command_prefix_loads_and_is_preserved_on_unrelated_saves() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"shellCommandPrefix":"shopt -s expand_aliases"}"#);
    let mut manager = workspace.manager();
    assert_eq!(
        manager.get_shell_command_prefix(),
        Some(&JsString::from("shopt -s expand_aliases"))
    );

    manager.set_theme(&JsString::from("light"));
    manager.flush();
    let saved = workspace.global();
    assert_eq!(saved["shellCommandPrefix"], "shopt -s expand_aliases");
    assert_eq!(saved["theme"], "light");

    let manager = SettingsManager::in_memory(Settings::new(), SettingsManagerCreateOptions::default());
    assert_eq!(manager.get_shell_command_prefix(), None);
}

#[test]
fn session_dir_expands_tilde_but_shell_path_is_literal() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"sessionDir":"~/sessions","shellPath":"~"}"#);
    let manager = workspace.manager();
    let home = std::env::var("HOME").unwrap();
    assert_eq!(
        manager.get_session_dir().unwrap(),
        (Some(format!("{home}/sessions"))).map(JsString::from)
    );
    assert_eq!(manager.get_shell_path(), Some(JsString::from("~".to_owned())));

    workspace.write_global(r#"{"sessionDir":"/tmp/sessions","shellPath":"/bin/zsh"}"#);
    let manager = workspace.manager();
    assert_eq!(
        manager.get_session_dir().unwrap(),
        Some(JsString::from("/tmp/sessions".to_owned()))
    );

    // Frozen `normalizePath` throws for a file URL with a host instead of returning the raw value.
    workspace.write_global(r#"{"sessionDir":"file://nas/shared/sessions"}"#);
    let error = workspace.manager().get_session_dir().unwrap_err();
    assert!(error.native_error().is_some(), "Node error identity");
    assert_eq!(
        error.message(),
        &JsString::from("File URL host must be \"localhost\" or empty on linux")
    );
    assert_eq!(manager.get_shell_path(), Some(JsString::from("/bin/zsh".to_owned())));

    let manager = SettingsManager::in_memory(Settings::new(), SettingsManagerCreateOptions::default());
    assert_eq!(manager.get_session_dir().unwrap(), None);
    assert_eq!(manager.get_shell_path(), None);
}

#[test]
fn miscellaneous_toggles_round_trip() {
    let workspace = Workspace::new();
    let mut manager = workspace.manager();
    manager.set_double_escape_action(DoubleEscapeAction::Fork);
    manager.set_tree_filter_mode(TreeFilterMode::LabeledOnly);
    manager.set_show_hardware_cursor(true);
    manager.set_editor_padding_x(9.0);
    manager.set_autocomplete_max_visible(1.0);
    manager.set_image_width_cells(3.9);
    manager.set_show_terminal_progress(true);
    manager.set_image_auto_resize(false);
    manager.set_block_images(true);
    manager.flush();

    let saved = workspace.global();
    assert_eq!(saved["doubleEscapeAction"], "fork");
    assert_eq!(saved["treeFilterMode"], "labeled-only");
    assert_eq!(saved["showHardwareCursor"], true);
    assert_eq!(saved["editorPaddingX"], 3);
    assert_eq!(saved["autocompleteMaxVisible"], 3);
    assert_eq!(saved["terminal"]["imageWidthCells"], 3);
    assert_eq!(saved["terminal"]["showTerminalProgress"], true);
    assert_eq!(saved["images"]["autoResize"], false);
    assert_eq!(saved["images"]["blockImages"], true);
}

#[test]
fn analytics_generates_a_tracking_id_on_first_opt_in() {
    let workspace = Workspace::new();
    let mut manager = workspace.manager();
    assert!(!manager.get_enable_analytics());
    manager.set_enable_analytics(true).unwrap();
    manager.flush();
    assert!(manager.get_enable_analytics());
    let tracking_id = manager.get_tracking_id().unwrap().to_owned();
    assert_eq!(tracking_id.len(), 36);

    manager.set_enable_analytics(true).unwrap();
    manager.flush();
    assert_eq!(manager.get_tracking_id(), Some(&tracking_id));
}

#[test]
fn nested_scope_overlay_merges_grandchildren() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"agents":{"implement":{"model":"global","tools":["read"]}},"retry":{"provider":{"timeoutMs":10,"maxRetries":2}},"permissionRules":{"allow":{"read":["global"]}}}"#);
    workspace.write_project(r#"{"agents":{"implement":{"thinkingLevel":"low"}},"retry":{"provider":{"maxRetries":3}},"permissionRules":{"allow":{"write":["project"]}}}"#);
    let manager = workspace.manager();
    let merged = manager.get_merged_settings();
    assert_eq!(
        merged["agents"]["implement"],
        json!({"model":"global","tools":["read"],"thinkingLevel":"low"}).into()
    );
    assert_eq!(
        merged["retry"]["provider"],
        json!({"timeoutMs":10,"maxRetries":3}).into()
    );
    assert_eq!(
        merged["permissionRules"]["allow"],
        json!({"read":["global"],"write":["project"]}).into()
    );
}

#[test]
fn package_filter_round_trip_keeps_unknown_properties_and_original_order() {
    let workspace = Workspace::new();
    let expected = "{\n  \"packages\": [\n    {\n      \"skills\": [\n        \"skill\"\n      ],\n      \"unknown\": {\n        \"keep\": true\n      },\n      \"source\": \"npm:original\"\n    }\n  ]\n}";
    workspace.write_global(expected);
    let mut manager = workspace.manager();
    let packages = manager.get_packages().unwrap();
    manager.set_packages(packages);
    manager.flush();
    assert_eq!(
        fs::read_to_string(workspace.agent_dir.join("settings.json")).unwrap(),
        expected
    );
    let mut packages = manager.get_packages().unwrap();
    let pi_coding_agent::core::settings_manager::PackageSource::Filter(filter) = &mut packages[0] else {
        panic!("filter fixture");
    };
    filter.source = "npm:edited".into();
    manager.set_packages(packages);
    manager.flush();
    assert_eq!(
        fs::read_to_string(workspace.agent_dir.join("settings.json")).unwrap(),
        expected.replace("npm:original", "npm:edited")
    );
}

#[test]
fn invalid_timeout_text_uses_javascript_string_conversion() {
    let manager = SettingsManager::in_memory(
        settings(json!({"httpIdleTimeoutMs":"typo","websocketConnectTimeoutMs":"later"})),
        Default::default(),
    );
    assert_eq!(
        manager.get_http_idle_timeout_ms().unwrap_err().message(),
        "Invalid httpIdleTimeoutMs setting: typo"
    );
    assert_eq!(
        manager.get_websocket_connect_timeout_ms().unwrap_err().message(),
        "Invalid websocketConnectTimeoutMs setting: later"
    );
}

#[test]
fn settings_directory_read_reports_node_error() {
    let workspace = Workspace::new();
    fs::create_dir(workspace.agent_dir.join("settings.json")).unwrap();
    let errors = workspace.manager().drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].scope, SettingsScope::Global);
    assert_eq!(errors[0].message, "EISDIR: illegal operation on a directory, read");
}

#[test]
fn settings_write_failure_reports_node_open_error_and_keeps_later_scope() {
    let workspace = Workspace::new();
    let mut manager = workspace.manager();
    fs::create_dir(workspace.agent_dir.join("settings.json")).unwrap();
    manager.set_theme(&"light".into());
    manager.set_project_theme_paths(&["project-theme".into()]).unwrap();
    manager.flush();
    let errors = manager.drain_errors();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].message, "EISDIR: illegal operation on a directory, read");
    assert_eq!(workspace.project()["themes"], json!(["project-theme"]));
}

#[test]
fn shell_path_is_literal() {
    let manager = SettingsManager::in_memory(
        settings(json!({"shellPath":"~/bin/../shell"})),
        SettingsManagerCreateOptions::default(),
    );
    assert_eq!(
        manager.get_shell_path().as_ref(),
        Some(&JsString::from("~/bin/../shell"))
    );
}

#[test]
fn compaction_token_settings_match_json_value_contract() {
    use pi_coding_agent::core::compaction_threshold::{
        parse_background_compaction_start_tokens, parse_compaction_threshold_tokens,
    };
    assert_eq!(parse_compaction_threshold_tokens(None).unwrap(), None);
    assert_eq!(parse_background_compaction_start_tokens(None).unwrap(), None);
    for tokens in [1.0, 50.0, 100_000.0] {
        let value = JsValue::from(&json!(tokens));
        assert_eq!(parse_compaction_threshold_tokens(Some(&value)).unwrap(), Some(tokens));
        assert_eq!(
            parse_background_compaction_start_tokens(Some(&value)).unwrap(),
            Some(tokens)
        );
    }
    for (value, text) in [
        (json!(null), "null"),
        (json!(0), "0"),
        (json!(-1), "-1"),
        (json!(1.5), "1.5"),
        (json!("50"), "50"),
        (json!(true), "true"),
        (json!([]), ""),
        (json!({}), "[object Object]"),
    ] {
        let value = JsValue::from(&value);
        let errors = [
            (
                "thresholdTokens",
                parse_compaction_threshold_tokens(Some(&value)).unwrap_err(),
            ),
            (
                "backgroundStartTokens",
                parse_background_compaction_start_tokens(Some(&value)).unwrap_err(),
            ),
        ];
        for (name, error) in errors {
            assert_eq!(
                error.message(),
                &pi_js_compat::js_format!(
                    "Invalid compaction.{} setting: {}. Use a positive integer, or remove the setting.",
                    name,
                    text
                )
            );
        }
    }
}

#[test]
fn retry_delay_validation_reports_exact_setting_and_range() {
    for name in ["baseDelayMs", "maxBackoffMs"] {
        for (value, text) in [
            (json!(null), "null"),
            (json!(-1), "-1"),
            (json!(1.5), "1.5"),
            (json!(2147483648_i64), "2147483648"),
            (json!(9007199254740992_i64), "9007199254740992"),
            (json!("30"), "30"),
            (json!(true), "true"),
        ] {
            let mut retry = serde_json::Map::new();
            retry.insert(name.to_owned(), value);
            let manager = SettingsManager::in_memory(
                settings(json!({"retry":retry})),
                SettingsManagerCreateOptions::default(),
            );
            assert_eq!(
                manager.get_retry_settings().unwrap_err().message(),
                &pi_js_compat::js_format!(
                    "Invalid retry.{} setting: {}; expected integer milliseconds between 0 and 2147483647",
                    name,
                    text
                )
            );
        }
    }
    let manager = SettingsManager::in_memory(
        settings(json!({"retry":{"baseDelayMs":30,"maxBackoffMs":29}})),
        SettingsManagerCreateOptions::default(),
    );
    assert_eq!(
        manager.get_retry_settings().unwrap_err().message(),
        "retry.maxBackoffMs must be at least retry.baseDelayMs"
    );
}

#[test]
fn preserves_external_warning_siblings_when_toggling_one_warning() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"warnings":{"anthropicExtraUsage":true}}"#);
    let mut manager = workspace.manager();

    let mut external = workspace.global();
    external["warnings"]["extensionNotice"] = json!(false);
    fs::write(workspace.agent_dir.join("settings.json"), external.to_string()).unwrap();

    manager.set_warnings(&settings(json!({"anthropicExtraUsage": false})));
    manager.flush();

    assert_eq!(
        workspace.global()["warnings"],
        json!({"anthropicExtraUsage": false, "extensionNotice": false})
    );
}

#[test]
fn save_replaces_the_settings_file_whole_so_an_open_reader_keeps_the_old_content() {
    let workspace = Workspace::new();
    workspace.write_global(r#"{"theme":"dark"}"#);
    let reader_opened_before_save = fs::File::open(workspace.agent_dir.join("settings.json")).unwrap();
    let mut manager = workspace.manager();

    manager.set_default_thinking_level(pi_agent_core::harness::ThinkingLevel::High);
    manager.flush();

    assert_eq!(
        std::io::read_to_string(reader_opened_before_save).unwrap(),
        r#"{"theme":"dark"}"#
    );
    assert_eq!(workspace.global()["defaultThinkingLevel"], "high");
    assert_eq!(workspace.global()["theme"], "dark");
}
