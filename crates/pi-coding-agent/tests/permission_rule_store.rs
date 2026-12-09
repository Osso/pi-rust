//! Ports `packages/coding-agent/test/permission-rule-store.test.ts`.

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use pi_coding_agent::core::rule_store::{
    PermissionRuleBehavior, PermissionRuleDestination, PermissionRuleStore, PermissionRuleStoreOptions,
    PermissionRuleUpdate, RuleStoreError, WritePermissionRulesOptions, build_permission_rule_content,
    write_permission_rules,
};
use serde_json::json;

fn temp_dir(name: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("pi-rules-{name}-{}-{unique}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn allow_rules_match_by_tool_name_and_exact_content() {
    let mut store = PermissionRuleStore::new(Default::default()).unwrap();
    store.add_allow_rules("bash", &["git status".to_owned().into()]);
    assert!(store.has_allow_rule("bash", &JsString::from("git status")));
    assert!(!store.has_allow_rule("bash", &JsString::from("git diff")));
    assert!(!store.has_allow_rule("read", &JsString::from("git status")));
}

#[test]
fn persisted_allow_rules_load_from_settings() {
    let settings = json!({"permissionRules": {"allow": {"bash": ["git status"]}}});
    let store = PermissionRuleStore::from_settings(Some(&JsValue::from(&settings)));
    assert!(store.has_allow_rule("bash", &JsString::from("git status")));

    let invalid = json!({"permissionRules": {"allow": {"bash": ["ok", 3], "read": "nope"}}});
    let store = PermissionRuleStore::from_settings(Some(&JsValue::from(&invalid)));
    assert!(store.has_allow_rule("bash", &JsString::from("ok")));
    assert!(!store.has_allow_rule("bash", &JsString::from("3")));
    assert!(!store.has_allow_rule("read", &JsString::from("nope")));
}

#[test]
fn rule_content_uses_bash_commands_and_compact_json_otherwise() {
    let bash = json!({"command": "git status", "timeout": 5});
    assert_eq!(
        build_permission_rule_content(
            "bash",
            &(bash.as_object().unwrap())
                .iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect()
        ),
        "git status"
    );

    let read = json!({"path": "/tmp/file.txt", "limit": 10});
    assert_eq!(
        build_permission_rule_content(
            "read",
            &(read.as_object().unwrap())
                .iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect()
        ),
        "{\"path\":\"/tmp/file.txt\",\"limit\":10}"
    );

    let bash_without_command = json!({"timeout": 5});
    assert_eq!(
        build_permission_rule_content(
            "bash",
            &(bash_without_command.as_object().unwrap())
                .iter()
                .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                .collect()
        ),
        "{\"timeout\":5}"
    );
}

fn setup() -> (PathBuf, PathBuf) {
    let cwd = temp_dir("write");
    let agent_dir = cwd.join("agent");
    fs::create_dir_all(cwd.join(".pi")).unwrap();
    fs::create_dir_all(&agent_dir).unwrap();
    fs::write(
        agent_dir.join("settings.json"),
        serde_json::to_string_pretty(&json!({"theme": "dark"})).unwrap(),
    )
    .unwrap();
    fs::write(
        cwd.join(".pi/settings.json"),
        serde_json::to_string_pretty(&json!({"extensions": ["./ext.ts"]})).unwrap(),
    )
    .unwrap();
    (cwd, agent_dir)
}

#[test]
fn writes_allow_rules_without_dropping_existing_settings() {
    for (destination, relative) in [
        (PermissionRuleDestination::UserSettings, "agent/settings.json"),
        (PermissionRuleDestination::ProjectSettings, ".pi/settings.json"),
        (PermissionRuleDestination::LocalSettings, ".pi/settings.local.json"),
    ] {
        let (cwd, agent_dir) = setup();
        write_permission_rules(&WritePermissionRulesOptions {
            cwd: cwd.display().to_string().into(),
            agent_dir: agent_dir.display().to_string().into(),
            destination,
            behavior: PermissionRuleBehavior::Allow,
            tool_name: "bash".to_owned(),
            rules: vec!["git status".to_owned().into(), "git status".to_owned().into()],
        })
        .unwrap();

        let settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(cwd.join(relative)).unwrap()).unwrap();
        assert_eq!(settings["permissionRules"]["allow"]["bash"], json!(["git status"]));
        if destination == PermissionRuleDestination::UserSettings {
            assert_eq!(settings["theme"], "dark");
        }
        if destination == PermissionRuleDestination::ProjectSettings {
            assert_eq!(settings["extensions"], json!(["./ext.ts"]));
        }
    }
}

