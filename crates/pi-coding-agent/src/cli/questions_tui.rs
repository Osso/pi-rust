//! Interactive question-center CLI and stored-question actions.

use std::cell::RefCell;
use std::collections::HashSet;
use std::io::IsTerminal;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use pi_ai::request::CallbackError;
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue};
use pi_tui::terminal::{ProcessTerminal, Terminal};
use pi_tui::tui::{Component, ComponentRef, Focusable, TuiExt, component};

use crate::cli::control_command::ControlCommandDependencies;
use crate::cli::questions_control::handle_questions_control;
use crate::cli::questions_list::{QuestionListComponent, QuestionListOptions, format_age};
use crate::cli::startup_ui::{create_startup_tui, start_startup_tui};
use crate::core::extensions::types::{
    ExtensionUiComponent, ExtensionUiDone, ExtensionUiFactoryContext, ExtensionUiTui, ExtensionUiTuiBackend,
};
use crate::core::keybindings::KeybindingsManager;
use crate::core::session_control_db::{UserQuestionStatus, get_control_db_path};
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use crate::core::tools::ask_questions_panel::QuestionPanel;
use crate::modes::interactive::components::extension_input::{ExtensionInputComponent, ExtensionInputOptions};
use crate::modes::interactive::components::extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions};
use crate::modes::interactive::theme::current_theme;
use crate::questions::question_center::{
    AgentQuestionEntry, AgentQuestionState, AnswerOutcome, AskTarget, QuestionCenter, QuestionEntry, SessionAddress,
    UserQuestionEntry, answer_agent_question, ask_agent, list_ask_targets, list_question_entries, list_session_names,
    lookup_question_session_names, open_question_center, panel_questions, session_name_key,
};

const ASK_FOLLOW_UP: &str = "Ask a follow-up";
const BACK: &str = "Back";
const REVISE: &str = "Revise the answer";
const ANSWER_LATE: &str = "Answer it now (the asker gets your answer as a message)";
const MANUAL_TARGET: &str = "Enter host:session-id";
const REFRESH_INTERVAL: Duration = Duration::from_secs(2);
const UI_POLL_INTERVAL: Duration = Duration::from_millis(5);

#[derive(Clone)]
enum ViewState {
    List,
    AgentDetail(AgentQuestionEntry),
    UserDetail(UserQuestionEntry),
    TargetSelector(IndexMap<JsString, AskTarget>),
    ManualTargetInput,
    AskInput(SessionAddress),
    FollowUpInput(UserQuestionEntry),
    AnswerPanel(AgentQuestionEntry),
}

enum QuestionsEvent {
    Entry(Box<QuestionEntry>),
    Cancel,
    ToggleAll,
    Refresh,
    NewQuestion,
    Selected(JsString),
    InputSubmit(JsString),
    PanelResult(Option<JsValue>),
    Render,
    RemoteNames {
        refresh: bool,
        result: Result<IndexMap<JsString, JsString>, JsString>,
    },
}

/// Runs `pi questions` when `args` start with `questions`, and `pi control questions` before the generic control handler.
pub async fn handle_questions_command(args: &[String]) -> Result<Option<i32>, CallbackError> {
    if args.first().map(String::as_str) == Some("control") && args.get(1).map(String::as_str) == Some("questions") {
        let dependencies = ProcessControlCommandDependencies;
        let outcome = handle_questions_control(args, &dependencies)?;
        return Ok(Some(outcome.exit_code.unwrap_or(0)));
    }
    if args.first().map(String::as_str) != Some("questions") {
        return Ok(None);
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        crate::main_runner::write_stderr(
            "pi questions requires an interactive terminal; use pi control questions list\n",
        );
        return Ok(Some(1));
    }

    let cwd = crate::utils::paths::process_cwd().map_err(CallbackError::from)?;
    let agent_dir = crate::config::get_agent_dir().map_err(CallbackError::from)?;
    let settings = SettingsManager::create(
        &cwd,
        Some(&agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(false),
        },
    )
    .map_err(CallbackError::from)?;
    let control_db_path = get_control_db_path(&crate::config::get_user_state_root().map_err(CallbackError::from)?);
    let center = open_question_center(&settings, control_db_path).map_err(CallbackError::from)?;
    let env = pi_js_compat::process_env::vars().into_iter().collect();
    let terminal: Rc<RefCell<dyn Terminal>> = Rc::new(RefCell::new(ProcessTerminal::new()));
    let ui = create_startup_tui(&settings, terminal, &env).await?;
    let keybindings = KeybindingsManager::create(Some(&agent_dir)).map_err(CallbackError::from)?;
    keybindings.clone().install();
    let mut app = QuestionsApp::new(Rc::clone(&ui), center, keybindings);
    app.show_list(false);
    start_startup_tui(&ui, &settings, &env)?;
    app.run().await;
    ui.stop()
        .map_err(|error| CallbackError::from_error(error.to_string().into(), error))?;
    Ok(Some(0))
}

struct ProcessControlCommandDependencies;

impl ControlCommandDependencies for ProcessControlCommandDependencies {}

