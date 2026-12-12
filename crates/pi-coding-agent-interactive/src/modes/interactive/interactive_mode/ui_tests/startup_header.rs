use super::*;

struct ExpansionHeaderFixture {
    expanded: Rc<Cell<bool>>,
    expandable: bool,
}

impl ExtensionUiComponent for ExpansionHeaderFixture {
    fn render(&self, width: usize) -> Vec<JsString> {
        let text = match (self.expandable, self.expanded.get()) {
            (true, true) => "custom-expanded",
            (true, false) => "custom-collapsed",
            (false, _) => "custom",
        };
        Text::new(text, 0, 0).render(width)
    }
}

fn padded_fixture_row(text: &str) -> JsString {
    JsString::from(text) + " ".repeat(100 - text.len())
}

fn assert_registered_header_frame(mode: &InteractiveMode, text: &str) {
    assert_eq!(
        mode.header_container.borrow_mut().render(100),
        [JsString::default(), padded_fixture_row(text), JsString::default()]
    );
}

fn expected_header_row(styled: &str, visible_columns: usize) -> JsString {
    JsString::from(" ") + styled + " ".repeat(99 - visible_columns)
}

fn fixture_header_hint(key: &str, description: &str) -> String {
    format!("\x1b[38;5;0m{key}\x1b[39m\x1b[38;5;0m {description}\x1b[39m")
}

fn expected_compact_hint_row(hints: &[(&str, &str)]) -> JsString {
    let styled = hints
        .iter()
        .map(|(key, description)| fixture_header_hint(key, description))
        .collect::<Vec<_>>()
        .join("\x1b[38;5;0m · \x1b[39m");
    let columns = hints
        .iter()
        .map(|(key, description)| key.len() + 1 + description.len())
        .sum::<usize>()
        + 3 * (hints.len() - 1);
    expected_header_row(&styled, columns)
}

fn expected_compact_header_hints() -> Vec<JsString> {
    let hints = [
        ("escape", "interrupt"),
        ("ctrl+x/ctrl+d", "clear/exit"),
        ("/", "commands"),
        ("!", "bash"),
        ("ctrl+y", "more"),
    ];
    let help = "Press ctrl+y to show full startup help and loaded resources.";
    vec![
        expected_compact_hint_row(&hints),
        expected_header_row(&format!("\x1b[38;5;0m{help}\x1b[39m"), help.len()),
    ]
}

fn expected_hint_rows(pairs: impl IntoIterator<Item = (&'static str, &'static str)>) -> Vec<JsString> {
    pairs
        .into_iter()
        .filter(|(key, _)| !key.is_empty())
        .map(|(key, description)| {
            expected_header_row(
                &fixture_header_hint(key, description),
                key.len() + 1 + description.len(),
            )
        })
        .collect()
}

fn expected_expanded_header_hints() -> Vec<JsString> {
    expected_hint_rows(expanded_header_hint_pairs())
}

/// Header hint rows between the logo and the onboarding text.
fn rendered_header_hint_rows(mode: &InteractiveMode) -> Vec<JsString> {
    let rows = mode.header_container.borrow_mut().render(100);
    rows[2..rows.len() - 3].to_vec()
}

/// QA r146 EEF-1: hints for actions without a key are omitted; a multi-key hint lists only bound keys.
#[tokio::test(flavor = "current_thread")]
async fn startup_header_omits_hints_for_unbound_actions() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let (mode, _terminal, _faux, _temp) = build_mode().await;
            let unbound = [
                "app.interrupt",
                "app.clear",
                "app.suspend",
                "app.tools.expand",
                "app.model.cycleBackward",
            ];
            let bindings = unbound.iter().map(|action| ((*action).into(), Vec::new())).collect();
            KeybindingsManager::new(bindings, None).install();
            init_zero_index_theme();
            mode.build_header();
            let compact = [("ctrl+d", "clear/exit"), ("/", "commands"), ("!", "bash")];
            assert_eq!(rendered_header_hint_rows(&mode), [expected_compact_hint_row(&compact)]);

            mode.set_tools_expanded(true).unwrap();
            let omitted = ["to interrupt", "to clear", "to exit", "to suspend", "to expand tools"];
            let expanded = expanded_header_hint_pairs()
                .into_iter()
                .filter(|(_, description)| !omitted.contains(description))
                .map(|(key, description)| match description {
                    "to cycle models" => ("ctrl+p", description),
                    _ => (key, description),
                });
            assert_eq!(rendered_header_hint_rows(&mode), expected_hint_rows(expanded));
            mode.stop().unwrap();
        })
        .await;
}

