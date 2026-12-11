use super::*;
use pi_js_compat::unicode::is_js_line_terminator_unit;

pub(crate) fn is_skill_invocation(
    text: &JsString,
    prompt_templates: &[crate::core::prompt_templates::PromptTemplate],
) -> bool {
    if crate::parse_skill_block(text).is_some() || text.starts_with("/skill:") {
        return true;
    }
    crate::parse_skill_block(crate::core::prompt_templates::expand_prompt_template(
        JsString::from(text),
        prompt_templates,
    ))
    .is_some()
}

/// `formatResumeCommand`: printable `pi --session ...` hint.
pub fn format_resume_command(
    session_manager: &crate::core::session_manager::SessionManager,
) -> Result<Option<JsString>, crate::core::session_manager::SessionManagerError> {
    use std::io::IsTerminal;

    if !std::io::stdout().is_terminal() {
        return Ok(None);
    }
    if !session_manager.is_persisted() {
        return Ok(None);
    }
    let Some(session_file) = session_manager.get_session_file() else {
        return Ok(None);
    };
    if !exists_sync(session_file) {
        return Ok(None);
    }

    let mut args = vec![crate::config::package_config().app_name.clone()];
    if !session_manager.uses_default_session_dir()? {
        args.push(JsString::from("--session-dir"));
        args.push(quote_if_needed(session_manager.get_session_dir()));
    }
    args.push(JsString::from("--session"));
    args.push(session_manager.get_session_id().to_owned());
    Ok(Some(JsString::join(args, " ")))
}

pub(crate) fn format_follow_up_preview(message: impl Into<JsString>) -> JsString {
    let message = message.into();
    let sender = agent_sender(&message).unwrap_or_else(|| {
        if message.trim() == GENERIC_GOAL_CONTINUATION {
            "goal".into()
        } else {
            "unknown".into()
        }
    });
    let marker = "\nMessage:\n";
    let body = message.find(marker).map_or_else(
        || message.clone(),
        |index| {
            let remainder = message.slice(index + marker.len(), message.len());
            remainder
                .find(marker)
                .map_or_else(|| remainder.clone(), |end| remainder.slice(0, end))
        },
    );
    let body = body.split('\n').next().unwrap_or_default().trim();
    let preview = if body.len() > FOLLOW_UP_BODY_PREVIEW_LENGTH {
        body.slice(0, FOLLOW_UP_BODY_PREVIEW_LENGTH) + "…"
    } else {
        body
    };
    JsString::from("Follow-up from ") + sender + ": " + preview
}

fn agent_sender(message: &JsString) -> Option<JsString> {
    let units = message.units();
    for start in 0..units.len() {
        if start > 0 && !is_js_line_terminator_unit(units[start - 1]) {
            continue;
        }
        const PREFIX: &[u16] = &[45, 32, 97, 103, 101, 110, 116, 58];
        if !units[start..].starts_with(PREFIX) {
            continue;
        }
        let line = message.slice(start + PREFIX.len(), message.len());
        let trimmed = line.trim_start();
        let end = trimmed
            .units()
            .iter()
            .position(|unit| is_js_line_terminator_unit(*unit))
            .unwrap_or(trimmed.len());
        if end > 0 {
            return Some(trimmed.slice(0, end).trim());
        }
        if line.units().iter().any(|unit| !is_js_line_terminator_unit(*unit)) {
            return Some(JsString::default());
        }
    }
    None
}

pub(super) fn format_session_info(
    stats: &crate::core::agent_session::SessionStats,
    name: Option<&JsString>,
) -> JsString {
    with_theme(|theme| {
        let mut info = js_format!("{}\n\n", theme.bold("Session Info"));
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            info.push_str(&js_format!(
                "{} {}\n",
                theme.fg(ThemeColor::Dim, "Name:"),
                pi_tui::utils::blank_control_characters(name)
            ));
        }
        info.push_str(&js_format!(
            "{} {}\n",
            theme.fg(ThemeColor::Dim, "File:"),
            stats.session_file.as_ref().unwrap_or(&JsString::from("In-memory"))
        ));
        info.push_str(&js_format!(
            "{} {}\n\n",
            theme.fg(ThemeColor::Dim, "ID:"),
            stats.session_id
        ));
        append_session_message_counts(&mut info, stats, theme);
        append_session_token_counts(&mut info, stats, theme);
        if stats.cost > 0.0 {
            info.push_str(&js_format!(
                "\n{}\n{} {}",
                theme.bold("Cost"),
                theme.fg(ThemeColor::Dim, "Total:"),
                pi_js_compat::number::to_fixed(stats.cost, 4)
            ));
        }
        info
    })
}
fn append_session_message_counts(info: &mut JsString, stats: &crate::core::agent_session::SessionStats, theme: &Theme) {
    info.push_str(&js_format!("{}\n", theme.bold("Messages")));
    for (label, count) in [
        ("User:", stats.user_messages),
        ("Assistant:", stats.assistant_messages),
        ("Tool Calls:", stats.tool_calls),
        ("Tool Results:", stats.tool_results),
        ("Total:", stats.total_messages),
    ] {
        info.push_str(&js_format!("{} {}\n", theme.fg(ThemeColor::Dim, label), count));
    }
}