/// TUI state for the standalone question center.
pub struct QuestionsApp {
    ui: Rc<pi_tui::TUI>,
    center: QuestionCenter,
    keybindings: KeybindingsManager,
    event_sender: Sender<QuestionsEvent>,
    event_receiver: Receiver<QuestionsEvent>,
    current: Option<ComponentRef>,
    current_list: Option<ComponentRef>,
    view: ViewState,
    notice: JsString,
    show_all: bool,
    remote_names: IndexMap<JsString, JsString>,
    remote_names_attempted: HashSet<JsString>,
    remote_names_loading: bool,
    remote_names_controller: Option<AbortController>,
    last_refresh: Instant,
    closed: bool,
}

impl QuestionsApp {
    pub fn new(ui: Rc<pi_tui::TUI>, center: QuestionCenter, keybindings: KeybindingsManager) -> Self {
        let (event_sender, event_receiver) = channel();
        Self {
            ui,
            center,
            keybindings,
            event_sender,
            event_receiver,
            current: None,
            current_list: None,
            view: ViewState::List,
            notice: JsString::default(),
            show_all: false,
            remote_names: IndexMap::new(),
            remote_names_attempted: HashSet::new(),
            remote_names_loading: false,
            remote_names_controller: None,
            last_refresh: Instant::now(),
            closed: false,
        }
    }

    pub fn show_list(&mut self, refresh_names: bool) {
        let entries = self.read_entries_for_list();
        self.load_remote_names(&entries, refresh_names);
        let visible = filter_visible_entries(&entries, self.show_all);
        let names = match list_session_names(&self.center) {
            Ok(mut names) => {
                merge_session_names(&mut names, &self.remote_names);
                names
            }
            Err(error) => {
                self.notice = js_format!("Error: {}", error.message());
                self.remote_names.clone()
            }
        };
        let heading: JsString = if self.show_all {
            "All questions, last three days, newest first".into()
        } else {
            "Unanswered questions, newest first".into()
        };
        let empty_text: JsString = if self.show_all {
            "No questions in the last three days.".into()
        } else {
            "Nothing is waiting.".into()
        };
        let toggle_label: JsString = if self.show_all {
            "unanswered only"
        } else {
            "all questions"
        }
        .into();
        let notice = std::mem::take(&mut self.notice);
        let list = self.create_list_component(visible, names, heading, empty_text, toggle_label, notice);
        self.current_list = Some(Rc::clone(&list));
        self.view = ViewState::List;
        self.mount(list);
        self.last_refresh = Instant::now();
    }

    fn read_entries_for_list(&mut self) -> Vec<QuestionEntry> {
        match list_question_entries(&self.center) {
            Ok(entries) => entries,
            Err(error) => {
                self.notice = js_format!("Error: {}", error.message());
                Vec::new()
            }
        }
    }

    fn create_list_component(
        &self,
        entries: Vec<QuestionEntry>,
        session_names: IndexMap<JsString, JsString>,
        heading: JsString,
        empty_text: JsString,
        toggle_label: JsString,
        notice: JsString,
    ) -> ComponentRef {
        let sender = self.event_sender.clone();
        component(QuestionListComponent::new(QuestionListOptions {
            heading,
            notice,
            empty_text,
            toggle_label,
            entries,
            session_names,
            now_ms: pi_js_compat::date::js_now_millis() as i64,
            keybindings: self.keybindings.clone(),
            on_entry: Rc::new({
                let sender = sender.clone();
                move |entry| {
                    let _ = sender.send(QuestionsEvent::Entry(Box::new(entry)));
                }
            }),
            on_cancel: Rc::new({
                let sender = sender.clone();
                move || {
                    let _ = sender.send(QuestionsEvent::Cancel);
                }
            }),
            on_toggle_all: Rc::new({
                let sender = sender.clone();
                move || {
                    let _ = sender.send(QuestionsEvent::ToggleAll);
                }
            }),
            on_refresh: Rc::new({
                let sender = sender.clone();
                move || {
                    let _ = sender.send(QuestionsEvent::Refresh);
                }
            }),
            on_new_question: Rc::new(move || {
                let _ = sender.send(QuestionsEvent::NewQuestion);
            }),
        }))
    }

    fn mount(&mut self, component: ComponentRef) {
        if let Some(current) = self.current.take() {
            self.ui.remove_child(&current);
        }
        self.ui.add_child(Rc::clone(&component));
        self.ui.set_focus(Some(Rc::clone(&component)));
        self.current = Some(component);
        self.ui.request_render(false);
    }

    fn show_selector(&mut self, title: JsString, options: Vec<JsString>, view: ViewState) {
        let sender = self.event_sender.clone();
        let selector = ExtensionSelectorComponent::new(
            &title,
            options,
            Rc::new(move |option| {
                let _ = sender.send(QuestionsEvent::Selected(option));
            }),
            Rc::new({
                let sender = self.event_sender.clone();
                move || {
                    let _ = sender.send(QuestionsEvent::Cancel);
                }
            }),
            ExtensionSelectorOptions {
                request_render: Some(self.render_callback()),
                ..ExtensionSelectorOptions::default()
            },
        );
        self.view = view;
        self.current_list = None;
        self.mount(component(selector));
    }

