use pi_coding_agent::core::agent_session::AgentSession;
use pi_coding_agent::core::auth_storage::AuthStorage;
use pi_coding_agent::core::model_registry::ModelRegistry;
use pi_coding_agent::core::resource_loader::{LoadedSkills, StaticResourceLoader};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::core::settings_manager::SettingsManager;
use pi_coding_agent::core::skills::{LoadSkillsFromDirOptions, Skill, load_skills_from_dir};
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn raw_storage_paths_keep_identity_until_the_filesystem_boundary() {
    use pi_coding_agent::core::auth_storage::FileAuthStorageBackend;
    let root = tempfile::tempdir().unwrap();
    let raw = JsString::from(root.path().to_str().unwrap()) + "/raw-" + JsString::from_utf16(vec![0xd800]);
    std::fs::create_dir_all(encode_node_utf8(&raw)).unwrap();
    let auth_path = raw.clone() + "/auth.json";
    std::fs::write(encode_node_utf8(&auth_path), "{}").unwrap();
    let backend = FileAuthStorageBackend::new(&auth_path).unwrap();
    assert_eq!(backend.auth_path(), &auth_path);
    let models_path = raw.clone() + "/models.json";
    std::fs::write(encode_node_utf8(&models_path), "{").unwrap();
    let config = ModelRegistry::create(
        AuthStorage::in_memory([] as [(&str, serde_json::Value); 0]),
        Some(models_path.clone()),
    )
    .unwrap();
    assert!(
        config
            .get_error()
            .unwrap()
            .ends_with(&(JsString::from("File: ") + &models_path))
    );
    let mut settings = SettingsManager::create(&raw, Some(&raw), Default::default()).unwrap();
    assert!(settings.drain_errors().is_empty());
}

#[tokio::test]
async fn runtime_factory_error_and_cwd_keep_original_units() {
    use pi_coding_agent::core::agent_session_runtime::{
        CreateAgentSessionRuntimeFactory, create_agent_session_runtime,
    };
    let root = tempfile::tempdir().unwrap();
    let raw = JsString::from(root.path().to_str().unwrap()) + "/cwd-" + JsString::from_utf16(vec![0xdc00]);
    std::fs::create_dir_all(encode_node_utf8(&raw)).unwrap();
    let expected_error = JsString::from("factory-") + JsString::from_utf16(vec![0xd800]);
    let seen = Arc::new(Mutex::new(None));
    let factory: CreateAgentSessionRuntimeFactory = Arc::new({
        let seen = seen.clone();
        let error = expected_error.clone();
        move |options| {
            *seen.lock().unwrap() = Some((options.cwd, options.agent_dir));
            let error = error.clone();
            Box::pin(async move { Err(pi_ai::request::CallbackError::from(error)) })
        }
    });
    let manager = SessionManager::in_memory(Some(&raw), None).unwrap();
    let result = create_agent_session_runtime(factory, &raw, &raw, manager, None, None).await;
    assert_eq!(result.err().map(|error| error.message), Some(expected_error));
    assert_eq!(*seen.lock().unwrap(), Some((raw.clone(), raw)));
}

#[test]
fn session_resource_cleanup_receives_raw_session_id() {
    let raw = JsString::from_utf16(vec![0xd800, 0x61, 0xdc00]);
    let seen = Arc::new(Mutex::new(None));
    let captured = seen.clone();
    let registration = pi_ai::session_resources::register_session_resource_cleanup(Box::new(move |id| {
        *captured.lock().unwrap() = id.cloned();
        Ok(())
    }));
    pi_ai::session_resources::cleanup_session_resources(Some(&raw)).unwrap();
    registration.unregister();
    assert_eq!(*seen.lock().unwrap(), Some(raw));
}

#[test]
fn agent_message_event_serialization_retains_raw_text() {
    let raw = JsString::from_utf16(vec![0xd800, 0x61, 0xdc00]);
    let event = pi_coding_agent::core::agent_session::AgentMessageEvent {
        event: pi_agent_core::agent::types::AgentEvent::MessageEnd {
            message: pi_agent_core::AgentMessage::User(pi_ai::types::UserMessage {
                role: pi_ai::types::UserRole::Tag,
                content: pi_ai::types::UserContent::Text(raw.clone()),
                input_source: None,
                provider_native: None,
                timestamp: 1.0,
            }),
        },
        runtime_message_marker: None,
    };
    let serialized = pi_js_compat::js_json::to_value(&event).unwrap();
    assert_eq!(serialized["message"]["content"].as_string(), Some(&raw));
}