#[cfg(unix)]
#[test]
fn readonly_user_settings_report_node_fs_error_when_approving_a_tool() {
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let settings_path = root.path().join("settings.json");
    let original = r#"{"theme":"dark"}"#;
    fs::write(&settings_path, original).unwrap();
    fs::set_permissions(&settings_path, fs::Permissions::from_mode(0o444)).unwrap();

    let root_path: JsString = root.path().to_str().unwrap().into();
    let mut store = PermissionRuleStore::new(PermissionRuleStoreOptions {
        cwd: Some(root_path.clone()),
        agent_dir: Some(root_path),
        ..Default::default()
    })
    .unwrap();
    let update = PermissionRuleUpdate::new(
        PermissionRuleDestination::UserSettings,
        vec![r#"{"path":"demo.txt"}"#.into()],
    );
    let error = store.apply_updated_permissions("read", Some(&[update])).unwrap_err();
    let expected = JsString::from(format!("EACCES: permission denied, open '{}'", settings_path.display()));
    assert_eq!(error.message(), &expected);
    assert_eq!(fs::read_to_string(&settings_path).unwrap(), original);
}

#[test]
fn adding_rules_does_not_reformat_existing_settings() {
    let (cwd, agent_dir) = setup();
    let settings_path = agent_dir.join("settings.json");
    fs::write(&settings_path, "{\"theme\":\"dark\",\"extensions\":[\"./ext.ts\"]}\n").unwrap();

    write_permission_rules(&WritePermissionRulesOptions {
        cwd: cwd.display().to_string().into(),
        agent_dir: agent_dir.display().to_string().into(),
        destination: PermissionRuleDestination::UserSettings,
        behavior: PermissionRuleBehavior::Allow,
        tool_name: "bash".to_owned(),
        rules: vec!["git status".to_owned().into()],
    })
    .unwrap();

    let content = fs::read_to_string(&settings_path).unwrap();
    assert!(content.contains("\"theme\":\"dark\""), "content: {content}");
    assert!(content.contains("\"extensions\":[\"./ext.ts\"]"), "content: {content}");
    let settings: serde_json::Value = serde_json::from_str(&content).unwrap();
    assert_eq!(settings["permissionRules"]["allow"]["bash"], json!(["git status"]));
}

#[test]
fn adding_rules_replaces_an_existing_permission_rules_value() {
    let (cwd, agent_dir) = setup();
    let settings_path = agent_dir.join("settings.json");
    fs::write(
        &settings_path,
        "{\n  \"theme\": \"dark\",\n  \"permissionRules\": {\"allow\": {\"bash\": [\"old\", \"old\"]}},\n  \"after\": true\n}\n",
    )
    .unwrap();

    write_permission_rules(&WritePermissionRulesOptions {
        cwd: cwd.display().to_string().into(),
        agent_dir: agent_dir.display().to_string().into(),
        destination: PermissionRuleDestination::UserSettings,
        behavior: PermissionRuleBehavior::Allow,
        tool_name: "bash".to_owned(),
        rules: vec!["new".to_owned().into()],
    })
    .unwrap();

    let content = fs::read_to_string(&settings_path).unwrap();
    let settings: serde_json::Value = serde_json::from_str(&content).unwrap();
    assert_eq!(settings["permissionRules"]["allow"]["bash"], json!(["old", "new"]));
    assert_eq!(settings["after"], true);
    assert!(content.contains("\"theme\": \"dark\""), "content: {content}");
}

#[test]
fn created_settings_files_are_pretty_json_with_a_trailing_newline() {
    let (cwd, agent_dir) = setup();
    write_permission_rules(&WritePermissionRulesOptions {
        cwd: cwd.display().to_string().into(),
        agent_dir: agent_dir.display().to_string().into(),
        destination: PermissionRuleDestination::LocalSettings,
        behavior: PermissionRuleBehavior::Allow,
        tool_name: "read".to_owned(),
        rules: vec!["/tmp/a".to_owned().into()],
    })
    .unwrap();
    let content = fs::read_to_string(cwd.join(".pi/settings.local.json")).unwrap();
    assert_eq!(
        content,
        "{\n  \"permissionRules\": {\n    \"allow\": {\n      \"read\": [\n        \"/tmp/a\"\n      ]\n    }\n  }\n}\n"
    );
}

#[test]
fn apply_updated_permissions_keeps_session_rules_and_persists_the_rest() {
    let recorded: Arc<Mutex<Vec<WritePermissionRulesOptions>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&recorded);
    let mut store = PermissionRuleStore::new(PermissionRuleStoreOptions {
        cwd: Some("/project".to_owned().into()),
        agent_dir: Some("/agent".to_owned().into()),
        writer: Some(Box::new(move |options| {
            sink.lock().unwrap().push(options.clone());
            Ok(())
        })),
        ..Default::default()
    })
    .unwrap();

    store
        .apply_updated_permissions(
            "bash",
            Some(&[
                PermissionRuleUpdate::new(
                    PermissionRuleDestination::Session,
                    vec!["session-rule".to_owned().into()],
                ),
                PermissionRuleUpdate::new(
                    PermissionRuleDestination::ProjectSettings,
                    vec!["project-rule".to_owned().into()],
                ),
            ]),
        )
        .unwrap();

    assert!(store.has_allow_rule("bash", &JsString::from("session-rule")));
    assert!(!store.has_allow_rule("bash", &JsString::from("project-rule")));
    let recorded = recorded.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].destination, PermissionRuleDestination::ProjectSettings);
    assert_eq!(recorded[0].cwd, "/project");
    assert_eq!(recorded[0].agent_dir, "/agent");
    assert_eq!(recorded[0].tool_name, "bash");
    assert_eq!(recorded[0].rules, ["project-rule"]);
}