    fn show_input(&mut self, title: JsString, view: ViewState) {
        let sender = self.event_sender.clone();
        let input = ExtensionInputComponent::new(
            &title,
            None,
            Rc::new(move |value| {
                let _ = sender.send(QuestionsEvent::InputSubmit(value));
            }),
            Rc::new({
                let sender = self.event_sender.clone();
                move || {
                    let _ = sender.send(QuestionsEvent::Cancel);
                }
            }),
            ExtensionInputOptions {
                request_render: Some(self.render_callback()),
                timeout: None,
                secret: false,
            },
        );
        self.view = view;
        self.current_list = None;
        self.mount(component(input));
    }

    fn render_callback(&self) -> Rc<dyn Fn()> {
        let ui = Rc::clone(&self.ui);
        Rc::new(move || ui.request_render(false))
    }

    fn show_agent_question(&mut self, entry: AgentQuestionEntry) {
        if entry.state == AgentQuestionState::Open {
            self.show_answer_panel(entry);
            return;
        }
        let mut options = Vec::new();
        match entry.state {
            AgentQuestionState::Answered => options.push(REVISE.into()),
            AgentQuestionState::Cancelled => options.push(ANSWER_LATE.into()),
            AgentQuestionState::Supervisor | AgentQuestionState::Open => {}
        }
        options.push(BACK.into());
        self.show_selector(describe_agent_question(&entry), options, ViewState::AgentDetail(entry));
    }

    fn show_user_question(&mut self, entry: UserQuestionEntry) {
        self.show_selector(
            describe_user_question(&entry),
            vec![ASK_FOLLOW_UP.into(), BACK.into()],
            ViewState::UserDetail(entry),
        );
    }

    fn show_answer_panel(&mut self, entry: AgentQuestionEntry) {
        let questions = match panel_questions(&entry) {
            Ok(questions) => questions,
            Err(error) => {
                self.notice = js_format!("Error: {}", error.message());
                self.show_list(false);
                return;
            }
        };
        let sender = self.event_sender.clone();
        let done = ExtensionUiDone::new(Rc::new(move |result| {
            let _ = sender.send(QuestionsEvent::PanelResult(result));
        }));
        let context = ExtensionUiFactoryContext {
            tui: ExtensionUiTui::new(Arc::new(QuestionPanelBackend {
                sender: self.event_sender.clone(),
            })),
            theme: current_theme(),
            keybindings: self.keybindings.clone(),
        };
        let panel = QuestionPanel::new(questions, context, done);
        self.view = ViewState::AnswerPanel(entry);
        self.current_list = None;
        self.mount(component(QuestionPanelComponent { panel }));
    }

    fn choose_target(&mut self) {
        let targets = match list_ask_targets(&self.center) {
            Ok(targets) => targets,
            Err(error) => {
                self.notice = js_format!("Error: {}", error.message());
                self.show_list(false);
                return;
            }
        };
        let mut targets_by_label = IndexMap::new();
        for target in targets {
            targets_by_label.insert(target.label.clone(), target);
        }
        let mut options = targets_by_label.keys().cloned().collect::<Vec<_>>();
        options.push(MANUAL_TARGET.into());
        self.show_selector(
            "Ask which session?".into(),
            options,
            ViewState::TargetSelector(targets_by_label),
        );
    }

    fn handle_selected(&mut self, option: JsString) {
        match self.view.clone() {
            ViewState::AgentDetail(entry) => {
                if option == BACK {
                    self.show_list(false);
                } else {
                    self.show_answer_panel(entry);
                }
            }
            ViewState::UserDetail(entry) => {
                if option == ASK_FOLLOW_UP {
                    self.show_input(
                        js_format!("Follow-up to {}", entry.ref_id),
                        ViewState::FollowUpInput(entry),
                    );
                } else {
                    self.show_list(false);
                }
            }
            ViewState::TargetSelector(targets) => {
                if option == MANUAL_TARGET {
                    self.show_input(
                        "Session (host:session-id, or session-id on this host)".into(),
                        ViewState::ManualTargetInput,
                    );
                } else if let Some(target) = targets.get(&option) {
                    self.show_input(
                        js_format!("Question for {}", describe_address(&target.session)),
                        ViewState::AskInput(target.session.clone()),
                    );
                } else {
                    self.show_list(false);
                }
            }
            _ => self.show_list(false),
        }
    }

    fn handle_input(&mut self, question: JsString) {
        match self.view.clone() {
            ViewState::ManualTargetInput => {
                let target = parse_manual_target(&question);
                self.show_input(
                    js_format!("Question for {}", describe_address(&target)),
                    ViewState::AskInput(target),
                );
            }
            ViewState::AskInput(target) => {
                let result = ask_agent(&self.center, &target, &question, None)
                    .map(|entry| js_format!("asked {}", entry.ref_id))
                    .map_err(|error| js_format!("Error: {}", error.message()));
                self.set_action_result(result);
            }
            ViewState::FollowUpInput(parent) => {
                let result = ask_agent(&self.center, &parent.session, &question, Some(&parent))
                    .map(|entry| js_format!("asked {}", entry.ref_id))
                    .map_err(|error| js_format!("Error: {}", error.message()));
                self.set_action_result(result);
            }
            _ => self.show_list(false),
        }
    }

