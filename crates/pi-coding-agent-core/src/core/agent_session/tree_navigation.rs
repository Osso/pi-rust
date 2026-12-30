use super::*;

const TREE_NAVIGATION_WHILE_COMPACTING: &str =
    "Wait for the current compaction or tree navigation to finish before navigating the session tree.";
const TREE_NAVIGATION_WHILE_STREAMING: &str =
    "Wait for the current response to finish before navigating the session tree.";

/// Branch summary chosen for a tree navigation.
struct ResolvedTreeSummary {
    text: Option<JsString>,
    details: Option<JsValue>,
    from_extension: bool,
}

impl ResolvedTreeSummary {
    fn from_extension(summary: Option<crate::core::extensions::types::SessionTreeSummary>) -> Self {
        match summary {
            Some(summary) => Self {
                text: Some(summary.summary),
                details: summary.details,
                from_extension: true,
            },
            None => Self {
                text: None,
                details: None,
                from_extension: false,
            },
        }
    }
}

impl AgentSession {
    /// Navigates to a different node in the session tree.
    pub async fn navigate_tree(
        &self,
        target_id: &JsString,
        options: NavigateTreeOptions,
    ) -> Result<NavigateTreeResult, AgentSessionError> {
        if self.is_compacting() {
            return Err(error(TREE_NAVIGATION_WHILE_COMPACTING));
        }
        let turn_start_guard = self.inner.turn_start_lock.lock().await;
        if self.is_streaming() {
            return Err(error(TREE_NAVIGATION_WHILE_STREAMING));
        }
        let Some((mut preparation, target_entry)) = self.prepare_tree_navigation(target_id, options)? else {
            return Ok(NavigateTreeResult {
                editor_text: None,
                cancelled: false,
                aborted: None,
                summary_entry: None,
            });
        };

        let abort = self.install_branch_summary_abort();
        let runner = self.extension_runner();
        let extension_summary = match self.apply_tree_preparation(&runner, &mut preparation, &abort).await {
            Ok(summary) => summary,
            Err(aborted) => return Ok(self.cancel_tree_navigation(aborted)),
        };
        let Some(summary) = self
            .resolve_tree_summary(&preparation, extension_summary, &abort)
            .await?
        else {
            return Ok(self.cancel_tree_navigation(Some(true)));
        };
        self.commit_tree_navigation(
            turn_start_guard,
            &runner,
            &target_entry,
            target_id,
            preparation,
            summary,
        )
        .await
    }

    /// Moves the leaf, releases the turn-start lock, and notifies `session_tree` handlers.
    async fn commit_tree_navigation(
        &self,
        turn_start_guard: tokio::sync::MutexGuard<'_, ()>,
        runner: &ExtensionRunner,
        target_entry: &SessionEntry,
        target_id: &JsString,
        preparation: crate::core::extensions::types::TreePreparation,
        summary: ResolvedTreeSummary,
    ) -> Result<NavigateTreeResult, AgentSessionError> {
        let from_extension = summary.from_extension;
        let unanswered_notice = self.find_unanswered_notice(preparation.old_leaf_id.as_ref());
        let (editor_text, summary_entry, had_summary) = self.apply_tree_navigation(
            target_entry,
            target_id,
            summary.text,
            summary.details,
            from_extension,
            preparation.label,
        )?;
        // The new leaf is installed: session_tree handlers may prompt or navigate again.
        *lock(&self.inner.branch_summary_abort_controller) = None;
        drop(turn_start_guard);
        self.emit_session_tree_event(
            runner,
            preparation.old_leaf_id,
            summary_entry.as_ref(),
            had_summary,
            from_extension,
        )
        .await;
        if let Some((notice_id, notice)) = unanswered_notice {
            self.redeliver_notice(&notice_id, notice);
        }
        Ok(NavigateTreeResult {
            editor_text,
            cancelled: false,
            aborted: None,
            summary_entry,
        })
    }

    fn install_branch_summary_abort(&self) -> AbortSignal {
        let controller_abort = AbortController::new();
        let abort = controller_abort.signal();
        *lock(&self.inner.branch_summary_abort_controller) = Some(controller_abort);
        abort
    }

    /// Generates the requested branch summary or adopts the extension summary; `None` means aborted.
    async fn resolve_tree_summary(
        &self,
        preparation: &crate::core::extensions::types::TreePreparation,
        extension_summary: Option<crate::core::extensions::types::SessionTreeSummary>,
        abort: &AbortSignal,
    ) -> Result<Option<ResolvedTreeSummary>, AgentSessionError> {
        let wants_generated_summary = preparation.user_wants_summary
            && !preparation.entries_to_summarize.is_empty()
            && extension_summary.is_none();
        if !wants_generated_summary {
            return Ok(Some(ResolvedTreeSummary::from_extension(extension_summary)));
        }
        let result = self.generate_tree_summary(preparation, abort).await?;
        if result.aborted == Some(true) {
            return Ok(None);
        }
        if let Some(summary_error) = result.error {
            *lock(&self.inner.branch_summary_abort_controller) = None;
            return Err(error(summary_error));
        }
        Ok(Some(ResolvedTreeSummary {
            text: result.summary,
            details: Some(pi_js_compat::js_json!({
                "readFiles": result.read_files.unwrap_or_default(),
                "modifiedFiles": result.modified_files.unwrap_or_default(),
            })),
            from_extension: false,
        }))
    }