fn append_session_token_counts(info: &mut JsString, stats: &crate::core::agent_session::SessionStats, theme: &Theme) {
    info.push_str(&js_format!("\n{}\n", theme.bold("Tokens")));
    for (label, value) in [("Input:", stats.tokens.input), ("Output:", stats.tokens.output)] {
        info.push_str(&js_format!(
            "{} {}\n",
            theme.fg(ThemeColor::Dim, label),
            to_locale_string(value)
        ));
    }
    if stats.tokens.cache_read > 0.0 {
        info.push_str(&js_format!(
            "{} {}\n",
            theme.fg(ThemeColor::Dim, "Cache Read:"),
            to_locale_string(stats.tokens.cache_read)
        ));
    }
    if stats.tokens.cache_write > 0.0 {
        info.push_str(&js_format!(
            "{} {}\n",
            theme.fg(ThemeColor::Dim, "Cache Write:"),
            to_locale_string(stats.tokens.cache_write)
        ));
    }
    info.push_str(&js_format!(
        "{} {}\n",
        theme.fg(ThemeColor::Dim, "Total:"),
        to_locale_string(stats.tokens.total)
    ));
}

// ============================================================================
// Loaded-resource formatting
// ============================================================================

pub(super) fn loaded_theme_source_path(theme: &Theme) -> Option<&JsString> {
    theme.source_path.as_ref().filter(|path| !path.is_empty())
}

pub(crate) fn format_compact_list(items: &[JsString], sort: bool) -> JsString {
    let mut labels: Vec<JsString> = items
        .iter()
        .map(pi_js_compat::js_json::JsString::trim)
        .filter(|item| !item.is_empty())
        .collect();
    if sort {
        labels.sort_by(|left, right| pi_js_compat::collator::locale_compare_utf16(left.units(), right.units()));
    }
    with_theme(|theme| theme.fg(ThemeColor::Dim, &js_format!("  {}", JsString::join(labels, ", "))))
}

pub(crate) fn section_header(name: &str) -> JsString {
    with_theme(|theme| theme.fg(ThemeColor::MdHeading, &js_format!("[{}]", name)))
}

/// `ExpandableText`: text whose content depends on the expansion state.
pub struct ExpandableText {
    collapsed_text: Box<dyn Fn() -> JsString>,
    expanded_text: Box<dyn Fn() -> JsString>,
    expanded: bool,
    padding_x: usize,
    padding_y: usize,
    text: pi_tui::components::text::Text,
}

impl ExpandableText {
    pub fn new(
        collapsed_text: impl Fn() -> JsString + 'static,
        expanded_text: impl Fn() -> JsString + 'static,
        expanded: bool,
        padding_x: usize,
        padding_y: usize,
    ) -> Self {
        let text = pi_tui::components::text::Text::new(
            if expanded { expanded_text() } else { collapsed_text() },
            padding_x,
            padding_y,
        );
        Self {
            collapsed_text: Box::new(collapsed_text),
            expanded_text: Box::new(expanded_text),
            expanded,
            padding_x,
            padding_y,
            text,
        }
    }

    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded = expanded;
        self.text.set_text(if expanded {
            (self.expanded_text)()
        } else {
            (self.collapsed_text)()
        });
    }

    pub fn expanded(&self) -> bool {
        self.expanded
    }

    pub fn padding(&self) -> (usize, usize) {
        (self.padding_x, self.padding_y)
    }
}

impl pi_tui::tui::Component for ExpandableText {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        self.text.render(width)
    }

    fn invalidate(&mut self) {
        pi_tui::tui::Component::invalidate(&mut self.text);
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }
}
pub(super) fn format_aborted_message(retry_attempt: u64) -> JsString {
    if retry_attempt == 0 {
        return JsString::from("Operation aborted");
    }
    js_format!(
        "Aborted after {} retry attempt{}",
        retry_attempt,
        if retry_attempt > 1 { "s" } else { "" }
    )
}