    fn handle_panel_result(&mut self, result: Option<JsValue>) {
        let ViewState::AnswerPanel(entry) = self.view.clone() else {
            self.show_list(false);
            return;
        };
        let Some(result) = result.as_ref().and_then(JsValue::as_object) else {
            self.show_list(false);
            return;
        };
        if result.get("cancelled").and_then(JsValue::as_bool).unwrap_or(true) {
            self.show_list(false);
            return;
        }
        let answers = result
            .get("answers")
            .and_then(JsValue::as_object)
            .cloned()
            .unwrap_or_default();
        let result = answer_agent_question(&self.center, &entry, &answers)
            .map(|outcome| js_format!("{} {}", answer_outcome(outcome), entry.ref_id))
            .map_err(|error| js_format!("Error: {}", error.message()));
        self.set_action_result(result);
    }

    fn set_action_result(&mut self, result: Result<JsString, JsString>) {
        self.notice = match result {
            Ok(message) | Err(message) => message,
        };
        self.show_list(false);
    }

    fn load_remote_names(&mut self, entries: &[QuestionEntry], refresh: bool) {
        if self.closed || self.remote_names_loading {
            return;
        }
        let local_host = pi_coding_agent_base::server_wire::local_hostname();
        let requested = self.remote_sessions_to_lookup(entries, refresh, &local_host);
        if requested.is_empty() {
            return;
        }
        self.mark_remote_name_lookup_attempts(&requested, &local_host);
        self.spawn_remote_name_lookup(requested, refresh);
    }

    fn remote_sessions_to_lookup(
        &self,
        entries: &[QuestionEntry],
        refresh: bool,
        local_host: &JsString,
    ) -> Vec<QuestionEntry> {
        if refresh {
            return entries.to_vec();
        }
        entries
            .iter()
            .filter(|entry| {
                let session = entry.session();
                let Some(host) = session.host.as_ref().filter(|host| !host.is_empty()) else {
                    return false;
                };
                host != local_host
                    && !self
                        .remote_names_attempted
                        .contains(&session_name_key(Some(host), &session.session_id))
            })
            .cloned()
            .collect()
    }

    fn mark_remote_name_lookup_attempts(&mut self, entries: &[QuestionEntry], local_host: &JsString) {
        for entry in entries {
            let session = entry.session();
            if let Some(host) = session.host.as_ref().filter(|host| !host.is_empty())
                && host != local_host
            {
                self.remote_names_attempted
                    .insert(session_name_key(Some(host), &session.session_id));
            }
        }
    }

    fn spawn_remote_name_lookup(&mut self, requested: Vec<QuestionEntry>, refresh: bool) {
        self.remote_names_loading = true;
        let controller = AbortController::new();
        let signal = controller.signal();
        self.remote_names_controller = Some(controller);
        let center = self.center.clone();
        let sender = self.event_sender.clone();
        tokio::spawn(async move {
            let result = lookup_question_session_names(&center, &requested, Some(signal))
                .await
                .map_err(|error| error.message().clone());
            let _ = sender.send(QuestionsEvent::RemoteNames { refresh, result });
        });
    }

    fn poll_remote_names(&mut self, refresh: bool, result: Result<IndexMap<JsString, JsString>, JsString>) {
        self.remote_names_loading = false;
        self.remote_names_controller = None;
        if self.closed {
            return;
        }
        if let Ok(names) = result {
            if refresh {
                self.remote_names = names;
            } else {
                for (key, value) in names {
                    self.remote_names.insert(key, value);
                }
            }
            if matches!(self.view, ViewState::List) {
                self.reload_visible_list(false);
            }
        }
    }

    fn session_names(&self) -> Result<IndexMap<JsString, JsString>, JsString> {
        let mut names = list_session_names(&self.center).map_err(|error| error.message().clone())?;
        merge_session_names(&mut names, &self.remote_names);
        Ok(names)
    }

    fn reload_visible_list(&mut self, refresh_names: bool) {
        if self.closed || !matches!(self.view, ViewState::List) {
            return;
        }
        let all_entries = match list_question_entries(&self.center) {
            Ok(entries) => entries,
            Err(error) => {
                self.notice = js_format!("Error: {}", error.message());
                self.show_list(false);
                return;
            }
        };
        self.load_remote_names(&all_entries, refresh_names);
        let entries = filter_visible_entries(&all_entries, self.show_all);
        let names = match self.session_names() {
            Ok(names) => names,
            Err(error) => {
                self.notice = js_format!("Error: {}", error);
                IndexMap::new()
            }
        };
        if let Some(component) = &self.current_list
            && let Ok(mut component) = component.try_borrow_mut()
            && let Some(list) = component
                .as_any_mut()
                .and_then(|value| value.downcast_mut::<QuestionListComponent>())
        {
            list.update(entries, names, pi_js_compat::date::js_now_millis() as i64);
            self.ui.request_render(false);
        }
    }

