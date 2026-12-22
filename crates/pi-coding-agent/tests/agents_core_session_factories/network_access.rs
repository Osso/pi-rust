//! A `networkAccess: "disabled"` child: persisted before its session exists, kept on reopen, and
//! without the tools and `host=` calls bwrap cannot contain.

use super::*;
use pi_coding_agent::bundled_extensions::bwrap::{BwrapExtensionOptions, bwrap_extension_factory};
use pi_coding_agent::bundled_extensions::web_search::create_web_search_tool_definition;
use pi_coding_agent::core::exa_search::ExaSearch;
use pi_coding_agent::core::multi_agent_store::NetworkAccess;
use pi_coding_agent::core::session_control_db::read_session_network_disabled;

fn bwrap_extension_factories() -> Option<ChildExtensionFactories> {
    Some(ChildExtensionFactories::Static(vec![InlineExtension::Factory {
        extension_path: Some("<first-party:bwrap>".into()),
        factory: bwrap_extension_factory(BwrapExtensionOptions::default()),
    }]))
}

fn network_disabled_child(env: &TestEnv) -> AgentSnapshot {
    let mut agent = child_agent(env, "child_offline", "Offline child");
    agent.network_access = Some(NetworkAccess::Disabled);
    agent
}

/// Opens `session_file` as a real session with a `web_search` tool, as a later reopen or attach does.
async fn reopen_session(env: &TestEnv, session_file: &JsString) -> AgentSession {
    let faux = faux();
    let mut manager = SessionManager::open(session_file, None, None).expect("open session");
    manager
        .set_metadata_control_db_path(Some(&JsString::from(&env.control_db)), Default::default())
        .expect("metadata control db");
    create_agent_session(CreateAgentSessionOptions {
        cwd: Some(env.cwd.clone().into()),
        agent_dir: Some(env.agent_dir.clone().into()),
        model_registry: Some(faux_runtime(&faux).await),
        model: Some(faux.get_model(None).expect("model")),
        resource_loader: Some(StaticResourceLoader::new()),
        session_manager: Some(manager),
        custom_tool_definitions: vec![create_web_search_tool_definition(Arc::new(
            ExaSearch::for_current_user(),
        ))],
        ..Default::default()
    })
    .await
    .expect("reopened session")
    .session
}

fn tool_names(session: &AgentSession) -> Vec<String> {
    session.get_all_tools().into_iter().map(|tool| tool.name).collect()
}

#[tokio::test]
async fn network_disabled_child_is_persisted_before_its_session_and_kept_on_reopen() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let mut options = child_options(&env, Arc::clone(&captured), bwrap_extension_factories(), None);
    let create_session = options.create_session.clone();
    let control_db = env.control_db.clone();
    let observed = Arc::new(Mutex::new(None));
    let observed_by_factory = Arc::clone(&observed);
    options.create_session = Arc::new(move |options| {
        let manager = options.session_manager.as_ref().expect("child session manager");
        let persisted = read_session_network_disabled(
            control_db.as_str(),
            manager.get_session_file().expect("child session file").clone(),
            manager.get_session_id().clone(),
        )
        .expect("read network access");
        let live = options
            .settings_manager
            .as_ref()
            .expect("child settings")
            .lock()
            .unwrap()
            .is_session_network_disabled();
        *observed_by_factory.lock().unwrap() = Some((persisted, live));
        create_session(options)
    });
    let factory = create_production_child_agent_session_factory(options);
    factory
        .call(child_input(
            &env,
            network_disabled_child(&env),
            SpawnContext::Fresh,
            "Inspect offline",
        ))
        .await
        .expect("network-disabled child");
    assert_eq!(*observed.lock().unwrap(), Some((true, true)));

    let child_file = captured_session_manager(&captured)
        .lock()
        .unwrap()
        .get_session_file()
        .cloned()
        .expect("child file");
    let reopened = reopen_session(&env, &child_file).await;
    assert!(reopened.settings_manager().is_session_network_disabled());
    let reopened_tools = tool_names(&reopened);
    assert!(
        !reopened_tools.iter().any(|name| name == "web_search"),
        "{reopened_tools:?}"
    );
    assert!(reopened_tools.iter().any(|name| name == "bash"), "{reopened_tools:?}");

    let blocked = reopened
        .call_active_tool(
            "bash",
            json!({"command": "echo local", "host": "elsewhere"}),
            None,
            None,
        )
        .await
        .expect("blocked call result");
    assert_eq!(blocked.is_error, Some(true));
    let text = serde_json::to_string(&blocked.content).unwrap();
    assert!(
        text.contains("Network access is disabled for this session; host= calls are not allowed"),
        "{text}"
    );

    let parent_file = lock_session_manager(&env.session_manager)
        .get_session_file()
        .cloned()
        .expect("parent file");
    let parent = reopen_session(&env, &parent_file).await;
    assert!(!parent.settings_manager().is_session_network_disabled());
    assert!(tool_names(&parent).iter().any(|name| name == "web_search"));
}

#[tokio::test]
async fn network_disabled_child_requires_the_bwrap_extension() {
    let env = test_env().await;
    let captured = Arc::new(Captured::default());
    let factory = create_production_child_agent_session_factory(child_options(&env, Arc::clone(&captured), None, None));
    let error = factory
        .call(child_input(
            &env,
            network_disabled_child(&env),
            SpawnContext::Fresh,
            "Inspect offline",
        ))
        .await
        .err()
        .expect("no bwrap extension");
    assert_eq!(
        error,
        "spawn_agent networkAccess \"disabled\" requires the bwrap extension"
    );
    assert_eq!(*captured.calls.lock().unwrap(), 0);
}
