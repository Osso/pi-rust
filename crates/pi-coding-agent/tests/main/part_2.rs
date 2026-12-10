use super::*;

#[tokio::test]
async fn cli_action_wrappers_map_errors_to_exit_codes() {
    assert_eq!(run_cli_action_or_report_error(|| async { Ok(()) }).await, 0);
    assert_eq!(
        run_cli_action_or_report_error(|| async { Err(JsString::from("boom")) }).await,
        1
    );

    let outcome = run_interactive_action_or_report_terminal_error(|| async { Ok(()) }, None)
        .await
        .expect("ok");
    assert!(outcome.ok);
    assert_eq!(outcome.exit_code, None);

    let outcome = run_interactive_action_or_report_terminal_error(
        || async { Err(pi_ai::request::CallbackError::new("SetRawMode failed with errno: 5")) },
        None,
    )
    .await
    .expect("terminal error");
    assert!(!outcome.ok);
    assert_eq!(outcome.exit_code, Some(1));

    let error = run_interactive_action_or_report_terminal_error(
        || async { Err(pi_ai::request::CallbackError::new("other failure")) },
        None,
    )
    .await;
    assert_eq!(error.unwrap_err().message, "other failure");

    let original = pi_ai::request::CallbackError::from(pi_coding_agent::config::ConfigError::from(
        pi_js_compat::node_os::homedir_system_error(-5, "EIO", "i/o error"),
    ));
    let supplied = original.clone();
    let returned = run_interactive_action_or_report_terminal_error(|| async { Err(supplied) }, None)
        .await
        .unwrap_err();
    assert_eq!(
        returned, original,
        "non-terminal native errors must be rethrown unchanged"
    );
}

mod list_model_output_tests {
    use pi_ai::types::Model;
    use pi_coding_agent::cli::list_models::{ListModelsIo, ListModelsRuntime, list_models};
    use pi_js_compat::js_json::JsString;
    use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
    use serde_json::json;
    use std::sync::Mutex;

