use super::*;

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

/// QA r146 EEF-2: hand-edited out-of-range values load as the nearest documented bound.
#[test]
fn loaded_ranged_numbers_are_clamped_to_their_documented_range() {
    let workspace = Workspace::new();
    for (raw, padding, visible) in [
        (r#"{"editorPaddingX":99,"autocompleteMaxVisible":99}"#, 3.0, 20.0),
        (r#"{"editorPaddingX":-4,"autocompleteMaxVisible":1}"#, 0.0, 3.0),
        (r#"{"editorPaddingX":2.7,"autocompleteMaxVisible":7.9}"#, 2.0, 7.0),
    ] {
        workspace.write_global(raw);
        let manager = workspace.manager();
        assert_eq!(manager.get_editor_padding_x(), padding, "{raw}");
        assert_eq!(manager.get_autocomplete_max_visible(), visible, "{raw}");
    }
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

/// A change while a settings file is invalid applies for this run, leaves the file as it is and
/// is reported once per scope as a failed save (QA r144 EEB-3, decided 2026-12-11).
#[test]
fn change_while_a_settings_file_is_invalid_applies_in_memory_and_is_reported_once() {
    let workspace = Workspace::new();
    let broken = r#"{"defaultProvider": "mock", BROKEN"#;
    workspace.write_global(broken);
    workspace.write_project(broken);
    let mut manager = workspace.manager();
    manager.drain_errors();

    manager.set_default_thinking_level(pi_agent_core::harness::ThinkingLevel::Minimal);
    manager.set_theme(&JsString::from("dark"));
    manager
        .set_approval_preset(ApprovalPresetName::NeverAskDeny, SettingsScope::Project)
        .unwrap();
    manager.flush();

    assert_eq!(
        manager.get_default_thinking_level(),
        Some(pi_agent_core::harness::ThinkingLevel::Minimal)
    );
    assert_eq!(manager.get_approval_preset(), ApprovalPresetName::NeverAskDeny);
    let global_path = workspace.agent_dir.join("settings.json");
    let project_path = workspace.project_dir.join(".pi/settings.json");
    let not_saved = |path: &Path| {
        format!(
            "Settings not saved: {} is invalid; the change applies only to this run",
            path.display()
        )
    };
    let errors: Vec<_> = manager
        .drain_errors()
        .into_iter()
        .map(|error| (error.scope, error.message.to_utf8_lossy()))
        .collect();
    assert_eq!(
        errors,
        [
            (SettingsScope::Global, not_saved(&global_path)),
            (SettingsScope::Project, not_saved(&project_path)),
        ]
    );
    assert_eq!(fs::read_to_string(global_path).unwrap(), broken);
    assert_eq!(fs::read_to_string(project_path).unwrap(), broken);
}