/// Capture the retry count in the UI-only message before the session resets it.
pub(super) fn snapshot_session_event_for_display(event: &AgentSessionEvent, retry_attempt: u64) -> AgentSessionEvent {
    let mut snapshot = event.clone();
    let agent_event = match &mut snapshot {
        AgentSessionEvent::Agent(event) => Some(event),
        AgentSessionEvent::Message(message) => Some(&mut message.event),
        _ => None,
    };
    if let Some(AgentEvent::MessageEnd {
        message: AgentMessage::Assistant(assistant),
    }) = agent_event
        && assistant.stop_reason == pi_ai::types::StopReason::Aborted
    {
        assistant.error_message = Some(format_aborted_message(retry_attempt));
    }
    snapshot
}
pub(super) fn expand_component(child: &ComponentRef, expanded: bool) {
    let mut child = child.borrow_mut();
    let Some(view) = child.as_any_mut() else { return };
    macro_rules! expand {
        ($component:ty) => {
            if let Some(component) = view.downcast_mut::<$component>() {
                component.set_expanded(expanded);
                return;
            }
        };
    }
    expand!(ExpandableText);
    expand!(ToolExecutionComponent);
    expand!(BashExecutionComponent);
    expand!(SkillInvocationMessageComponent);
    expand!(CompactionSummaryMessageComponent);
    expand!(BranchSummaryMessageComponent);
    expand!(CustomMessageComponent);
    expand!(CustomEntryComponent);
    expand!(crate::modes::interactive::components::coordination_message::CoordinationMessageComponent);
}
/// `formatCompactionStartLabel`.
pub fn format_compaction_start_label(reason: &JsString, cancel_hint: &JsString) -> JsString {
    let prefix = if reason == "manual" {
        "Compacting context"
    } else if reason == "idle" {
        "Compacting idle context before its prompt cache expires"
    } else {
        "Auto-compacting"
    };
    let overflow_prefix = if reason == "overflow" {
        "Context overflow detected, "
    } else {
        ""
    };
    js_format!("{}{}... {}", overflow_prefix, prefix, cancel_hint)
}

/// `formatCompactionFailureMessage`.
pub fn format_compaction_failure_message(
    error_message: impl Into<JsString>,
    reason: &JsString,
    source_hint: Option<&crate::core::compaction::CompactionSourceInfo>,
) -> JsString {
    let error_message = error_message.into();
    let error_message = &error_message;
    let original_error = format_compaction_original_error(error_message, reason);
    let mut lines = vec![format_compaction_failure_summary(error_message, reason)];
    if let Some(source) = source_hint {
        lines.push(js_format!("Model: {}/{}.", source.provider, source.model));
    }
    if is_compaction_timeout(error_message) {
        lines.push("The compaction request did not finish before the timeout.".into());
    }
    lines.push(format_compaction_save_impact(reason));
    lines.push(JsString::from("Original error: ") + format_compaction_sentence(&original_error));
    JsString::join(lines, "\n")
}

fn is_compaction_timeout(error_message: &JsString) -> bool {
    error_message.to_lowercase().contains("timed out")
}

fn format_compaction_save_impact(reason: &JsString) -> JsString {
    if reason == "manual" || reason == "idle" {
        "No compaction was saved; context remains unchanged.".into()
    } else {
        "No compaction was saved; the previous context is still too large.".into()
    }
}

fn format_compaction_sentence(text: &JsString) -> JsString {
    if text.ends_with(".") || text.ends_with("!") || text.ends_with("?") {
        text.into()
    } else {
        text.clone() + "."
    }
}

fn format_compaction_failure_summary(error_message: &JsString, reason: &JsString) -> JsString {
    if is_compaction_timeout(error_message) {
        return if reason == "overflow" {
            "Context overflow recovery failed after compaction timeout."
        } else {
            "Compaction failed after timeout."
        }
        .into();
    }
    if reason == "overflow" {
        "Context overflow recovery failed during compaction."
    } else {
        "Compaction failed."
    }
    .into()
}

fn format_compaction_original_error(error_message: &JsString, reason: &JsString) -> JsString {
    let prefixes: &[&JsString] = if reason == "overflow" {
        &[&JsString::from("Context overflow recovery failed: ")]
    } else {
        &[
            &JsString::from("Compaction failed: "),
            &JsString::from("Auto-compaction failed: "),
        ]
    };
    for prefix in prefixes {
        if let Some(rest) = error_message.strip_prefix(*prefix) {
            return rest;
        }
    }
    error_message.into()
}

/// `formatCompactionSourceLogMessage`.
pub(super) fn format_compaction_source_log_message(
    source: Option<&crate::core::compaction::CompactionSourceInfo>,
) -> JsString {
    let Some(source) = source else {
        return JsString::from("Compaction completed");
    };
    js_format!("Compaction completed ({}/{})", source.provider, source.model)
}
