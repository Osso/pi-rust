//! Behavioral tests for the bundled `default-footer` extension.

use crate::shared_bundled as bundled;
use crate::shared_extensions as support;

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bundled::{Harness, HarnessOptions, test_model};
use pi_agent_core::harness::ThinkingLevel;
use pi_coding_agent::bundled_extensions::default_footer::{
    DefaultFooterAgentLifecycleCounts, DefaultFooterComponentInput, DefaultFooterExtensionOptions, PullRequest,
    PullRequestChecks, PullRequestState, count_default_footer_agents, create_default_footer_component,
    default_footer_extension,
};
use pi_coding_agent::core::extensions::create_extension_runtime;
use pi_coding_agent::core::extensions::types::{
    ContextUsage, ExtensionEvent, ExtensionUiComponent, ExtensionUiFooterContext, ExtensionUiTui,
    ExtensionUiTuiBackend, MessageEndEvent, MessageUpdateEvent, SessionStartEvent, SessionStartReason,
};
use pi_coding_agent::core::footer_data_provider::{FooterDataProvider, FooterSessionOverride, GitBranchRunner};
use pi_coding_agent::core::multi_agent_store::{
    AgentLifecycle, AgentPermission, AgentSlot, AgentSnapshot, MultiAgentStore, MultiAgentStoreOptions,
};
use pi_coding_agent::core::session_manager::SessionManager;
use pi_coding_agent::modes::interactive::theme::{ThemeColor, current_theme_if_initialized};
use pi_coding_agent::utils::ansi::strip_ansi;
use pi_tui::terminal_image::hyperlink;
use pi_tui::utils::visible_width;

struct StubGit;

struct FixedGit(Option<JsString>);

impl GitBranchRunner for FixedGit {
    fn resolve_sync(&self, _repo_dir: &JsString) -> Option<JsString> {
        self.0.clone()
    }

    fn resolve_async(&self, _repo_dir: &JsString) -> pi_ai::request::BoxFuture<'static, Option<JsString>> {
        let branch = self.0.clone();
        Box::pin(async move { branch })
    }
}

impl GitBranchRunner for StubGit {
    fn resolve_sync(&self, _repo_dir: &JsString) -> Option<JsString> {
        Some(JsString::from("main"))
    }

    fn resolve_async(&self, _repo_dir: &JsString) -> pi_ai::request::BoxFuture<'static, Option<JsString>> {
        Box::pin(async { Some(JsString::from("main")) })
    }
}

fn git_fixture_dir() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "pi-default-footer-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(dir.join(".git")).expect("git dir");
    std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
    dir
}

struct StubTui {
    renders: Arc<Mutex<usize>>,
}

impl ExtensionUiTuiBackend for StubTui {
    fn request_component_render(&self, _identity: usize) {}
    fn show_overlay(
        &self,
        _component: Box<dyn pi_coding_agent::core::extensions::ExtensionUiComponent>,
        _options: Option<pi_coding_agent::core::extensions::ExtensionUiOverlayOptions>,
    ) -> Rc<dyn pi_coding_agent::core::extensions::ExtensionUiOverlayHandle> {
        panic!("this fixture does not mount nested overlays")
    }

    fn request_render_force(&self) {
        panic!("fixture does not force redraw")
    }
    fn stop(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        panic!("fixture does not release terminal")
    }
    fn start(&self) -> Result<(), pi_js_compat::callback_error::CallbackError> {
        panic!("fixture does not acquire terminal")
    }

    fn create_fixed_cell(&self) -> std::rc::Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        panic!("this component fixture must not construct an editor")
    }
    fn request_render(&self) {
        *self.renders.lock().unwrap() += 1;
    }

    fn terminal_rows(&self) -> usize {
        40
    }

    fn terminal_columns(&self) -> usize {
        160
    }
}

fn assistant_message(input: f64, output: f64, cost: f64) -> pi_agent_core::AgentMessage {
    let mut message = pi_ai::types::AssistantMessage::empty("openai-responses", "openai", "test-model", 1.0);
    message.usage.input = input;
    message.usage.output = output;
    message.usage.cost.total = cost;
    pi_agent_core::AgentMessage::Assistant(Box::new(message))
}

fn session_with_usage(input: f64, output: f64, cost: f64) -> SessionManager {
    let mut session = SessionManager::in_memory(Some(&JsString::from("/tmp/project")), None).expect("session");
    session
        .append_message(assistant_message(input, output, cost))
        .expect("append assistant");
    session
}

struct Fixture {
    harness: Harness,
    footer_data: Arc<FooterDataProvider>,
}

async fn fixture(
    session: SessionManager,
    context_usage: Option<ContextUsage>,
    model: Option<pi_ai::types::Model>,
) -> Fixture {
    let runtime = create_extension_runtime();
    let mut options = HarnessOptions::new("/tmp/project");
    options.session_manager = Arc::new(Mutex::new(session));
    options.context_usage = context_usage;
    options.model = model;
    options.thinking_level = ThinkingLevel::High;
    let harness = Harness::new(Vec::new(), runtime, options).await;
    let repo = git_fixture_dir();
    let footer_data = Arc::new(FooterDataProvider::with_git_runner(
        JsString::from(repo.to_str().expect("fixture path must be UTF-8")),
        Arc::new(StubGit),
    ));
    Fixture { harness, footer_data }
}