#[test]
fn session_store_unions_global_project_and_trusted_local_rules() {
    let (cwd, agent_dir) = setup();
    fs::write(
        agent_dir.join("settings.json"),
        serde_json::to_string_pretty(&json!({"permissionRules": {"allow": {"bash": ["git diff"]}}})).unwrap(),
    )
    .unwrap();
    fs::write(
        cwd.join(".pi/settings.json"),
        serde_json::to_string_pretty(&json!({"permissionRules": {"allow": {"bash": ["git status"]}}})).unwrap(),
    )
    .unwrap();
    fs::write(
        cwd.join(".pi/settings.local.json"),
        serde_json::to_string_pretty(&json!({"permissionRules": {"allow": {"read": ["README.md"]}}})).unwrap(),
    )
    .unwrap();
    let settings = pi_coding_agent::core::settings_manager::SettingsManager::create(
        &cwd.display().to_string().into(),
        Some(&agent_dir.display().to_string().into()),
        Default::default(),
    )
    .unwrap();
    let store = PermissionRuleStore::for_session(
        &JsValue::Object(settings.get_global_settings()),
        &JsValue::Object(settings.get_project_settings()),
        settings.is_project_trusted(),
        cwd.display().to_string().into(),
        agent_dir.display().to_string().into(),
    )
    .unwrap();

    assert!(store.has_allow_rule("bash", &JsString::from("git diff")));
    assert!(store.has_allow_rule("bash", &JsString::from("git status")));
    assert!(store.has_allow_rule("read", &JsString::from("README.md")));
}

#[test]
fn session_store_ignores_local_rules_from_an_untrusted_project() {
    let (cwd, agent_dir) = setup();
    fs::write(
        cwd.join(".pi/settings.local.json"),
        serde_json::to_string_pretty(&json!({"permissionRules": {"allow": {"bash": ["git status"]}}})).unwrap(),
    )
    .unwrap();
    let store = PermissionRuleStore::new(PermissionRuleStoreOptions {
        cwd: Some(cwd.display().to_string().into()),
        agent_dir: Some(agent_dir.display().to_string().into()),
        project_trusted: false,
        ..Default::default()
    })
    .unwrap();

    assert!(!store.has_allow_rule("bash", &JsString::from("git status")));
}

#[test]
fn corrupt_local_settings_report_the_path_without_overwriting_the_file() {
    let (cwd, agent_dir) = setup();
    let local_path = cwd.join(".pi/settings.local.json");
    fs::write(&local_path, "{not-valid-json").unwrap();
    let error = PermissionRuleStore::new(PermissionRuleStoreOptions {
        cwd: Some(cwd.display().to_string().into()),
        agent_dir: Some(agent_dir.display().to_string().into()),
        project_trusted: true,
        ..Default::default()
    })
    .err()
    .unwrap();

    assert_eq!(
        error.to_string(),
        format!(
            "Failed to parse settings JSON in {}: Expected property name or '}}' in JSON at position 1 (line 1 column 2)",
            local_path.display()
        )
    );
    assert_eq!(fs::read_to_string(local_path).unwrap(), "{not-valid-json");
}

#[test]
fn replacing_rules_preserves_following_whitespace_and_property_indentation() {
    let (cwd, agent_dir) = setup();
    let settings_path = agent_dir.join("settings.json");
    fs::write(
        &settings_path,
        "{\n\t\"theme\": \"dark\",\n\t\"permissionRules\": {\"allow\": {\"bash\": [\"old\"]}}   ,\n\t\"after\": true\n}\n",
    )
    .unwrap();
    write_permission_rules(&WritePermissionRulesOptions {
        cwd: cwd.display().to_string().into(),
        agent_dir: agent_dir.display().to_string().into(),
        destination: PermissionRuleDestination::UserSettings,
        behavior: PermissionRuleBehavior::Allow,
        tool_name: "bash".to_owned(),
        rules: vec!["new".to_owned().into()],
    })
    .unwrap();

    assert_eq!(
        fs::read_to_string(&settings_path).unwrap(),
        "{\n\t\"theme\": \"dark\",\n\t\"permissionRules\": {\n\t  \"allow\": {\n\t    \"bash\": [\n\t      \"old\",\n\t      \"new\"\n\t    ]\n\t  }\n\t}   ,\n\t\"after\": true\n}\n"
    );
}

