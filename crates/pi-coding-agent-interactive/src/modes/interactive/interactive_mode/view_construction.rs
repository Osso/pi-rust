use super::*;

impl InteractiveViewParts {
    pub(super) fn new(
        session: &AgentSession,
        ui: &Rc<InteractiveTuiHandle>,
        agent_dir: &JsString,
        control_db_path: Option<&JsString>,
        editor_padding_x: usize,
        autocomplete_max_visible: usize,
    ) -> Result<Self, CallbackError> {
        let header_container = SharedContainer::create().0;
        let loaded_resources_container = SharedContainer::create().0;
        use crate::modes::interactive::components::render_region_container::RenderRegionContainer;
        let chat_ui = Rc::clone(ui);
        let chat_container = Rc::new(RefCell::new(RenderRegionContainer::new(Rc::new(move |child| {
            chat_ui
                .create_render_region(child)
                .expect("interactive renderer supports chat regions")
        }))));
        let transcript_tail_container = SharedContainer::create().0;
        let pending_messages_container = SharedContainer::create().0;
        let status_container = SharedContainer::create().0;
        let widget_container_above = SharedContainer::create().0;
        let widget_container_below = SharedContainer::create().0;
        let editor_container = SharedContainer::create().0;
        let footer_container = SharedContainer::create().0;

        let keybindings = KeybindingsManager::create(Some(agent_dir)).map_err(CallbackError::from)?;
        keybindings.clone().install();

        let default_editor = create_default_editor(
            session,
            ui,
            agent_dir,
            control_db_path,
            editor_padding_x,
            autocomplete_max_visible,
            &keybindings,
        )?;
        let editor: Rc<RefCell<dyn EditorComponent>> = default_editor.clone();
        let editor_handle: ComponentRef = component(AnyEditorHandle(Rc::clone(&editor)));

        let footer_data_provider = Arc::new(FooterDataProvider::new(session.cwd()));
        let footer = Rc::new(RefCell::new(FooterComponent::new(
            Arc::new(session.clone()),
            Arc::clone(&footer_data_provider),
        )));
        footer
            .borrow_mut()
            .set_auto_compact_enabled(session.auto_compaction_enabled());
        Ok(Self {
            header_container,
            loaded_resources_container,
            chat_container,
            transcript_tail_container,
            pending_messages_container,
            status_container,
            widget_container_above,
            widget_container_below,
            editor_container,
            footer_container,
            root_compositor: RefCell::new(None),
            transcript_tail_region: RefCell::new(None),
            status_render_region: RefCell::new(None),
            editor: RefCell::new(editor),
            default_editor,
            editor_handle: RefCell::new(editor_handle),
            footer,
            footer_data_provider,
            branch_change_subscription: RefCell::new(None),
            keybindings,
        })
    }
}
fn create_default_editor(
    session: &AgentSession,
    ui: &Rc<InteractiveTuiHandle>,
    agent_dir: &JsString,
    control_db_path: Option<&JsString>,
    editor_padding_x: usize,
    autocomplete_max_visible: usize,
    keybindings: &KeybindingsManager,
) -> Result<Rc<RefCell<CustomEditor>>, CallbackError> {
    let prompt_templates = session.prompt_templates();
    let default_editor = Rc::new(RefCell::new(
        CustomEditor::new(
            Rc::new(InteractiveTuiHost(Rc::clone(ui))),
            crate::modes::interactive::theme::get_editor_theme(),
            keybindings.clone(),
            CustomEditorOptions {
                editor: EditorOptions {
                    padding_x: Some(editor_padding_x),
                    autocomplete_max_visible: Some(autocomplete_max_visible),
                },
                legacy_prompt_history_path: Some(node_join(agent_dir, "prompt-history.json")),
                prompt_history_control_db_path: control_db_path.cloned(),
                prompt_history_filter: Some(Rc::new(move |text| !is_skill_invocation(text, &prompt_templates))),
            },
        )
        .map_err(CallbackError::from)?,
    ));
    Ok(default_editor)
}

