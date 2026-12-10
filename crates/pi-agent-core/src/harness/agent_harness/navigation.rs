use super::super::compaction::{self, CompactOptions, DEFAULT_COMPACTION_SETTINGS, GenerateBranchSummaryOptions};
use super::super::messages::{CustomMessageContent, join_text_blocks};
use super::super::session::{CompactionAppendOptions, KnownSessionEntry, MoveSummary};
use super::*;
use pi_ai::types::UserContent;
use pi_js_compat::js_format;

/// Summary text and details for a tree navigation.
type NavigationSummary = (Option<JsString>, Option<pi_js_compat::js_json::JsValue>);

/// A compaction supplied by a `session_before_compact` hook; a cancelling hook is an error.
fn hook_provided_compaction(
    hook: Option<HarnessHookResult>,
) -> Result<Option<HarnessCompactResult>, AgentHarnessError> {
    match hook {
        Some(HarnessHookResult::SessionBeforeCompact { cancel: true, .. }) => Err(AgentHarnessError::new(
            AgentHarnessErrorCode::Compaction,
            "Compaction cancelled",
        )),
        Some(HarnessHookResult::SessionBeforeCompact { compaction, .. }) => Ok(compaction),
        _ => Ok(None),
    }
}

/// A non-empty summary to record when moving the leaf.
fn move_summary(
    summary: Option<JsString>,
    details: Option<pi_js_compat::js_json::JsValue>,
    from_hook: bool,
) -> Option<MoveSummary> {
    summary
        .filter(|summary| !summary.is_empty())
        .map(|summary| MoveSummary {
            summary,
            details,
            from_hook: Some(from_hook),
        })
}

fn tree_preparation(
    target_id: &JsString,
    old_leaf_id: Option<&JsString>,
    collected: &compaction::CollectEntriesResult,
    options: &NavigateTreeOptions,
) -> TreePreparation {
    TreePreparation {
        target_id: target_id.clone(),
        old_leaf_id: old_leaf_id.cloned(),
        common_ancestor_id: collected.common_ancestor_id.clone(),
        entries_to_summarize: collected.entries.clone(),
        user_wants_summary: options.summarize,
        custom_instructions: options.custom_instructions.clone(),
        replace_instructions: options.replace_instructions,
        label: options.label.clone(),
    }
}

impl<M: SessionMetadataValue> AgentHarness<M> {
    async fn settle_structural_operation(&self) -> Result<(), AgentHarnessError> {
        let result = self.flush_pending().await;
        self.state().phase = AgentHarnessPhase::Idle;
        result
    }

    fn begin_idle_operation(&self, phase: AgentHarnessPhase, message: &str) -> Result<(), AgentHarnessError> {
        let mut state = self.state();
        if state.phase != AgentHarnessPhase::Idle {
            return Err(AgentHarnessError::new(AgentHarnessErrorCode::Busy, message));
        }
        state.phase = phase;
        Ok(())
    }
    pub async fn compact(&self, instructions: Option<JsString>) -> Result<HarnessCompactResult, AgentHarnessError> {
        self.begin_idle_operation(AgentHarnessPhase::Compaction, "compact() requires idle harness")?;
        let result = self.perform_compaction(instructions).await;
        self.settle_structural_operation().await?;
        result
    }
    async fn perform_compaction(
        &self,
        custom_instructions: Option<JsString>,
    ) -> Result<HarnessCompactResult, AgentHarnessError> {
        let model = self.get_model();
        let branch_entries = self.inner.session.get_branch(None).await?;
        let preparation = compaction::prepare_compaction(&branch_entries, &DEFAULT_COMPACTION_SETTINGS)?
            .ok_or_else(|| AgentHarnessError::new(AgentHarnessErrorCode::Compaction, "Nothing to compact"))?;
        let hook = self
            .hook(
                HarnessHookKind::SessionBeforeCompact,
                HarnessEvent::SessionBeforeCompact {
                    preparation: preparation.clone(),
                    branch_entries,
                    custom_instructions: custom_instructions.clone(),
                    signal: AbortSignal::default(),
                },
            )
            .await?;
        let provided = hook_provided_compaction(hook)?;
        let from_hook = provided.is_some();
        let result = match provided {
            Some(result) => result,
            None => {
                self.generate_compaction(&preparation, &model, custom_instructions.as_ref())
                    .await?
            }
        };
        self.append_and_emit_compaction(&result, from_hook).await?;
        Ok(result)
    }
    async fn generate_compaction(
        &self,
        preparation: &compaction::CompactionPreparation,
        model: &Model,
        custom_instructions: Option<&JsString>,
    ) -> Result<HarnessCompactResult, AgentHarnessError> {
        let result = compaction::compact(
            preparation,
            self.inner.models.as_ref(),
            model,
            &CompactOptions {
                custom_instructions,
                thinking_level: Some(self.get_thinking_level()),
                signal: None,
            },
        )
        .await?;
        Ok(HarnessCompactResult { summary: result.summary, first_kept_entry_id: result.first_kept_entry_id, tokens_before: result.tokens_before, duration_ms: result.duration_ms, details: result.details.map(|details| pi_js_compat::js_json!({"readFiles":details.read_files,"modifiedFiles":details.modified_files})) })
    }
    async fn append_and_emit_compaction(
        &self,
        result: &HarnessCompactResult,
        from_hook: bool,
    ) -> Result<(), AgentHarnessError> {
        let id = self
            .inner
            .session
            .append_compaction(
                result.summary.clone(),
                result.first_kept_entry_id.clone(),
                result.tokens_before,
                CompactionAppendOptions {
                    details: result.details.clone(),
                    from_hook: Some(from_hook),
                    duration_ms: result.duration_ms,
                },
            )
            .await
            .map_err(|error| AgentHarnessError::from_session_failure(error, AgentHarnessErrorCode::Compaction))?;
        if let Some(entry) = self
            .inner
            .session
            .get_entry(&id)
            .await?
            .filter(|entry| entry.kind() == "compaction")
        {
            self.emit(
                HarnessEvent::SessionCompact {
                    compaction_entry: entry,
                    from_hook,
                },
                None,
            )
            .await?;
        }
        Ok(())
    }