fn component(
    fixture: &Fixture,
    counts: Option<DefaultFooterAgentLifecycleCounts>,
) -> pi_coding_agent::bundled_extensions::default_footer::DefaultFooterComponent {
    create_default_footer_component(DefaultFooterComponentInput {
        ctx: fixture.harness.context(),
        footer_data: Arc::clone(&fixture.footer_data),
        get_agent_counts: Some(Arc::new(move || counts)),
        get_selected_agent: None,
        get_pull_request: None,
        get_reply_speed: None,
        theme: current_theme_if_initialized().expect("theme").into(),
    })
}

#[tokio::test]
async fn shows_configured_executable_name() {
    if std::env::var_os("PI_DEFAULT_FOOTER_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", "shows_configured_executable_name", "--nocapture"])
            .env("PI_DEFAULT_FOOTER_CHILD", "1")
            .env("PI_EXECUTABLE_NAME", "pi-dev")
            .status()
            .expect("child test run");
        assert!(status.success());
        return;
    }
    let fixture = fixture(
        session_with_usage(0.0, 0.0, 0.0),
        Some(ContextUsage {
            tokens: None,
            context_window: 272_000.0,
            percent: None,
        }),
        Some(test_model(false)),
    )
    .await;
    let footer = component(&fixture, None);
    assert!(strip_ansi(&footer.render(160)[1]).contains("[pi-dev]"));
}

fn spawn_agent(store: &MultiAgentStore, name: &str, slot: Option<i64>) -> JsString {
    let mut agent = AgentSnapshot {
        key_order: Vec::new(),
        copy_extras: Vec::new(),
        id: store.allocate_agent_id_for_lifecycle_coordinator("agent").unwrap(),
        parent_id: None,
        display_name: JsString::from(name.to_owned()),
        agent_type: "worker".into(),
        origin: None,
        lifecycle: AgentLifecycle::Running,
        revision: 1,
        created_at: JsString::from("2026-06-27T00:00:00.000Z"),
        updated_at: JsString::from("2026-06-27T00:00:00.000Z"),
        cwd: JsString::from("/repo"),
        worktree: None,
        model: None,
        account: None,
        permission: AgentPermission {
            policy: "on-request".into(),
            inherited_from: None,
            narrowed: true,
        },
        network_access: None,
        slot: slot.map(|index| AgentSlot { index, pinned: true }),
        transcript: None,
        event_stream: None,
        worker: None,
        detached: None,
        current_activity: None,
        last_activity: None,
        result: None,
        error: None,
        extra: pi_js_compat::js_json::JsObject::new(),
    };
    let id = agent.id.clone();
    store.publish_lifecycle_coordinator_snapshot(&agent).unwrap();
    agent.id = JsString::default();
    id
}

// Shared support is compiled once per integration target.
#[path = "support/bundled.rs"]
pub mod shared_bundled;
#[path = "support/extensions.rs"]
pub mod shared_extensions;

async fn footer_extension_harness(
    store: Arc<MultiAgentStore>,
    session: Arc<Mutex<SessionManager>>,
) -> (Harness, Box<dyn ExtensionUiComponent>, Arc<Mutex<usize>>) {
    let runtime = create_extension_runtime();
    let extension = support::extension(&runtime, "/tmp/project", "<first-party:default-footer>", move |pi| {
        default_footer_extension(
            pi,
            &DefaultFooterExtensionOptions {
                multi_agent_store: Some(Arc::clone(&store)),
            },
        )
        .expect("default footer extension")
    })
    .await;
    let mut options = HarnessOptions::new("/tmp/project");
    options.session_manager = session;
    options.model = Some(test_model(false));
    let mut harness = Harness::new(vec![extension], runtime, options).await;
    harness.runner.set_ui_context(
        Some(harness.ui.clone()),
        pi_coding_agent::core::extensions::types::ExtensionMode::Tui,
    );
    harness
        .runner
        .emit(&mut ExtensionEvent::SessionStart(SessionStartEvent {
            reason: SessionStartReason::Startup,
            previous_session_file: None,
        }))
        .await;
    let factory = harness
        .ui
        .footer_factories
        .lock()
        .unwrap()
        .first()
        .cloned()
        .expect("footer factory");
    let renders = Arc::new(Mutex::new(0));
    let component = factory(ExtensionUiFooterContext {
        tui: ExtensionUiTui::new(Arc::new(StubTui {
            renders: Arc::clone(&renders),
        })),
        theme: current_theme_if_initialized().expect("theme").into(),
        footer_data: FooterDataProvider::new(JsString::from("/tmp/no-repository")),
    });
    (harness, component, renders)
}

#[path = "default_footer_extension/part_1.rs"]
mod part_1;

#[path = "default_footer_extension/part_2.rs"]
mod part_2;