#[test]
fn a_permission_rules_string_value_is_not_treated_as_the_property() {
    let (cwd, agent_dir) = setup();
    let settings_path = agent_dir.join("settings.json");
    fs::write(
        &settings_path,
        r#"{"theme":"permissionRules","approvalPolicy":"on-request"}"#,
    )
    .unwrap();
    write_permission_rules(&WritePermissionRulesOptions {
        cwd: cwd.display().to_string().into(),
        agent_dir: agent_dir.display().to_string().into(),
        destination: PermissionRuleDestination::UserSettings,
        behavior: PermissionRuleBehavior::Allow,
        tool_name: "bash".to_owned(),
        rules: vec!["git status".to_owned().into()],
    })
    .unwrap();

    let settings: serde_json::Value = serde_json::from_str(&fs::read_to_string(settings_path).unwrap()).unwrap();
    assert_eq!(settings["theme"], "permissionRules");
    assert_eq!(settings["approvalPolicy"], "on-request");
    assert_eq!(settings["permissionRules"]["allow"]["bash"], json!(["git status"]));
}

#[test]
fn persisted_rule_writer_errors_propagate() {
    let mut store = PermissionRuleStore::new(PermissionRuleStoreOptions {
        cwd: Some("/project".to_owned().into()),
        agent_dir: Some("/agent".to_owned().into()),
        writer: Some(Box::new(|_| Err(RuleStoreError::new("write failed")))),
        ..Default::default()
    })
    .unwrap();
    let error = store
        .apply_updated_permissions(
            "bash",
            Some(&[PermissionRuleUpdate::new(
                PermissionRuleDestination::UserSettings,
                vec!["git status".to_owned().into()],
            )]),
        )
        .err()
        .unwrap();

    assert_eq!(error.to_string(), "write failed");
}

#[test]
fn non_session_updates_are_skipped_without_locations() {
    let recorded: Arc<Mutex<Vec<WritePermissionRulesOptions>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&recorded);
    let mut store = PermissionRuleStore::new(PermissionRuleStoreOptions {
        writer: Some(Box::new(move |options| {
            sink.lock().unwrap().push(options.clone());
            Ok(())
        })),
        ..Default::default()
    })
    .unwrap();
    store
        .apply_updated_permissions(
            "bash",
            Some(&[
                PermissionRuleUpdate::new(
                    PermissionRuleDestination::Session,
                    vec!["session-only".to_owned().into()],
                ),
                PermissionRuleUpdate::new(
                    PermissionRuleDestination::UserSettings,
                    vec!["user-rule".to_owned().into()],
                ),
            ]),
        )
        .unwrap();
    assert!(store.has_allow_rule("bash", &JsString::from("session-only")));
    assert!(recorded.lock().unwrap().is_empty());
    assert_eq!(
        store.allow_rules(),
        std::collections::BTreeMap::from([(JsString::from("bash"), vec![JsString::from("session-only")])])
    );
}

#[test]
fn persisting_a_rule_waits_for_the_settings_lock_held_by_another_writer() {
    let (cwd, agent_dir) = setup();
    let settings_path = cwd.join(".pi/settings.json");
    let before = fs::read_to_string(&settings_path).unwrap();
    let held = pi_coding_agent::core::settings_file_lock::acquire_settings_file_lock(&settings_path).unwrap();
    let options = WritePermissionRulesOptions {
        cwd: cwd.display().to_string().into(),
        agent_dir: agent_dir.display().to_string().into(),
        destination: PermissionRuleDestination::ProjectSettings,
        behavior: PermissionRuleBehavior::Allow,
        tool_name: "bash".to_owned(),
        rules: vec!["git status".to_owned().into()],
    };
    let writer = std::thread::spawn(move || write_permission_rules(&options));

    std::thread::sleep(std::time::Duration::from_millis(80));
    assert_eq!(
        fs::read_to_string(&settings_path).unwrap(),
        before,
        "the rule is not written while another writer holds the settings lock"
    );
    held.release().unwrap();
    writer.join().unwrap().unwrap();

    let settings: serde_json::Value = serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(settings["permissionRules"]["allow"]["bash"], json!(["git status"]));
    assert_eq!(settings["extensions"], json!(["./ext.ts"]));
}