    pub async fn navigate_tree(
        &self,
        target_id: JsString,
        options: Option<NavigateTreeOptions>,
    ) -> Result<NavigateTreeResult, AgentHarnessError> {
        self.begin_idle_operation(AgentHarnessPhase::BranchSummary, "navigateTree() requires idle harness")?;
        let result = self.perform_navigation(target_id, options.unwrap_or_default()).await;
        self.settle_structural_operation().await?;
        result
    }
    async fn perform_navigation(
        &self,
        target_id: JsString,
        options: NavigateTreeOptions,
    ) -> Result<NavigateTreeResult, AgentHarnessError> {
        let old_leaf_id = self.inner.session.get_leaf_id().await?;
        if old_leaf_id.as_ref() == Some(&target_id) {
            return Ok(navigation_result(false));
        }
        let target = self.navigation_target_entry(&target_id).await?;
        let collected =
            compaction::collect_entries_for_branch_summary(&self.inner.session, old_leaf_id.as_ref(), &target_id)
                .await?;
        let preparation = tree_preparation(&target_id, old_leaf_id.as_ref(), &collected, &options);
        let hook = self.request_tree_navigation_hook(preparation).await?;
        if hook.cancel {
            return Ok(navigation_result(true));
        }
        let from_hook = hook.summary.is_some();
        let Some((summary, details)) = self.navigation_summary(hook, &options, &collected.entries).await? else {
            return Ok(navigation_result(true));
        };
        let (new_leaf, editor_text) = navigation_target(&target, &target_id);
        let summary = move_summary(summary, details, from_hook);
        let summary_entry = self
            .move_and_emit_navigation(
                new_leaf.as_ref(),
                &target_id,
                summary,
                options.label,
                old_leaf_id,
                from_hook,
            )
            .await?;
        Ok(NavigateTreeResult {
            cancelled: false,
            editor_text,
            summary_entry,
        })
    }

    async fn navigation_target_entry(
        &self,
        target_id: &JsString,
    ) -> Result<super::super::session::SessionTreeEntry, AgentHarnessError> {
        self.inner.session.get_entry(target_id).await?.ok_or_else(|| {
            AgentHarnessError::new(
                AgentHarnessErrorCode::InvalidArgument,
                js_format!("Entry {} not found", target_id),
            )
        })
    }

    /// The hook's summary, or a generated one when the user wants a summary, the hook gave none
    /// (or an empty one) and there are entries to summarize. `None` when generation was aborted.
    async fn navigation_summary(
        &self,
        hook: SessionBeforeTreeResult,
        options: &NavigateTreeOptions,
        entries: &[super::super::session::SessionTreeEntry],
    ) -> Result<Option<NavigationSummary>, AgentHarnessError> {
        let (summary, details) = hook
            .summary
            .map(|(text, details)| (Some(text), details))
            .unwrap_or_default();
        if !(summary.as_ref().is_none_or(JsString::is_empty) && options.summarize && !entries.is_empty()) {
            return Ok(Some((summary, details)));
        }
        let instructions = hook.custom_instructions.or_else(|| options.custom_instructions.clone());
        let replace_instructions = hook.replace_instructions.unwrap_or(options.replace_instructions);
        let generated = self
            .summarize_abandoned_branch(entries, instructions.as_ref(), replace_instructions)
            .await?;
        Ok(generated.map(|(summary, details)| (Some(summary), Some(details))))
    }