/// Expanded startup hints as (key, description), with platform-specific keys.
fn expanded_header_hint_pairs() -> [(&'static str, &'static str); 20] {
    let suspend = if cfg!(target_os = "windows") { "" } else { "ctrl+z" };
    let (follow_up, dequeue) = if cfg!(target_os = "macos") {
        ("option+enter", "option+up")
    } else {
        ("alt+enter", "alt+up")
    };
    let paste_image = if cfg!(target_os = "windows") { "alt+v" } else { "ctrl+v" };
    [
        ("escape", "to interrupt"),
        ("ctrl+x", "to clear"),
        ("ctrl+x twice", "to exit"),
        ("ctrl+d", "to exit (empty)"),
        (suspend, "to suspend"),
        ("ctrl+k", "to delete to end"),
        ("shift+tab", "to cycle thinking level"),
        ("ctrl+p/shift+ctrl+p", "to cycle models"),
        ("ctrl+l", "to select model"),
        ("ctrl+y", "to expand tools"),
        ("ctrl+b", "to background tools"),
        ("ctrl+t", "to expand thinking"),
        ("ctrl+g", "for external editor"),
        ("/", "for commands"),
        ("!", "to run bash"),
        ("!!", "to run bash (no context)"),
        (follow_up, "to queue follow-up"),
        (dequeue, "to edit all queued messages"),
        (paste_image, "to paste image"),
        ("drop files", "to attach"),
    ]
}

fn expected_startup_header_frame(version: &JsString, expanded: bool) -> Vec<JsString> {
    let version = version.to_utf8_lossy();
    let logo = format!("\x1b[38;5;0mpi\x1b[39m\x1b[38;5;0m v{version}\x1b[39m");
    let mut rows = vec![JsString::default(), expected_header_row(&logo, 4 + version.len())];
    rows.extend(if expanded {
        expected_expanded_header_hints()
    } else {
        expected_compact_header_hints()
    });
    let onboarding = "Pi can explain its own features and look up its docs. Ask it how to use or extend Pi.";
    rows.extend([
        JsString::from(" ".repeat(100)),
        expected_header_row(&format!("\x1b[38;5;0m{onboarding}\x1b[39m"), onboarding.len()),
        JsString::default(),
    ]);
    rows
}

#[tokio::test(flavor = "current_thread")]
async fn startup_header_hints_respect_expansion_quiet_verbose_and_keybindings() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for (expanded, quiet, verbose) in [
                (false, false, false),
                (true, false, false),
                (false, true, false),
                (false, true, true),
            ] {
                let (initial, terminal, _faux, _temp) = build_mode().await;
                let terminal: Rc<RefCell<dyn Terminal>> = terminal;
                let mode = InteractiveMode::new(
                    initial.runtime.clone(),
                    InteractiveModeOptions {
                        verbose,
                        ..Default::default()
                    },
                    Some(terminal),
                )
                .unwrap();
                mode.settings_mut(|settings| settings.set_quiet_startup(quiet));
                mode.tool_output_expanded.set(expanded);
                KeybindingsManager::new(
                    vec![
                        ("app.clear".into(), vec!["ctrl+x".into()]),
                        ("app.tools.expand".into(), vec!["ctrl+y".into()]),
                    ],
                    None,
                )
                .install();
                init_zero_index_theme();
                mode.build_header();
                let expected = if quiet && !verbose {
                    Vec::new()
                } else {
                    expected_startup_header_frame(&mode.version, expanded || verbose)
                };
                assert_eq!(
                    mode.header_container.borrow_mut().render(100),
                    expected,
                    "expanded={expanded}, quiet={quiet}, verbose={verbose}"
                );
                mode.stop().unwrap();
            }
        })
        .await;
}