    fn handle_event(&mut self, event: QuestionsEvent) {
        match event {
            QuestionsEvent::Entry(entry) => match *entry {
                QuestionEntry::Agent(entry) => self.show_agent_question(*entry),
                QuestionEntry::User(entry) => self.show_user_question(entry),
            },
            QuestionsEvent::Cancel => {
                if matches!(self.view, ViewState::List) {
                    self.closed = true;
                } else {
                    self.show_list(false);
                }
            }
            QuestionsEvent::ToggleAll => {
                self.show_all = !self.show_all;
                self.show_list(false);
            }
            QuestionsEvent::Refresh => self.reload_visible_list(true),
            QuestionsEvent::NewQuestion => self.choose_target(),
            QuestionsEvent::Selected(option) => self.handle_selected(option),
            QuestionsEvent::InputSubmit(value) => self.handle_input(value),
            QuestionsEvent::PanelResult(result) => self.handle_panel_result(result),
            QuestionsEvent::Render => self.ui.request_render(false),
            QuestionsEvent::RemoteNames { refresh, result } => self.poll_remote_names(refresh, result),
        }
    }

    fn poll_events(&mut self) {
        while let Ok(event) = self.event_receiver.try_recv() {
            self.handle_event(event);
        }
    }

    /// Yields to the runtime between UI polls so spawned work (remote session-name lookups) runs.
    async fn run(&mut self) {
        let ui = Rc::clone(&self.ui);
        while !self.closed {
            ui.base().process_events_with(|| {
                self.poll_events();
                !self.closed
            });
            self.poll_events();
            if self.closed {
                break;
            }
            self.refresh_list_if_due();
            self.flush_pending_render();
            tokio::time::sleep(UI_POLL_INTERVAL).await;
        }
        self.abort_remote_name_lookup();
    }

    fn refresh_list_if_due(&mut self) {
        let should_refresh =
            matches!(self.view, ViewState::List) && !self.show_all && self.last_refresh.elapsed() >= REFRESH_INTERVAL;
        if should_refresh {
            self.reload_visible_list(false);
            self.last_refresh = Instant::now();
        }
    }

    fn flush_pending_render(&self) {
        self.ui
            .base()
            .flush_pending_renders()
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error));
    }

    fn abort_remote_name_lookup(&mut self) {
        if let Some(controller) = self.remote_names_controller.take() {
            controller.abort(None);
        }
    }
}

struct QuestionPanelComponent {
    panel: QuestionPanel,
}

impl Component for QuestionPanelComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        ExtensionUiComponent::render(&self.panel, width)
    }

    fn handle_input(&mut self, data: &JsString) {
        ExtensionUiComponent::handle_input(&self.panel, data);
    }

    fn wants_input(&self) -> bool {
        ExtensionUiComponent::wants_input(&self.panel)
    }

    fn wants_key_release(&self) -> bool {
        ExtensionUiComponent::wants_key_release(&self.panel)
    }

    fn invalidate(&mut self) {
        ExtensionUiComponent::invalidate(&self.panel);
    }

    fn dispose(&mut self) {
        ExtensionUiComponent::dispose(&self.panel);
    }

    fn as_focusable_mut(&mut self) -> Option<&mut dyn Focusable> {
        Some(self)
    }
}

impl Focusable for QuestionPanelComponent {
    fn focused(&self) -> bool {
        ExtensionUiComponent::focused(&self.panel).unwrap_or(false)
    }

    fn set_focused(&mut self, focused: bool) {
        ExtensionUiComponent::set_focused(&self.panel, focused);
    }
}

struct QuestionPanelBackend {
    sender: Sender<QuestionsEvent>,
}

impl ExtensionUiTuiBackend for QuestionPanelBackend {
    fn create_fixed_cell(&self) -> Rc<dyn pi_tui::components::editor::EditorFixedCell> {
        panic!("question panel does not create editor fixed cells")
    }

    fn request_render(&self) {
        let _ = self.sender.send(QuestionsEvent::Render);
    }

    fn request_component_render(&self, _component_identity: usize) {
        self.request_render();
    }

    fn request_render_force(&self) {
        self.request_render();
    }

    fn stop(&self) -> Result<(), CallbackError> {
        Ok(())
    }

    fn start(&self) -> Result<(), CallbackError> {
        Ok(())
    }

    fn terminal_rows(&self) -> usize {
        0
    }

    fn terminal_columns(&self) -> usize {
        0
    }

    fn show_overlay(
        &self,
        _component: Box<dyn crate::core::extensions::types::ExtensionUiComponent>,
        _options: Option<crate::core::extensions::types::ExtensionUiOverlayOptions>,
    ) -> Rc<dyn crate::core::extensions::types::ExtensionUiOverlayHandle> {
        panic!("question panel does not create overlays")
    }
}

fn filter_visible_entries(entries: &[QuestionEntry], show_all: bool) -> Vec<QuestionEntry> {
    entries
        .iter()
        .filter(|entry| show_all || is_unanswered(entry))
        .cloned()
        .collect()
}

fn merge_session_names(names: &mut IndexMap<JsString, JsString>, additions: &IndexMap<JsString, JsString>) {
    for (key, value) in additions {
        names.insert(key.clone(), value.clone());
    }
}

fn is_unanswered(entry: &QuestionEntry) -> bool {
    match entry {
        QuestionEntry::Agent(entry) => {
            matches!(entry.state, AgentQuestionState::Open | AgentQuestionState::Supervisor)
        }
        QuestionEntry::User(entry) => entry.state == UserQuestionStatus::Open,
    }
}

fn answer_outcome(outcome: AnswerOutcome) -> &'static str {
    match outcome {
        AnswerOutcome::Answered => "answered",
        AnswerOutcome::Revised => "revised",
    }
}