    async fn request_tree_navigation_hook(
        &self,
        preparation: TreePreparation,
    ) -> Result<SessionBeforeTreeResult, AgentHarnessError> {
        let hook = self
            .hook(
                HarnessHookKind::SessionBeforeTree,
                HarnessEvent::SessionBeforeTree {
                    preparation,
                    signal: AbortSignal::default(),
                },
            )
            .await?;
        Ok(match hook {
            Some(HarnessHookResult::SessionBeforeTree(result)) => result,
            _ => SessionBeforeTreeResult::default(),
        })
    }

    /// Summarizes the branch being left; `Ok(None)` when the summary was aborted.
    async fn summarize_abandoned_branch(
        &self,
        entries: &[super::super::session::SessionTreeEntry],
        custom_instructions: Option<&JsString>,
        replace_instructions: bool,
    ) -> Result<Option<(JsString, pi_js_compat::js_json::JsValue)>, AgentHarnessError> {
        let model = self.get_model();
        let abort = AbortSignal::default();
        let result = compaction::generate_branch_summary(
            entries,
            &GenerateBranchSummaryOptions {
                models: self.inner.models.as_ref(),
                model: &model,
                signal: Some(&abort),
                custom_instructions,
                replace_instructions,
                reserve_tokens: None,
            },
        )
        .await;
        match result {
            Ok(result) => Ok(Some((
                result.summary,
                pi_js_compat::js_json!({"readFiles":result.read_files,"modifiedFiles":result.modified_files}),
            ))),
            Err(error) if error.code == super::super::BranchSummaryErrorCode::Aborted => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    async fn move_and_emit_navigation(
        &self,
        new_leaf: Option<&JsString>,
        target_id: &JsString,
        summary: Option<MoveSummary>,
        label: Option<JsString>,
        old_leaf_id: Option<JsString>,
        from_hook: bool,
    ) -> Result<Option<super::super::session::SessionTreeEntry>, AgentHarnessError> {
        let id =
            self.inner.session.move_to(new_leaf, summary).await.map_err(|error| {
                AgentHarnessError::from_session_failure(error, AgentHarnessErrorCode::BranchSummary)
            })?;
        if let Some(label) = label.filter(|label| !label.is_empty()) {
            let label_target = id.as_ref().cloned().unwrap_or_else(|| target_id.clone());
            self.inner
                .session
                .append_label(label_target, Some(label))
                .await
                .map_err(|error| {
                    AgentHarnessError::from_session_failure(error, AgentHarnessErrorCode::BranchSummary)
                })?;
        }
        let summary_entry = match id {
            Some(id) => self
                .inner
                .session
                .get_entry(&id)
                .await?
                .filter(|entry| entry.kind() == "branch_summary"),
            None => None,
        };
        self.emit(
            HarnessEvent::SessionTree {
                new_leaf_id: self.inner.session.get_leaf_id().await?,
                old_leaf_id,
                summary_entry: summary_entry.clone(),
                from_hook,
            },
            None,
        )
        .await?;
        Ok(summary_entry)
    }
}
fn navigation_result(cancelled: bool) -> NavigateTreeResult {
    NavigateTreeResult {
        cancelled,
        editor_text: None,
        summary_entry: None,
    }
}
fn navigation_target(
    entry: &super::super::session::SessionTreeEntry,
    target_id: &JsString,
) -> (Option<JsString>, Option<JsString>) {
    match entry.known() {
        Some(KnownSessionEntry::Message {
            base,
            message: crate::agent::AgentMessage::User(user),
        }) => {
            let text = match &user.content {
                UserContent::Text(text) => text.clone(),
                UserContent::Blocks(blocks) => join_text_blocks(blocks),
            };
            (base.parent_id.clone(), Some(text))
        }
        Some(KnownSessionEntry::CustomMessage { base, content, .. }) => {
            let text = match content {
                CustomMessageContent::Text(text) => text.clone(),
                CustomMessageContent::Blocks(blocks) => join_text_blocks(blocks),
            };
            (base.parent_id.clone(), Some(text))
        }
        _ => (Some(target_id.clone()), None),
    }
}