#[tokio::test(flavor = "current_thread")]
async fn ctrl_o_updates_startup_header_in_scrollback() {
    tokio::task::LocalSet::new()
        .run_until(async {
            use crate::core::{resource_loader::LoadedAgentsFiles, system_prompt::ContextFile};

            const ROWS: usize = 28;
            const COMPACT_HINT: &str = "escape interrupt";
            const FIRST_EXPANDED_HINT: &str = "escape to interrupt";
            const LAST_EXPANDED_HINT: &str = "drop files to attach";
            let loader = Arc::new(StaticResourceLoader {
                agents_files: LoadedAgentsFiles {
                    agents_files: vec![ContextFile {
                        path: "/fixture/CLAUDE.md".into(),
                        content: "# Project context".into(),
                    }],
                },
                ..StaticResourceLoader::default()
            });
            let (mode, terminal, _faux, _temp) = build_mode_with_loader(loader, Some(vec![])).await;
            terminal.borrow_mut().columns = 25;
            terminal.borrow_mut().rows = ROWS;
            let _events = start_ui(&mode).await;
            mode.show_warning("Fixture diagnostic\nrow 2\nrow 3\nrow 4\nrow 5\nrow 6\nrow 7\nrow 8");
            mode.ui.flush_pending_renders().unwrap();

            let startup = encode_node_utf8(&terminal.borrow().output());
            let rows: Vec<_> = startup.lines().collect();
            let (scrollback, viewport) = rows.split_at(rows.len().saturating_sub(ROWS));
            assert!(scrollback.iter().any(|row| row.contains(COMPACT_HINT)), "{startup}");
            assert!(viewport.iter().any(|row| row.contains("CLAUDE.md")), "{startup}");

            for (first_hint, absent_hint) in [(FIRST_EXPANDED_HINT, COMPACT_HINT), (COMPACT_HINT, FIRST_EXPANDED_HINT)]
            {
                terminal.borrow_mut().writes.clear();
                terminal.borrow_mut().send_input("\x0f");
                mode.ui.process_events();
                mode.ui.flush_pending_renders().unwrap();
                let output = encode_node_utf8(&terminal.borrow().output());
                assert!(
                    output.contains("CLAUDE.md"),
                    "context resource was not redrawn: {output:?}"
                );
                assert!(output.contains(first_hint), "missing {first_hint:?}: {output:?}");
                assert!(!output.contains(absent_hint), "{output:?}");
                assert_eq!(output.contains(LAST_EXPANDED_HINT), first_hint == FIRST_EXPANDED_HINT);
            }
            mode.stop().unwrap();
        })
        .await;
}