fn describe_address(address: &SessionAddress) -> JsString {
    match address.host.as_ref().filter(|host| !host.is_empty()) {
        Some(host) => js_format!("{}:{}", host, address.session_id),
        None => address.session_id.clone(),
    }
}

fn field(label: &str, value: &JsString) -> JsString {
    JsString::from(label).pad_end(10) + value
}

fn asked_field(entry: &QuestionEntry) -> JsString {
    let created_at = entry.created_at();
    let at = created_at.get(..16).unwrap_or(created_at).replace('T', " ");
    js_format!(
        "{}{} UTC ({} ago)",
        JsString::from("Asked").pad_end(10),
        at,
        format_age(created_at, pi_js_compat::date::js_now_millis() as i64)
    )
}

fn describe_user_question(entry: &UserQuestionEntry) -> JsString {
    let mut lines = vec![
        js_format!(
            "{}  you →  [{}]",
            entry.ref_id,
            crate::questions::question_center::user_state_name(entry.state)
        ),
        JsString::default(),
    ];
    lines.push(field("Question", &entry.question));
    lines.push(field(
        "Answer",
        entry.answer.as_ref().unwrap_or(&JsString::from("(no answer yet)")),
    ));
    if entry.state == UserQuestionStatus::Answered {
        lines.push(field("Source", &"Agent".into()));
    }
    lines.push(field("Session", &describe_address(&entry.session)));
    if let Some(parent_id) = entry.parent_id {
        lines.push(field("Follow-up", &js_format!("to u{}", parent_id)));
    }
    lines.push(asked_field(&QuestionEntry::User(entry.clone())));
    JsString::join(lines, "\n")
}

fn describe_agent_question(entry: &AgentQuestionEntry) -> JsString {
    let mut lines = vec![
        js_format!(
            "{}  → you  [{}]",
            entry.ref_id,
            crate::questions::question_center::agent_state_name(entry.state)
        ),
        JsString::default(),
    ];
    if let Some(questions) = entry.questions.as_ref().and_then(JsValue::as_array) {
        lines.extend(agent_question_answer_lines(entry, questions));
    }
    if let Some(source) = agent_question_source(entry) {
        lines.push(field("Source", &source));
    }
    lines.push(field("Session", &describe_address(&entry.session)));
    lines.push(asked_field(&QuestionEntry::Agent(Box::new(entry.clone()))));
    JsString::join(lines, "\n")
}

fn agent_question_answer_lines(entry: &AgentQuestionEntry, questions: &[JsValue]) -> Vec<JsString> {
    questions
        .iter()
        .flat_map(|question| {
            let question = question
                .get("question")
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_else(|| "undefined".into());
            let answer = entry
                .answers
                .as_ref()
                .and_then(|answers| answers.get(&question))
                .filter(|answer| !matches!(answer, JsValue::Null))
                .and_then(JsValue::as_string)
                .cloned()
                .unwrap_or_else(|| "(no answer)".into());
            [field("Question", &question), field("Answer", &answer)]
        })
        .collect()
}

fn agent_question_source(entry: &AgentQuestionEntry) -> Option<JsString> {
    if entry.state != AgentQuestionState::Answered {
        return None;
    }
    let answerer = entry
        .answered_by
        .as_ref()
        .filter(|value| !matches!(value, JsValue::Null))
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_else(|| "unknown".into());
    if !entry.revised_at.as_ref().is_some_and(pi_js_compat::js_json::is_truthy) {
        return Some(answerer);
    }
    let revised_at = entry
        .revised_at
        .as_ref()
        .and_then(JsValue::as_string)
        .cloned()
        .unwrap_or_default();
    Some(js_format!("{}, revised {}", answerer, revised_at))
}

