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
    ExtensionUiComponent, ExtensionUiDone, ExtensionUiFactoryContext, ExtensionUiTheme, ExtensionUiTui,
    ExtensionUiTuiBackend,
};
use crate::core::keybindings::KeybindingsManager;
use crate::core::session_control_db::{UserQuestionStatus, get_control_db_path};
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};
use crate::core::tools::ask_questions_panel::QuestionPanel;
use crate::modes::interactive::components::extension_input::{ExtensionInputComponent, ExtensionInputOptions};
use crate::modes::interactive::components::extension_selector::{ExtensionSelectorComponent, ExtensionSelectorOptions};
use crate::questions::question_center::{
    AgentQuestionEntry, AgentQuestionState, AnswerOutcome, AskTarget, QuestionCenter, QuestionEntry, SessionAddress,
    UserQuestionEntry, answer_agent_question, ask_agent, list_ask_targets, list_question_entries, list_session_names,
    lookup_question_session_names, open_question_center, panel_questions, session_name_key,
};

mod describe;
mod panel;
mod remote_names;

use describe::{
    answer_outcome, describe_address, describe_agent_question, describe_user_question, filter_visible_entries,
    merge_session_names, parse_manual_target,
};
use panel::{QuestionPanelBackend, QuestionPanelComponent};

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

const QUESTIONS_USAGE: &str = "Usage: pi questions

Opens the stored questions in the terminal: answer, revise and ask. Needs an interactive terminal.
For scripts and agents: pi control questions --help
";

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
    if matches!(args.get(1).map(String::as_str), Some("--help" | "-h")) {
        crate::main_runner::write_stdout(QUESTIONS_USAGE);
        return Ok(Some(0));
    }
    if let Some(unknown) = args.get(1) {
        crate::main_runner::write_stderr(format!(
            "Unknown argument for pi questions: {unknown}\n{QUESTIONS_USAGE}"
        ));
        return Ok(Some(1));
    }
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        crate::main_runner::write_stderr(
            "pi questions requires an interactive terminal; use pi control questions list\n",
        );
        return Ok(Some(1));
    }
    run_question_center_tui().await.map(Some)
}

async fn run_question_center_tui() -> Result<i32, CallbackError> {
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
    Ok(0)
}

/// List callback that sends one fixed event; a closed receiver means the app already quit.
fn send_event_callback(sender: &Sender<QuestionsEvent>, make_event: fn() -> QuestionsEvent) -> Rc<dyn Fn()> {
    let sender = sender.clone();
    Rc::new(move || {
        let _ = sender.send(make_event());
    })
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
            on_cancel: send_event_callback(&sender, || QuestionsEvent::Cancel),
            on_toggle_all: send_event_callback(&sender, || QuestionsEvent::ToggleAll),
            on_refresh: send_event_callback(&sender, || QuestionsEvent::Refresh),
            on_new_question: send_event_callback(&sender, || QuestionsEvent::NewQuestion),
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

    fn show_selector(&mut self, title: &JsString, options: Vec<JsString>, view: ViewState) {
        let sender = self.event_sender.clone();
        let selector = ExtensionSelectorComponent::new(
            title,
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

    fn show_input(&mut self, title: &JsString, view: ViewState) {
        let sender = self.event_sender.clone();
        let input = ExtensionInputComponent::new(
            title,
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
        self.show_selector(&describe_agent_question(&entry), options, ViewState::AgentDetail(entry));
    }

    fn show_user_question(&mut self, entry: UserQuestionEntry) {
        self.show_selector(
            &describe_user_question(&entry),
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
                clipboard_reader: crate::utils::clipboard_image::read_processed_clipboard_image,
            })),
            theme: ExtensionUiTheme::Active,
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
            &"Ask which session?".into(),
            options,
            ViewState::TargetSelector(targets_by_label),
        );
    }

    fn handle_selected(&mut self, option: &JsString) {
        match self.view.clone() {
            ViewState::AgentDetail(entry) if option != BACK => self.show_answer_panel(entry),
            ViewState::UserDetail(entry) if option == ASK_FOLLOW_UP => self.show_input(
                &js_format!("Follow-up to {}", entry.ref_id),
                ViewState::FollowUpInput(entry),
            ),
            ViewState::TargetSelector(_) if option == MANUAL_TARGET => self.show_input(
                &"Session (host:session-id, or session-id on this host)".into(),
                ViewState::ManualTargetInput,
            ),
            ViewState::TargetSelector(targets) => {
                let Some(target) = targets.get(option) else {
                    self.show_list(false);
                    return;
                };
                self.show_input(
                    &js_format!("Question for {}", describe_address(&target.session)),
                    ViewState::AskInput(target.session.clone()),
                );
            }
            _ => self.show_list(false),
        }
    }

    fn handle_input(&mut self, question: &JsString) {
        match self.view.clone() {
            ViewState::ManualTargetInput => {
                let target = parse_manual_target(question);
                self.show_input(
                    &js_format!("Question for {}", describe_address(&target)),
                    ViewState::AskInput(target),
                );
            }
            ViewState::AskInput(target) => {
                let result = ask_agent(&self.center, &target, question, None)
                    .map(|entry| js_format!("asked {}", entry.ref_id))
                    .map_err(|error| js_format!("Error: {}", error.message()));
                self.set_action_result(result);
            }
            ViewState::FollowUpInput(parent) => {
                let result = ask_agent(&self.center, &parent.session, question, Some(&parent))
                    .map(|entry| js_format!("asked {}", entry.ref_id))
                    .map_err(|error| js_format!("Error: {}", error.message()));
                self.set_action_result(result);
            }
            _ => self.show_list(false),
        }
    }

    fn handle_panel_result(&mut self, result: Option<&JsValue>) {
        let ViewState::AnswerPanel(entry) = self.view.clone() else {
            self.show_list(false);
            return;
        };
        let Some(result) = result.and_then(JsValue::as_object) else {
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
        let images = result.get("images").map(pi_js_compat::js_json::from_value).transpose();
        let images: Vec<crate::core::session_control_db::QuestionAnswerImage> = match images {
            Ok(images) => images.unwrap_or_default(),
            Err(error) => {
                self.set_action_result(Err(js_format!("Error: {}", error.to_string())));
                return;
            }
        };
        let result = answer_agent_question(&self.center, &entry, &answers, &images)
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
            QuestionsEvent::Selected(option) => self.handle_selected(&option),
            QuestionsEvent::InputSubmit(value) => self.handle_input(&value),
            QuestionsEvent::PanelResult(result) => self.handle_panel_result(result.as_ref()),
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
}

#[cfg(test)]
mod tests;