fn assert_header_expansion_children(mode: &InteractiveMode, expanded: bool) {
    let suffix = if expanded { "expanded" } else { "collapsed" };
    assert_eq!(
        mode.loaded_resources_container.borrow_mut().render(100),
        [padded_fixture_row(&format!("resource-{suffix}"))]
    );
    assert_eq!(
        mode.chat_container.borrow_mut().render(100),
        [
            padded_fixture_row(&format!("chat-{suffix}")),
            padded_fixture_row("plain child")
        ]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn registered_header_expands_with_resources_and_chat_and_restores_builtin() {
    tokio::task::LocalSet::new()
        .run_until(exercise_registered_header_expands_with_resources_and_chat_and_restores_builtin())
        .await;
}

async fn exercise_registered_header_expands_with_resources_and_chat_and_restores_builtin() {
    let (mode, _terminal, _faux, _temp) = build_mode().await;
    mode.build_header();
    let compact = mode.header_container.borrow_mut().render(100);
    add_expandable_resource_and_chat_children(&mode);
    mode.set_tools_expanded(true).unwrap();
    let expanded = mode.header_container.borrow_mut().render(100);
    assert_ne!(expanded, compact);
    assert_header_expansion_children(&mode, true);
    for expandable in [true, false] {
        mode.set_tools_expanded(true).unwrap();
        register_expansion_header(&mode, expandable);
        assert_registered_header_frame(&mode, if expandable { "custom-expanded" } else { "custom" });
        for flag in [true, false, true] {
            mode.set_tools_expanded(flag).unwrap();
            let expected = match (expandable, flag) {
                (true, true) => "custom-expanded",
                (true, false) => "custom-collapsed",
                (false, _) => "custom",
            };
            assert_registered_header_frame(&mode, expected);
            assert_header_expansion_children(&mode, flag);
        }
    }
    mode.set_extension_header(None).unwrap();
    assert_eq!(mode.header_container.borrow_mut().render(100), expanded);
    mode.set_tools_expanded(false).unwrap();
    assert_eq!(mode.header_container.borrow_mut().render(100), compact);
    assert_header_expansion_children(&mode, false);
    assert_eq!(
        mode.settings(pi_coding_agent_core::core::settings_manager::SettingsManager::get_output_pad),
        1
    );
    mode.stop().unwrap();
}

fn add_expandable_resource_and_chat_children(mode: &InteractiveMode) {
    mode.loaded_resources_container
        .borrow_mut()
        .add_child(component(ExpandableText::new(
            || "resource-collapsed".into(),
            || "resource-expanded".into(),
            false,
            0,
            0,
        )));
    mode.chat_container
        .borrow_mut()
        .add_child(component(ExpandableText::new(
            || "chat-collapsed".into(),
            || "chat-expanded".into(),
            false,
            0,
            0,
        )));
    mode.chat_container
        .borrow_mut()
        .add_child(component(Text::new("plain child", 0, 0)));
}

/// Registers an extension header that follows tool expansion only when `expandable`.
fn register_expansion_header(mode: &InteractiveMode, expandable: bool) {
    mode.set_extension_header(Some(Arc::new(move |_| {
        let expanded = Rc::new(Cell::new(false));
        let set_expanded: Option<HeaderExpansionHandler> = expandable.then(|| {
            let expanded = expanded.clone();
            let handler: HeaderExpansionHandler = Rc::new(move |value| {
                expanded.set(value);
                Ok(())
            });
            handler
        });
        Ok(crate::core::extensions::types::ExtensionUiHeader {
            component: Box::new(ExpansionHeaderFixture { expanded, expandable }),
            set_expanded,
        })
    })))
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn escape_during_a_tool_batch_keeps_the_result_of_a_finished_sibling() {
    use pi_ai::providers::faux::{FauxContent, faux_tool_call};
    use pi_js_compat::js_json::JsObject;

    tokio::task::LocalSet::new()
        .run_until(async {
            let settings = SettingsManager::in_memory(
                serde_json::from_value(serde_json::json!({
                    "approvalPreset": "auto-approve",
                    "approvalPolicy": "auto-approve"
                }))
                .unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, terminal, faux, temp) =
                build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            std::fs::write(temp.path().join("b.txt"), "beta\n").unwrap();
            let mut events = start(&mode).await;
            let call = |name: &str, key: &str, value: &str, id: &str| {
                faux_tool_call(
                    name,
                    JsObject::from_iter([(key.into(), JsValue::String(value.into()))]),
                    Some(id.to_owned()),
                )
            };
            let mut batch = faux_assistant_message(
                FauxContent::Blocks(vec![
                    call("bash", "command", "sleep 30", "slow-bash"),
                    call("read", "path", "b.txt", "fast-read"),
                ]),
                Default::default(),
            );
            batch.stop_reason = pi_ai::types::StopReason::ToolUse;
            faux.set_responses(vec![batch.into(), completed_fixture_response("unreached")]);
            let session = mode.session();
            let prompt =
                tokio::task::spawn_local(async move { session.prompt("run both", PromptOptions::default()).await });

            let read_finished = async {
                loop {
                    while let Ok(event) = events.try_recv() {
                        mode.handle_session_event(event);
                    }
                    let bash_running_read_done = {
                        let pending = mode.pending_tools.borrow();
                        pending.contains_key(&JsString::from("slow-bash"))
                            && !pending.contains_key(&JsString::from("fast-read"))
                    };
                    if bash_running_read_done {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(10), read_finished)
                .await
                .expect("read finishes while bash runs");

            terminal.borrow_mut().send_input("\x1b");
            mode.ui.process_events();
            tokio::time::timeout(Duration::from_secs(10), prompt)
                .await
                .expect("aborted batch finishes")
                .unwrap()
                .unwrap();
            while let Ok(event) = events.try_recv() {
                mode.handle_session_event(event);
            }
            terminal.borrow_mut().send_input("\x0f");
            mode.ui.process_events();

            // The finished read keeps its output; only the aborted bash and the
            // aborted follow-up assistant message report the abort.
            let chat = encode_node_utf8(&chat_text(&mode));
            assert!(chat.contains("beta"), "{chat}");
            assert!(chat.contains("Agent run aborted"), "{chat}");
            assert_eq!(chat.matches("Operation aborted").count(), 1, "{chat}");
            mode.stop().unwrap();
        })
        .await;
}

const RESTORED_RERUN_COMMAND: &str = "echo rerun-$((40+2))";

/// Writes a session whose last assistant message has a bash call without a result.
fn write_unanswered_tool_call_session(mode: &InteractiveMode) -> JsString {
    use pi_ai::providers::faux::{FauxContent, faux_tool_call};
    use pi_js_compat::js_json::JsObject;

    let session_dir = mode.session().session_manager().get_session_dir().clone();
    let mut target = SessionManager::create(&mode.cwd(), Some(&session_dir), None).unwrap();
    target
        .append_message(AgentMessage::User(pi_ai::types::UserMessage {
            role: pi_ai::types::UserRole::Tag,
            content: pi_ai::types::UserContent::Text("run the command".into()),
            input_source: None,
            provider_native: None,
            timestamp: 1.0,
        }))
        .unwrap();
    let args = JsObject::from_iter([("command".into(), JsValue::String(RESTORED_RERUN_COMMAND.into()))]);
    let mut batch = faux_assistant_message(
        FauxContent::Blocks(vec![faux_tool_call("bash", args, Some("restored-call".to_owned()))]),
        Default::default(),
    );
    batch.stop_reason = pi_ai::types::StopReason::ToolUse;
    target.append_message(AgentMessage::Assistant(Box::new(batch))).unwrap();
    target.persist_for_recovery().unwrap();
    target.get_session_file().unwrap().clone()
}

#[tokio::test(flavor = "current_thread")]
async fn continuing_a_restored_tool_call_shows_one_card_with_its_result() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let settings = SettingsManager::in_memory(
                serde_json::from_value(
                    serde_json::json!({"approvalPreset": "auto-approve", "approvalPolicy": "auto-approve"}),
                )
                .unwrap(),
                SettingsManagerCreateOptions::default(),
            );
            let (mode, terminal, faux, _temp) =
                build_mode_with_settings(StaticResourceLoader::new(), None, settings).await;
            let mut events = start(&mode).await;
            let target = write_unanswered_tool_call_session(&mode);
            faux.set_responses(vec![completed_fixture_response("after rerun")]);
            let switched = mode.runtime.switch_session(&target, Default::default()).await.unwrap();
            assert!(!switched.cancelled);
            mode.start_resumed_run_at_startup().await;
            pump(&mode, &mut events, &terminal, |_| {
                !mode.session().is_streaming() && chat_text(&mode).contains("after rerun")
            })
            .await;

            // The rerun updates the restored card instead of adding a second card for the call id.
            let chat = encode_node_utf8(&chat_text(&mode));
            assert_eq!(chat.matches(RESTORED_RERUN_COMMAND).count(), 1, "{chat}");
            assert!(chat.contains("rerun-42"), "{chat}");
            mode.stop().unwrap();
        })
        .await;
}