impl ModeInteractionState {
    pub(super) fn new(hide_thinking_block: bool, output_pad: usize) -> Self {
        Self {
            hide_thinking_block: Cell::new(hide_thinking_block),
            output_pad: Cell::new(output_pad),
            hidden_thinking_label: RefCell::new("Thinking...".into()),
            streaming_component: RefCell::new(None),
            streaming_message: RefCell::new(None),
            duplicate_turn_assistant_messages: RefCell::new(Vec::new()),
            executing_tool_names: RefCell::new(IndexMap::new()),
            executing_tool_started_at: RefCell::new(IndexMap::new()),
            completed_tool_timings: RefCell::new(IndexMap::new()),
            extension_widgets_above: RefCell::new(IndexMap::new()),
            extension_widgets_below: RefCell::new(IndexMap::new()),
            extension_overlays: RefCell::new(Vec::new()),
            restore_extension_editor_slot: RefCell::new(None),
            last_status_spacer: RefCell::new(None),
            last_status_text: RefCell::new(None),
            last_sigint_time: Cell::new(0.0),
            last_escape_time: Cell::new(0.0),
            working_message: RefCell::new(None),
            current_working_default_message: RefCell::new("Thinking...".into()),
            working_loader_view: RefCell::new(None),
            retry_loader: RefCell::new(None),
            retry_countdown: RefCell::new(None),
            retry_escape_handler: RefCell::new(None),
            auto_compaction_escape_handler: RefCell::new(None),
            auto_compaction_loader: RefCell::new(None),
            auto_compaction_source_hint: RefCell::new(None),
            thinking_started_at: Cell::new(None),
            completed_thinking_ms: Cell::new(None),
            thinking_timer_next: Cell::new(None),
            tool_waiting_timer_next: Cell::new(None),
            child_activity_timer_next: Cell::new(None),
            working_visible: Cell::new(true),
            working_indicator_options: RefCell::new(None),
            prompt_activity_sources: RefCell::new(std::collections::BTreeSet::new()),
            response_complete_notification: RefCell::new(None),
        }
    }
}
/// `MarkdownTheme` wrapper applying the configured code-block indent.
pub(super) struct SettingsMarkdownTheme {
    pub(super) inner: Rc<dyn pi_tui::components::markdown::MarkdownTheme>,
    pub(super) code_block_indent: JsString,
}

impl pi_tui::components::markdown::MarkdownTheme for SettingsMarkdownTheme {
    fn heading(&self, text: &JsString) -> JsString {
        self.inner.heading(text)
    }
    fn link(&self, text: &JsString) -> JsString {
        self.inner.link(text)
    }
    fn link_url(&self, text: &JsString) -> JsString {
        self.inner.link_url(text)
    }
    fn code(&self, text: &JsString) -> JsString {
        self.inner.code(text)
    }
    fn code_block(&self, text: &JsString) -> JsString {
        self.inner.code_block(text)
    }
    fn code_block_border(&self, text: &JsString) -> JsString {
        self.inner.code_block_border(text)
    }
    fn quote(&self, text: &JsString) -> JsString {
        self.inner.quote(text)
    }
    fn quote_border(&self, text: &JsString) -> JsString {
        self.inner.quote_border(text)
    }
    fn hr(&self, text: &JsString) -> JsString {
        self.inner.hr(text)
    }
    fn list_bullet(&self, text: &JsString) -> JsString {
        self.inner.list_bullet(text)
    }
    fn bold(&self, text: &JsString) -> JsString {
        self.inner.bold(text)
    }
    fn italic(&self, text: &JsString) -> JsString {
        self.inner.italic(text)
    }
    fn strikethrough(&self, text: &JsString) -> JsString {
        self.inner.strikethrough(text)
    }
    fn underline(&self, text: &JsString) -> JsString {
        self.inner.underline(text)
    }
    fn highlight_code(&self, code: &JsString, lang: Option<&JsString>) -> Option<Vec<JsString>> {
        self.inner.highlight_code(code, lang)
    }
    fn code_block_indent(&self) -> JsString {
        self.code_block_indent.clone()
    }
}