    struct Catalog(Result<Vec<Model>, NativeNodeError>);
    impl ListModelsRuntime for Catalog {
        fn get_available(&self) -> Result<Vec<Model>, NativeNodeError> {
            self.0.clone()
        }
    }
    #[derive(Default)]
    struct Console(Mutex<Vec<(&'static str, JsString)>>);
    impl ListModelsIo for Console {
        fn stdout(&self, message: &JsString) {
            self.0.lock().unwrap().push(("stdout", message.clone()));
        }
        fn stderr(&self, message: &JsString) {
            self.0.lock().unwrap().push(("stderr", message.clone()));
        }
    }
    fn model(id: &str, provider: &str, context: f64, out: f64, reasoning: bool, images: bool) -> Model {
        serde_json::from_value(json!({"id":id,"name":id,"provider":provider,"api":"openai-responses","baseUrl":"https://example.test","reasoning":reasoning,"input":if images {vec!["text","image"]} else {vec!["text"]},"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0},"contextWindow":context,"maxTokens":out})).unwrap()
    }
    #[tokio::test]
    async fn list_models_table_order_flags_padding_and_search() {
        let catalog = Catalog(Ok(vec![
            model("z", "beta", 999.0, 1000.0, false, false),
            model("𐐀-gpt", "openai", 1_250_000.0, 8192.0, true, true),
            model("a", "beta", 1000.0, 100.0, false, true),
        ]));
        let rows = [
            "provider  model   context  max-out  thinking  images\n",
            "beta      a       1K       100      no        yes   \n",
            "beta      z       999      1K       no        no    \n",
            "openai    𐐀-gpt  1.3M     8.2K     yes       yes   \n",
        ];
        for search in [None, Some(""), Some("   ")] {
            let console = Console::default();
            let pattern = search.map(JsString::from);
            list_models(&catalog, pattern.as_ref(), &console).await.unwrap();
            let expected = rows
                .iter()
                .map(|row| ("stdout", JsString::from(*row)))
                .collect::<Vec<_>>();
            assert_eq!(*console.0.lock().unwrap(), expected, "{search:?}");
        }
        let console = Console::default();
        list_models(&catalog, Some(&"opengpt".into()), &console).await.unwrap();
        assert_eq!(
            *console.0.lock().unwrap(),
            vec![("stdout", rows[0].into()), ("stdout", rows[3].into())]
        );
    }
    #[tokio::test]
    async fn list_models_empty_no_match_and_availability_error() {
        let console = Console::default();
        list_models(&Catalog(Ok(Vec::new())), None, &console).await.unwrap();
        let docs = pi_coding_agent::config::get_docs_path().unwrap();
        let expected = pi_js_compat::js_format!(
            "No models available. Use /login to log into a provider via OAuth or API key. See:\n  {}/providers.md\n  {}/models.md\n",
            docs,
            docs
        );
        assert_eq!(*console.0.lock().unwrap(), vec![("stdout", expected)]);
        let console = Console::default();
        let catalog = Catalog(Ok(vec![model("gpt", "openai", 1000.0, 100.0, false, false)]));
        let search = JsString::from_utf16(vec![0xd800]);
        list_models(&catalog, Some(&search), &console).await.unwrap();
        assert_eq!(
            *console.0.lock().unwrap(),
            vec![("stdout", JsString::from("No models matching \"") + search + "\"\n")]
        );
        let console = Console::default();
        let message = JsString::from_utf16(vec![0xdfff]);
        let error = NativeNodeError::from_constructor(NativeErrorClass::TypeError, message.clone());
        let actual = list_models(&Catalog(Err(error)), None, &console).await.unwrap_err();
        assert_eq!(actual.message, message);
        assert_eq!(actual.constructor_class(), NativeErrorClass::TypeError);
        assert!(console.0.lock().unwrap().is_empty());
    }
}

#[test]
fn list_models_parse_variants_are_preserved() {
    assert_eq!(parse_args(&args(&["--list-models"])).list_models, Some(ListModels::All));
    assert_eq!(
        parse_args(&args(&["--list-models", "sonnet"])).list_models,
        Some(ListModels::Search("sonnet".to_owned()))
    );
}

#[test]
fn diagnostics_are_serialized_with_the_ts_type_field() {
    let diagnostic = AgentSessionRuntimeDiagnostic {
        diagnostic_type: "error".to_owned(),
        message: JsString::from("broken"),
    };
    assert_eq!(
        serde_json::to_string(&diagnostic).expect("json"),
        r#"{"type":"error","message":"broken"}"#
    );
}

#[test]
fn first_party_factory_list_partitions_the_source_names() {
    let store = create_first_party_multi_agent_store();
    let handles = pi_coding_agent::bundled_extensions::agents_core::runtime::create_multi_agent_runtime_handles();
    let fetch = pi_ai::http::default_fetch();
    let factories = create_first_party_extension_factories(
        Some(&FirstPartyOrchestration {
            store,
            runtime_handles: handles,
            is_agent_view_user_owned: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }),
        fetch,
        &JsString::from("/tmp/pi-test-agent"),
        std::sync::Arc::new(Vec::new),
    )
    .expect("first-party factories");
    let registered: Vec<JsString> = factories
        .iter()
        .map(|factory| match factory {
            InlineExtension::Factory {
                extension_path: Some(path),
                ..
            } => path
                .strip_prefix("<first-party:")
                .and_then(|path| path.strip_suffix(">"))
                .expect("first-party path"),
            _ => panic!("first-party factories carry an extension path"),
        })
        .collect();
    assert_eq!(registered, expected_first_party_extension_names());
}

#[tokio::test]
async fn first_party_factories_load_and_register_agent_tools() {
    let root = tempfile::tempdir().expect("temp dir");
    let cwd = root.path().display().to_string();
    let agent_dir_path = root.path().join("agent");
    std::fs::create_dir_all(&agent_dir_path).unwrap();
    let agent_dir = JsString::from(agent_dir_path.to_str().unwrap());
    let store = create_first_party_multi_agent_store();
    let handles = pi_coding_agent::bundled_extensions::agents_core::runtime::create_multi_agent_runtime_handles();
    let fetch = pi_ai::http::default_fetch();
    let factories = create_first_party_extension_factories(
        Some(&FirstPartyOrchestration {
            store,
            runtime_handles: handles,
            is_agent_view_user_owned: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }),
        fetch,
        &agent_dir,
        std::sync::Arc::new(Vec::new),
    )
    .expect("first-party factories");
    let loader = DefaultResourceLoader::new(DefaultResourceLoaderOptions {
        cwd: JsString::from(cwd),
        agent_dir,
        extension_factories: factories,
        no_skills: true,
        no_prompt_templates: true,
        no_themes: true,
        no_context_files: true,
        ..Default::default()
    })
    .expect("loader");
    loader.reload_with_options(None).await.expect("reload");
    let result = loader.get_extensions();
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let paths: Vec<JsString> = result
        .extensions
        .iter()
        .map(|extension| extension.read().path.clone())
        .collect();
    let expected: Vec<JsString> = expected_first_party_extension_names()
        .into_iter()
        .map(|name| pi_js_compat::js_format!("<first-party:{}>", name))
        .collect();
    assert_eq!(paths, expected);
    let core = result
        .extensions
        .iter()
        .find(|extension| extension.read().path == "<first-party:agents-core>")
        .expect("agents-core");
    assert!(core.read().tools.contains_key("spawn_agent"));
    assert!(!core.read().tools.contains_key("send_agent_message"));
    let viewer = result
        .extensions
        .iter()
        .find(|extension| extension.read().path == "<first-party:agent-viewer>")
        .expect("agent-viewer");
    assert!(viewer.read().tools.contains_key("agent_viewer"));
    let mailbox = result
        .extensions
        .iter()
        .find(|extension| extension.read().path == "<first-party:agents-mailbox>")
        .expect("agents-mailbox");
    assert!(mailbox.read().tools.contains_key("send_agent_message"));
    assert!(mailbox.read().tools.contains_key("contact_parent"));
}

#[tokio::test]
async fn runtime_factory_creates_services_and_reports_missing_models() {
    let root = tempfile::tempdir().expect("temp dir");
    let cwd = root.path().join("project");
    let agent_dir = root.path().join("agent");
    std::fs::create_dir_all(&cwd).expect("project");
    std::fs::create_dir_all(&agent_dir).expect("agent");
    std::fs::create_dir_all(cwd.join(".pi")).expect("project config");
    std::fs::write(cwd.join(".pi/settings.json"), "{}").expect("project settings");
    let cwd_string = cwd.display().to_string();
    let agent_dir_string = agent_dir.display().to_string();

    let parsed = parse_args(&args(&["--no-session"]));
    let session_manager = SessionManager::in_memory(Some(&JsString::from(&cwd_string)), None).expect("session manager");
    let trust_store = Arc::new(ProjectTrustStore::new(&JsString::from(&agent_dir_string)).expect("trust store"));
    let project_trust_by_cwd = Arc::new(Mutex::new(HashMap::new()));
    let factory = create_runtime_factory(RuntimeFactoryOptions {
        parsed,
        agent_dir: JsString::from(agent_dir_string.clone()),
        startup_default_project_trust: DefaultProjectTrust::Ask,
        startup_ui: None,
        trust_store,
        trust_prompt_mode: AppMode::Print,
        app_mode: AppMode::Print,
        project_trust_by_cwd: Arc::clone(&project_trust_by_cwd),
        additional_extension_paths: Vec::new(),
        additional_skill_paths: Vec::new(),
        additional_prompt_template_paths: Vec::new(),
        additional_theme_paths: Vec::new(),
        extension_factories: Vec::new(),
        orchestration: Some(FirstPartyOrchestration {
            store: Arc::new(MultiAgentStore::new(MultiAgentStoreOptions::default())),
            runtime_handles:
                pi_coding_agent::bundled_extensions::agents_core::runtime::create_multi_agent_runtime_handles(),
            is_agent_view_user_owned: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }),
    });
    let result = factory(CreateAgentSessionRuntimeOptions {
        project_trust_context: None,
        no_supervisor: None,
        cwd: JsString::from(cwd_string.clone()),
        agent_dir: JsString::from(agent_dir_string),
        session_manager,
        session_start_event: None,
    })
    .await
    .expect("runtime");

    assert_eq!(
        result.model_fallback_message.as_ref(),
        Some(format_no_models_available_message().unwrap()).as_ref()
    );
    assert_eq!(result.services.cwd, cwd_string);
    assert!(
        result.diagnostics.is_empty(),
        "startup reports the missing-model reason via its selected mode"
    );
    assert!(result.session.messages().is_empty());
    assert_eq!(
        project_trust_by_cwd.lock().unwrap().get(&JsString::from(&cwd_string)),
        Some(&false)
    );
}

// Frozen main.ts:1156-1163 selects the supplied runtime context before the
// default context. The nested TS main factory isn't independently loadable;
// exercise the real native factory/loader/extension event boundary here.
#[tokio::test]
async fn runtime_factory_uses_the_supplied_project_trust_context() {
    use pi_coding_agent::core::extensions::types::{
        ExtensionMode, NoOpUiContext, ProjectTrustContext, ProjectTrustEvent, ProjectTrustEventDecision,
        ProjectTrustEventResult,
    };
    for provided in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("project");
        let agent = root.path().join("agent");
        std::fs::create_dir_all(cwd.join(".pi")).unwrap();
        std::fs::create_dir(&agent).unwrap();
        std::fs::write(cwd.join(".pi/settings.json"), "{}").unwrap();
        let cwd = JsString::from(cwd.to_str().unwrap());
        let agent = JsString::from(agent.to_str().unwrap());
        let observed = Arc::new(Mutex::new(None));
        let captured = observed.clone();
        let extension = InlineExtension::Named {
            name: "trust-probe".into(),
            hidden: None,
            factory: Arc::new(move |api| {
                let captured = captured.clone();
                api.on_project_trust(move |_event: ProjectTrustEvent, context: ProjectTrustContext| {
                    *captured.lock().unwrap() =
                        Some(serde_json::json!({"cwd":context.cwd,"mode":context.mode,"hasUI":context.has_ui}));
                    Box::pin(async {
                        Ok(ProjectTrustEventResult {
                            trusted: ProjectTrustEventDecision::No,
                            remember: Some(false),
                        })
                    })
                        as pi_coding_agent::core::extensions::BoxFuture<
                            'static,
                            Result<ProjectTrustEventResult, pi_coding_agent::core::extensions::HandlerError>,
                        >
                })
                .unwrap();
                Box::pin(async { Ok(()) })
            }),
        };
        let factory = create_runtime_factory(RuntimeFactoryOptions {
            parsed: parse_args(&args(&["--no-session"])),
            agent_dir: agent.clone(),
            startup_default_project_trust: DefaultProjectTrust::Ask,
            startup_ui: None,
            trust_store: Arc::new(ProjectTrustStore::new(&agent).unwrap()),
            trust_prompt_mode: AppMode::Print,
            app_mode: AppMode::Print,
            project_trust_by_cwd: Arc::new(Mutex::new(HashMap::new())),
            additional_extension_paths: Vec::new(),
            additional_skill_paths: Vec::new(),
            additional_prompt_template_paths: Vec::new(),
            additional_theme_paths: Vec::new(),
            extension_factories: vec![extension],
            orchestration: None,
        });
        let context = provided.then(|| ProjectTrustContext {
            cwd: "provided-cwd".into(),
            mode: ExtensionMode::Rpc,
            has_ui: true,
            ui: Arc::new(NoOpUiContext),
        });
        let result = factory(CreateAgentSessionRuntimeOptions {
            project_trust_context: context,
            no_supervisor: None,
            cwd: cwd.clone(),
            agent_dir: agent,
            session_manager: SessionManager::in_memory(Some(&cwd), None).unwrap(),
            session_start_event: Some(pi_coding_agent::core::extensions::types::SessionStartEvent {
                reason: pi_coding_agent::core::extensions::types::SessionStartReason::Resume,
                previous_session_file: None,
            }),
        })
        .await
        .unwrap();
        let expected = if provided {
            serde_json::json!({"cwd":"provided-cwd","mode":"rpc","hasUI":true})
        } else {
            serde_json::json!({"cwd":cwd,"mode":"print","hasUI":false})
        };
        assert_eq!(*observed.lock().unwrap(), Some(expected), "provided {provided}");
        result.session.dispose();
    }
}

#[tokio::test]
async fn runtime_factory_keeps_runtime_credentials_across_recreation() {
    let root = tempfile::tempdir().unwrap();
    let cwd = JsString::from(root.path().to_str().unwrap());
    let factory = create_runtime_factory(RuntimeFactoryOptions {
        parsed: parse_args(&args(&["--no-session", "--no-supervisor"])),
        agent_dir: cwd.clone(),
        startup_default_project_trust: DefaultProjectTrust::Never,
        startup_ui: None,
        trust_store: Arc::new(ProjectTrustStore::new(&cwd).unwrap()),
        trust_prompt_mode: AppMode::Print,
        app_mode: AppMode::Print,
        project_trust_by_cwd: Arc::new(Mutex::new(HashMap::new())),
        additional_extension_paths: Vec::new(),
        additional_skill_paths: Vec::new(),
        additional_prompt_template_paths: Vec::new(),
        additional_theme_paths: Vec::new(),
        extension_factories: Vec::new(),
        orchestration: None,
    });
    for iteration in 0..2 {
        let result = factory(CreateAgentSessionRuntimeOptions {
            cwd: cwd.clone(),
            agent_dir: cwd.clone(),
            session_manager: SessionManager::in_memory(Some(&cwd), None).unwrap(),
            no_supervisor: Some(true),
            session_start_event: None,
            project_trust_context: None,
        })
        .await
        .unwrap();
        if iteration == 0 {
            result
                .services
                .auth_storage
                .set_runtime_api_key("native-fixture", &"runtime-secret".into());
        } else {
            assert!(result.services.auth_storage.has_auth("native-fixture").unwrap());
        }
        result.session.dispose();
    }
}

#[test]
fn runtime_factory_api_key_scope_runs_in_an_isolated_process() {
    let root = tempfile::tempdir().expect("temporary agent root");
    let agent_dir = root.path().join("agent");
    let state_dir = root.path().join("state");
    let _output = env_probe::run_probe(
        "runtime_factory_api_key_scope_child",
        &[
            ("PI_CODING_AGENT_DIR", agent_dir.as_os_str().to_os_string()),
            ("PI_CODING_AGENT_STATE_DIR", state_dir.as_os_str().to_os_string()),
        ],
    );
}

#[test]
fn bootstrap_applies_global_proxy_without_overwriting_existing_environment() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("settings.json"),
        r#"{"httpProxy":"  http://127.0.0.1:12345  "}"#,
    )
    .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "startup_proxy_child", "--nocapture"])
        .env("PI_MAIN_PROXY_CHILD", "1")
        .env("PI_CODING_AGENT_DIR", root.path())
        .env("PI_CODING_AGENT_STATE_DIR", root.path().join("state"))
        .env("HTTPS_PROXY", "")
        .env_remove("HTTP_PROXY")
        .current_dir(root.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8(output.stderr).unwrap());
}

#[tokio::test]
async fn debug_repl_provider_reports_the_documented_gap() {
    let controller = (debug_repl_gap_provider())();
    assert_eq!(
        controller
            .enable(&JsString::from("session-1"))
            .await
            .unwrap_err()
            .message,
        DEBUG_REPL_GAP
    );
    assert_eq!(controller.disable().await.unwrap_err().message, DEBUG_REPL_GAP);
    assert_eq!(DEBUG_REPL_GAP, "Debug REPL is not ported (core/debug-repl.ts)");
}