    pub(super) fn prepare_tree_navigation(
        &self,
        target_id: &JsString,
        options: NavigateTreeOptions,
    ) -> Result<Option<(crate::core::extensions::types::TreePreparation, SessionEntry)>, AgentSessionError> {
        let user_wants_summary = options.summarize.unwrap_or(false);
        let (old_leaf_id, target_entry, collected) = {
            let manager = lock(&self.inner.session_manager);
            let old_leaf_id = manager.get_leaf_id().cloned();
            if old_leaf_id.as_ref() == Some(target_id) {
                return Ok(None);
            }
            let target_entry = manager
                .get_entry(target_id)
                .cloned()
                .ok_or_else(|| error(pi_js_compat::js_format!("Entry {} not found", target_id)))?;
            let collected = crate::core::compaction::branch_summarization::collect_entries_for_branch_summary(
                &manager,
                old_leaf_id.as_ref(),
                target_id,
            );
            (old_leaf_id, target_entry, collected)
        };
        let preparation = crate::core::extensions::types::TreePreparation {
            target_id: target_id.to_owned(),
            old_leaf_id,
            common_ancestor_id: collected.common_ancestor_id,
            entries_to_summarize: collected.entries,
            user_wants_summary,
            custom_instructions: options.custom_instructions,
            replace_instructions: options.replace_instructions,
            label: options.label,
        };
        Ok(Some((preparation, target_entry)))
    }

    pub(super) fn cancel_tree_navigation(&self, aborted: Option<bool>) -> NavigateTreeResult {
        *lock(&self.inner.branch_summary_abort_controller) = None;
        NavigateTreeResult {
            editor_text: None,
            cancelled: true,
            aborted,
            summary_entry: None,
        }
    }

    pub(super) async fn emit_session_tree_event(
        &self,
        runner: &ExtensionRunner,
        old_leaf_id: Option<JsString>,
        summary_entry: Option<&SessionEntry>,
        had_summary: bool,
        from_extension: bool,
    ) {
        let mut event = crate::core::extensions::types::ExtensionEvent::SessionTree(
            crate::core::extensions::types::SessionTreeEvent {
                new_leaf_id: lock(&self.inner.session_manager).get_leaf_id().cloned(),
                old_leaf_id,
                summary_entry: summary_entry.cloned().and_then(|entry| match entry.known().as_deref() {
                    Some(crate::core::session_manager::KnownSessionEntry::BranchSummary(summary)) => {
                        Some(summary.clone())
                    }
                    _ => None,
                }),
                from_extension: had_summary.then_some(from_extension),
            },
        );
        runner.emit(&mut event).await;
    }

    pub(super) async fn apply_tree_preparation(
        &self,
        runner: &ExtensionRunner,
        preparation: &mut crate::core::extensions::types::TreePreparation,
        abort: &AbortSignal,
    ) -> Result<Option<crate::core::extensions::types::SessionTreeSummary>, Option<bool>> {
        if !runner.has_handlers("session_before_tree") {
            return Ok(None);
        }
        let mut event = crate::core::extensions::types::ExtensionEvent::SessionBeforeTree(
            crate::core::extensions::types::SessionBeforeTreeEvent {
                preparation: preparation.clone(),
                signal: Some(abort.clone()),
            },
        );
        let result = match runner.emit(&mut event).await {
            crate::core::extensions::runner::EmitResult::SessionBeforeTree(result) => Some(result),
            _ => None,
        };
        if result.as_ref().is_some_and(|result| result.cancel == Some(true)) {
            return Err(None);
        }
        // A cancel during a side-effect-only hook (no result) still aborts navigation.
        if abort.aborted() {
            return Err(Some(true));
        }
        let Some(result) = result else {
            return Ok(None);
        };
        preparation.custom_instructions = result
            .custom_instructions
            .or_else(|| preparation.custom_instructions.take());
        preparation.replace_instructions = result.replace_instructions.or(preparation.replace_instructions);
        preparation.label = result.label.or_else(|| preparation.label.take());
        Ok(result.summary.filter(|_| preparation.user_wants_summary))
    }