async fn create_skill_session(
    cwd: &JsString,
    skills: LoadedSkills,
) -> pi_coding_agent::core::sdk::CreateAgentSessionResult {
    let loader = StaticResourceLoader {
        skills,
        ..Default::default()
    };
    let runtime = ModelRegistry::in_memory(AuthStorage::in_memory(pi_js_compat::js_json::JsObject::new())).unwrap();
    pi_coding_agent::core::sdk::create_agent_session(pi_coding_agent::core::sdk::CreateAgentSessionOptions {
        cwd: Some(cwd.clone()),
        agent_dir: Some(cwd.clone()),
        model_registry: Some(runtime),
        resource_loader: Some(Arc::new(loader)),
        settings_manager: Some(Arc::new(Mutex::new(SettingsManager::in_memory(
            Default::default(),
            Default::default(),
        )))),
        session_manager: Some(SessionManager::in_memory(Some(cwd), None).unwrap()),
        no_tools: Some(pi_coding_agent::core::sdk::NoTools::All),
        control_db_path: Some(cwd.clone() + "/control.db"),
        disable_runtime_coordination_inbound: true,
        keep_runtime_liveness: false,
        ..Default::default()
    })
    .await
    .unwrap()
}

async fn create_demo_skill_session(root: &std::path::Path) -> (AgentSession, Skill) {
    let dir = root.join("demo");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: demo\ndescription: Demo skill\n---\n\n# Demo\n\nUse the skill body.\n\n",
    )
    .unwrap();
    let loaded = load_skills_from_dir(&LoadSkillsFromDirOptions {
        dir: dir.to_str().unwrap().into(),
        source: "project".into(),
    })
    .unwrap();
    assert!(loaded.diagnostics.is_empty());
    assert_eq!(loaded.skills.len(), 1);
    let skill = loaded.skills[0].clone();
    assert_eq!(skill.name, "demo");
    let cwd = JsString::from(root.to_str().unwrap());
    let created = create_skill_session(
        &cwd,
        LoadedSkills {
            skills: loaded.skills,
            diagnostics: loaded.diagnostics,
        },
    )
    .await;
    (created.session, skill)
}

#[tokio::test]
async fn skill_commands_expand_across_ecmascript_whitespace() {
    let root = tempfile::tempdir().unwrap();
    let (session, skill) = create_demo_skill_session(root.path()).await;
    let expected = pi_js_compat::js_format!(
        "<skill name=\"demo\" location=\"{}\">\nReferences are relative to {}.\n\n# Demo\n\nUse the skill body.\n</skill>\n\nCheck the result\nThen explain.",
        &skill.file_path,
        &skill.base_dir
    );
    for separator in [" ", "\n", "\t", "\r\n", "\u{feff}", "\u{2028}"] {
        let command = format!("/skill:demo{separator}Check the result\nThen explain.\u{a0}\n");
        session.follow_up(command, Some(&[])).await.unwrap();
        assert_eq!(
            session.clear_queue().1,
            vec![expected.clone()],
            "separator {separator:?}"
        );
    }
    session.dispose();
}

#[tokio::test]
async fn missing_skill_file_emits_frozen_read_error_and_keeps_original_command() {
    let root = tempfile::tempdir().unwrap();
    let (session, skill) = create_demo_skill_session(root.path()).await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let _subscription = session
        .extension_runner()
        .on_error(Arc::new(move |error| captured.lock().unwrap().push(error.clone())));

    std::fs::remove_file(encode_node_utf8(&skill.file_path)).unwrap();
    let command = "/skill:demo extra";
    session.follow_up(command, Some(&[])).await.unwrap();
    assert_eq!(session.get_follow_up_messages(), vec![JsString::from(command)]);
    let errors = seen.lock().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].extension_path, skill.file_path);
    assert_eq!(errors[0].event, "skill_expansion");
    assert_eq!(
        errors[0].error,
        pi_js_compat::js_format!("ENOENT: no such file or directory, open '{}'", &skill.file_path)
    );
    drop(errors);
    session.dispose();
}

#[tokio::test]
async fn invalid_skill_frontmatter_emits_native_path_error_and_keeps_original_command() {
    use pi_coding_agent::core::source_info::{SyntheticSourceInfoOptions, create_synthetic_source_info};
    let root = tempfile::tempdir().unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
    let path = cwd.clone() + "/skill-" + JsString::from_utf16(vec![0xd800]) + ".md";
    std::fs::write(encode_node_utf8(&path), "---\ndescription: [broken\n---\nbody").unwrap();
    let skill = Skill {
        name: "broken".into(),
        description: "injected skill".into(),
        file_path: path.clone(),
        base_dir: cwd.clone(),
        source_info: create_synthetic_source_info(
            &path,
            &SyntheticSourceInfoOptions {
                source: "local".into(),
                scope: None,
                origin: None,
                base_dir: Some(cwd.clone()),
            },
        ),
        disable_model_invocation: false,
    };
    let created = create_skill_session(
        &cwd,
        LoadedSkills {
            skills: vec![skill],
            diagnostics: vec![],
        },
    )
    .await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let _subscription = created
        .session
        .extension_runner()
        .on_error(Arc::new(move |error| captured.lock().unwrap().push(error.clone())));
    created
        .session
        .follow_up("/skill:broken extra", Some(&[]))
        .await
        .unwrap();
    assert_eq!(
        created.session.get_follow_up_messages(),
        vec![JsString::from("/skill:broken extra")]
    );
    let errors = seen.lock().unwrap();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].extension_path, path);
    assert_eq!(errors[0].event, "skill_expansion");
    created.session.dispose();
}
