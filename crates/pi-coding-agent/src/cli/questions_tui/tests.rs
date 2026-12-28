use super::describe::is_unanswered;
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

    let QuestionEntry::Agent(answered) = read_question_entry(&center, &js_format!("a{}", request_id)).unwrap() else {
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
        images: Vec::new(),
        answered_by: None,
        revised_at: None,
    })
}

#[test]
fn user_question_detail_blanks_control_characters() {
    let detail = describe_user_question(&UserQuestionEntry {
        ref_id: "u1".into(),
        id: 1,
        created_at: "2026-11-26T10:00:00.000Z".to_owned(),
        session: SessionAddress {
            session_id: "worker".into(),
            host: None,
        },
        question: "Why\u{1b}]2;X\u{7}?\nsecond".into(),
        parent_id: None,
        state: UserQuestionStatus::Answered,
        answer: Some("Lock\u{9b}31mfile".into()),
        answered_at: None,
    });
    assert!(detail.contains("Question  Why ]2;X ?\nsecond"), "{detail:?}");
    assert!(detail.contains("Answer    Lock 31mfile"), "{detail:?}");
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
            image: None,
        }],
        ExtensionUiFactoryContext {
            tui: ExtensionUiTui::new(Arc::new(QuestionPanelBackend {
                sender,
                clipboard_reader: || Err("No image in clipboard".into()),
            })),
            theme: ExtensionUiTheme::Active,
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
fn question_panel_adapter_pastes_screenshot_in_free_text() {
    use crate::core::tools::ask_questions::Question;
    use pi_ai::types::ImageContent;
    use pi_js_compat::js_json as json;
    crate::modes::interactive::theme::init_theme(None, false).unwrap();
    let (sender, _receiver) = channel();
    let result = Rc::new(RefCell::new(None));
    let result_callback = result.clone();
    let panel = QuestionPanel::new(
        vec![Question {
            question: "What do you see?".into(),
            header: None,
            options: None,
            multi_select: None,
            image: None,
        }],
        ExtensionUiFactoryContext {
            tui: ExtensionUiTui::new(Arc::new(QuestionPanelBackend {
                sender,
                clipboard_reader: || Ok(ImageContent::new("aW1hZ2U=", "image/png")),
            })),
            theme: ExtensionUiTheme::Active,
            keybindings: KeybindingsManager::new(Default::default(), None),
        },
        ExtensionUiDone::new(Rc::new(move |value| *result_callback.borrow_mut() = value)),
    );
    let mut component = QuestionPanelComponent { panel };
    component.handle_input(&"\x16".into());
    assert!(JsString::join(component.render(80), "\n").contains("[image 1]"));
    component.handle_input(&"\r".into());
    let result = result.borrow();
    assert_eq!(
        result.as_ref().unwrap()["answers"],
        json!({"What do you see?":"[image 1]"})
    );
    assert_eq!(
        result.as_ref().unwrap()["images"],
        json!([{"question":"What do you see?","data":"aW1hZ2U=","mimeType":"image/png"}])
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