fn parse_manual_target(value: &JsString) -> SessionAddress {
    let value = value.trim();
    let separator = value.units().iter().rposition(|unit| *unit == u16::from(b':'));
    match separator {
        Some(index) => SessionAddress {
            host: Some(value.slice(0, index)),
            session_id: value.slice(index + 1, value.len()),
        },
        None => SessionAddress {
            session_id: value,
            host: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pi_tui::terminal::TerminalEvent;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct SilentTerminal {
        input_batches: VecDeque<Vec<TerminalEvent>>,
    }

    impl Terminal for SilentTerminal {
        fn start(&mut self) -> Result<(), CallbackError> {
            Ok(())
        }
        fn stop(&mut self) -> Result<(), CallbackError> {
            Ok(())
        }
        fn drain_input(&mut self, _max_ms: u64, _idle_ms: u64) {}
        fn write(&mut self, _data: &JsString) {}
        fn columns(&self) -> usize {
            80
        }
        fn rows(&self) -> usize {
            24
        }
        fn kitty_protocol_active(&self) -> bool {
            false
        }
        fn move_by(&mut self, _lines: isize) {}
        fn hide_cursor(&mut self) {}
        fn show_cursor(&mut self) {}
        fn clear_line(&mut self) {}
        fn clear_from_cursor(&mut self) {}
        fn clear_screen(&mut self) {}
        fn set_title(&mut self, _title: &JsString) {}
        fn set_progress(&mut self, _active: bool) {}
        fn poll_events(&mut self) -> Vec<TerminalEvent> {
            self.input_batches.pop_front().unwrap_or_default()
        }
    }

    /// `pi` runs on a current-thread runtime: the UI loop must yield so tasks it spawns (remote
    /// session-name lookups) make progress and report back.
    #[test]
    fn ui_loop_lets_spawned_tasks_report_back_on_the_current_thread_runtime() {
        let (done_sender, done_receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                crate::modes::interactive::theme::init_theme(None, false).unwrap();
                let directory = tempfile::tempdir().unwrap();
                let terminal: Rc<RefCell<dyn Terminal>> = Rc::new(RefCell::new(SilentTerminal::default()));
                let center = QuestionCenter {
                    control_db_path: directory
                        .path()
                        .join("control.sqlite")
                        .to_string_lossy()
                        .into_owned()
                        .into(),
                    supervisor_session_id: None,
                };
                let mut app = QuestionsApp::new(
                    pi_tui::TUI::new(terminal),
                    center,
                    KeybindingsManager::new(Default::default(), None),
                );
                let sender = app.event_sender.clone();
                tokio::spawn(async move {
                    let _ = sender.send(QuestionsEvent::Cancel);
                });
                app.run().await;
            });
            let _ = done_sender.send(());
        });
        done_receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("the UI loop processed the spawned task's event");
    }

    #[tokio::test]
    async fn batched_keys_follow_question_screen_transitions() {
        use crate::core::session_control_db::list_user_questions;
        use crate::questions::question_center::read_question_entry;

        crate::modes::interactive::theme::init_theme(None, false).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let center = QuestionCenter {
            control_db_path: directory.path().join("control.sqlite").to_str().unwrap().into(),
            supervisor_session_id: Some("supervisor-local".into()),
        };
        let request_id = post_open_agent_question(&center);

        // Answer the selected question, then ask a new question through the manual target input.
        // Each batch reaches the terminal event dispatcher in a single poll.
        let input_batches = ["\ryes\r", "\x0e\rworker-two\rWhat next?\r", "\x1b", "\x1b"]
            .into_iter()
            .map(|batch| {
                batch
                    .chars()
                    .map(|key| TerminalEvent::Input(key.to_string().into()))
                    .collect()
            })
            .collect();
        let terminal: Rc<RefCell<dyn Terminal>> = Rc::new(RefCell::new(SilentTerminal { input_batches }));
        let keybindings = KeybindingsManager::new(Default::default(), None);
        keybindings.clone().install();
        let mut app = QuestionsApp::new(pi_tui::TUI::new(terminal), center.clone(), keybindings);
        app.show_list(false);
        tokio::time::timeout(Duration::from_secs(5), app.run())
            .await
            .expect("Escape returns from the question center");

        let QuestionEntry::Agent(answered) = read_question_entry(&center, &js_format!("a{}", request_id)).unwrap()
        else {
            panic!("expected the stored agent question");
        };
        assert_eq!(
            answered
                .answers
                .as_ref()
                .and_then(|answers| answers.get("Continue?"))
                .and_then(JsValue::as_string),
            Some(&JsString::from("yes"))
        );
        assert_eq!(answered.state, AgentQuestionState::Answered);
        let asked = list_user_questions(center.control_db_path.clone()).unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].target_session_id, "worker-two");
        assert_eq!(asked[0].question, "What next?");
    }

    fn post_open_agent_question(center: &QuestionCenter) -> i64 {
        use crate::core::session_control_db::{
            PostSupervisorRequestInput, SupervisorReplyRoute, SupervisorRequestKind, claim_next_supervisor_request,
            complete_supervisor_request, post_supervisor_request,
        };
        use pi_js_compat::js_json;

        let payload = js_json::parse_lossless(r#"{"questions":[{"question":"Continue?"}]}"#).unwrap();
        let route = SupervisorReplyRoute {
            session_id: "worker-one".into(),
            agent_id: None,
            request_id: "request-one".into(),
            host: None,
        };
        let path = &center.control_db_path;
        let id = post_supervisor_request(
            path.clone(),
            &PostSupervisorRequestInput {
                sender_session_id: route.session_id.clone(),
                project_id: "test-project".into(),
                kind: SupervisorRequestKind::Question,
                payload: payload.as_object().unwrap().clone(),
                reply_to: Some(js_json::to_value(&route).unwrap()),
                deadline_at: "9999-12-31T23:59:59.999Z".to_owned(),
            },
        )
        .unwrap();
        let token = "claim-token".into();
        assert_eq!(
            claim_next_supervisor_request(path.clone(), &token).unwrap().unwrap().id,
            id
        );
        let escalation = js_json::parse_lossless(r#"{"kind":"escalate","reason":"User decides."}"#).unwrap();
        complete_supervisor_request(path.clone(), id, &token, &escalation).unwrap();
        id
    }

    fn agent_entry(state: AgentQuestionState) -> Box<AgentQuestionEntry> {
        Box::new(AgentQuestionEntry {
            ref_id: "a1".into(),
            id: 1,
            created_at: "2026-11-26T10:00:00.000Z".to_owned(),
            session: SessionAddress {
                session_id: "agent-session".into(),
                host: None,
            },
            tool_call_id: "call-1".into(),
            blocking: false,
            inbox: false,
            questions: Some(JsValue::Array(Vec::new())),
            state,
            answers: None,
            answered_by: None,
            revised_at: None,
        })
    }

    #[test]
    fn unanswered_filter_includes_open_user_questions_and_waiting_agent_questions() {
        let user = UserQuestionEntry {
            ref_id: "u1".into(),
            id: 1,
            created_at: "2026-11-26T10:00:00.000Z".to_owned(),
            session: SessionAddress {
                session_id: "worker".into(),
                host: None,
            },
            question: "Why did the build fail?".into(),
            parent_id: None,
            state: UserQuestionStatus::Open,
            answer: None,
            answered_at: None,
        };
        assert!(is_unanswered(&QuestionEntry::User(user.clone())));
        assert!(!is_unanswered(&QuestionEntry::User(UserQuestionEntry {
            state: UserQuestionStatus::Answered,
            ..user
        })));
        assert!(is_unanswered(&QuestionEntry::Agent(agent_entry(
            AgentQuestionState::Open
        ))));
        assert!(is_unanswered(&QuestionEntry::Agent(agent_entry(
            AgentQuestionState::Supervisor
        ))));
        assert!(!is_unanswered(&QuestionEntry::Agent(agent_entry(
            AgentQuestionState::Answered
        ))));
        assert!(!is_unanswered(&QuestionEntry::Agent(agent_entry(
            AgentQuestionState::Cancelled
        ))));
    }

    #[test]
    fn unanswered_filter_selects_waiting_rows_and_all_mode_keeps_history() {
        let open_user = UserQuestionEntry {
            ref_id: "open-user".into(),
            id: 1,
            created_at: "2026-11-26T10:00:00.000Z".to_owned(),
            session: SessionAddress {
                session_id: "worker".into(),
                host: None,
            },
            question: "Why did the build fail?".into(),
            parent_id: None,
            state: UserQuestionStatus::Open,
            answer: None,
            answered_at: None,
        };
        let answered_user = UserQuestionEntry {
            state: UserQuestionStatus::Answered,
            ..open_user.clone()
        };
        let entries = vec![
            QuestionEntry::User(open_user.clone()),
            QuestionEntry::User(answered_user),
            QuestionEntry::Agent(agent_entry(AgentQuestionState::Open)),
            QuestionEntry::Agent(agent_entry(AgentQuestionState::Supervisor)),
            QuestionEntry::Agent(agent_entry(AgentQuestionState::Answered)),
            QuestionEntry::Agent(agent_entry(AgentQuestionState::Cancelled)),
        ];
        assert_eq!(
            filter_visible_entries(&entries, false),
            vec![
                QuestionEntry::User(open_user),
                QuestionEntry::Agent(agent_entry(AgentQuestionState::Open)),
                QuestionEntry::Agent(agent_entry(AgentQuestionState::Supervisor)),
            ]
        );
        assert_eq!(filter_visible_entries(&entries, true), entries);
    }

    #[test]
    fn question_panel_adapter_renders_and_returns_the_answer() {
        use crate::core::tools::ask_questions::Question;

        crate::modes::interactive::theme::init_theme(None, false).unwrap();
        let (sender, _receiver) = channel();
        let result = Rc::new(RefCell::new(None));
        let result_callback = Rc::clone(&result);
        let done = ExtensionUiDone::new(Rc::new(move |value| *result_callback.borrow_mut() = value));
        let panel = QuestionPanel::new(
            vec![Question {
                question: "Use which test runner?".into(),
                header: Some("Tests".into()),
                options: None,
                multi_select: None,
            }],
            ExtensionUiFactoryContext {
                tui: ExtensionUiTui::new(Arc::new(QuestionPanelBackend { sender })),
                theme: current_theme(),
                keybindings: KeybindingsManager::new(Default::default(), None),
            },
            done,
        );
        let mut component = QuestionPanelComponent { panel };

        assert!(!component.render(80).is_empty());
        for character in ["y", "e", "s"] {
            component.handle_input(&character.into());
        }
        component.handle_input(&"\r".into());

        let result = result.borrow();
        let result = result.as_ref().and_then(JsValue::as_object).expect("panel result");
        assert_eq!(result.get("cancelled").and_then(JsValue::as_bool), Some(false));
        assert_eq!(
            result
                .get("answers")
                .and_then(JsValue::as_object)
                .and_then(|answers| answers.get(&JsString::from("Use which test runner?")))
                .and_then(JsValue::as_string),
            Some(&JsString::from("yes"))
        );
    }

    #[test]
    fn manual_target_uses_the_last_separator_and_preserves_unicode() {
        let target = parse_manual_target(&" relay-東京:worker-🙂  ".into());
        assert_eq!(target.host, Some(JsString::from("relay-東京")));
        assert_eq!(target.session_id, "worker-🙂");

        let local = parse_manual_target(&"  local-session  ".into());
        assert_eq!(local.host, None);
        assert_eq!(local.session_id, "local-session");
    }

    #[tokio::test]
    async fn command_dispatch_routes_question_help_and_ignores_other_commands() {
        assert_eq!(handle_questions_command(&["other".into()]).await.unwrap(), None);
        assert_eq!(
            handle_questions_command(&["control".into(), "questions".into(), "--help".into()])
                .await
                .unwrap(),
            Some(0)
        );
    }
}