    pub(super) async fn generate_tree_summary(
        &self,
        preparation: &crate::core::extensions::types::TreePreparation,
        abort: &AbortSignal,
    ) -> Result<crate::core::compaction::branch_summarization::BranchSummaryResult, AgentSessionError> {
        let model = self.inner.agent.model();
        let auth = self.get_required_request_auth(&model).await.inspect_err(|_| {
            *lock(&self.inner.branch_summary_abort_controller) = None;
        })?;
        let reserve_tokens = lock(&self.inner.settings_manager)
            .get_branch_summary_settings()
            .reserve_tokens;
        let stream_fn = self.inner.agent.stream_fn();
        crate::core::compaction::branch_summarization::generate_branch_summary(
            &preparation.entries_to_summarize,
            &crate::core::compaction::branch_summarization::GenerateBranchSummaryOptions {
                model: &auth.model,
                api_key: auth.api_key.clone(),
                headers: auth.headers.clone(),
                env: auth.env.clone(),
                session_id: Some(self.session_id()),
                signal: Some(abort.clone()),
                custom_instructions: preparation.custom_instructions.as_ref(),
                replace_instructions: preparation.replace_instructions.unwrap_or(false),
                reserve_tokens: Some(reserve_tokens),
                stream_fn: Some(&stream_fn),
            },
        )
        .await
        .map_err(|failure| {
            *lock(&self.inner.branch_summary_abort_controller) = None;
            error(failure.message().clone())
        })
    }

    pub(super) fn apply_tree_navigation(
        &self,
        target_entry: &SessionEntry,
        target_id: &JsString,
        summary_text: Option<JsString>,
        summary_details: Option<JsValue>,
        from_extension: bool,
        label: Option<JsString>,
    ) -> Result<(Option<JsString>, Option<SessionEntry>, bool), AgentSessionError> {
        let (new_leaf_id, editor_text) = tree_navigation_destination(target_entry, target_id);
        let summary_text = summary_text.filter(|text| !text.is_empty());
        let label = label.filter(|label| !label.is_empty());
        let had_summary = summary_text.is_some();
        let summary_entry = {
            let mut manager = lock(&self.inner.session_manager);
            let (label_target, summary_entry) = if let Some(text) = summary_text {
                let summary_id =
                    manager.branch_with_summary(new_leaf_id.as_ref(), &text, summary_details, Some(from_extension))?;
                let entry = manager.get_entry(&summary_id).cloned();
                (summary_id, entry)
            } else {
                if let Some(new_leaf_id) = &new_leaf_id {
                    manager.branch(new_leaf_id)?;
                } else {
                    manager.reset_leaf();
                }
                (target_id.to_owned(), None)
            };
            if let Some(label) = &label {
                manager.append_label_change(&label_target, Some(label))?;
            }
            summary_entry
        };
        let (session_context, identities) = lock(&self.inner.session_manager).build_session_context_with_identities();
        self.inner
            .agent
            .set_messages_with_identities(session_context.messages, identities)?;
        if !self.context_names_cwd() {
            self.refresh_system_prompt_basis()?;
        }
        self.schedule_idle_compaction();
        Ok((editor_text, summary_entry, had_summary))
    }

    /// Whether the system prompt or a relocation note in the context gives the session's cwd and
    /// its project instructions. A branch from before a relocation has no such note.
    fn context_names_cwd(&self) -> bool {
        let cwd = &self.inner.cwd;
        if self.system_prompt_options().is_none_or(|options| options.cwd == *cwd) {
            return true;
        }
        self.inner.agent.messages().iter().any(|message| {
            let AgentMessage::Custom(note) = message else {
                return false;
            };
            note.get("customType").and_then(JsValue::as_string) == Some(&"cwd_changed".into())
                && note
                    .get("details")
                    .and_then(|details| details.get("cwd"))
                    .and_then(JsValue::as_string)
                    == Some(cwd)
        })
    }
}

fn tree_navigation_destination(
    target_entry: &SessionEntry,
    target_id: &JsString,
) -> (Option<JsString>, Option<JsString>) {
    match target_entry.known().as_deref() {
        Some(crate::core::session_manager::KnownSessionEntry::Message(message)) if message.message.role() == "user" => {
            let text = match message.message.as_ref() {
                AgentMessage::User(user) => user_message_text(&user.content),
                _ => JsString::default(),
            };
            (message.parent_id.clone(), Some(text))
        }
        Some(crate::core::session_manager::KnownSessionEntry::CustomMessage(message)) => {
            let text = match &message.content {
                CustomMessageContent::Text(text) => text.clone(),
                CustomMessageContent::Blocks(blocks) => JsString::join(
                    blocks.iter().filter_map(|block| match block {
                        TextOrImageContent::Text(text) => Some(&text.text),
                        TextOrImageContent::Image(_) => None,
                    }),
                    "",
                ),
            };
            (message.parent_id.clone(), Some(text))
        }
        _ => (Some(target_id.to_owned()), None),
    }
}
