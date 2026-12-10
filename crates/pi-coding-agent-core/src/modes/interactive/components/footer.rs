//! Ported from `coding-agent/src/modes/interactive/components/footer.ts`.

use std::sync::Arc;

use pi_ai::request::CallbackError;
use pi_ai::types::Model;
use pi_js_compat::number::to_fixed;
use pi_js_compat::{
    js_format,
    js_json::{JsString, JsValue, is_truthy},
};
use pi_tui::tui::Component;
use pi_tui::utils::{truncate_to_width_with, visible_width};

use crate::core::agent_session::AgentSession;
use crate::core::experimental::are_experimental_features_enabled;
use crate::core::footer_data_provider::{FooterDataProvider, FooterSessionOverride};
use crate::core::session_manager::KnownSessionEntry;
use crate::core::usage_totals::{add_usage_to_totals, create_usage_totals};
use crate::modes::interactive::theme::{ThemeColor, with_theme};
use crate::utils::footer_status::format_extension_status_text_lines;

pub use super::footer_format::{format_cwd_for_footer, format_tokens};

fn truncate(text: &JsString, width: usize, ellipsis: impl Into<JsString>) -> JsString {
    truncate_to_width_with(text, width, ellipsis, false)
}

#[derive(Clone, Copy, Debug)]
struct FooterContextUsage {
    context_window: f64,
    percent: Option<f64>,
}

#[derive(Clone)]
struct SessionFooterData {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    cost: f64,
    latest_cache_hit_rate: Option<f64>,
    context_usage: Option<FooterContextUsage>,
    session_name: Option<JsString>,
}

/// Footer showing pwd, token stats, context usage, and extension statuses.
pub struct FooterComponent {
    auto_compact_enabled: bool,
    session: Arc<AgentSession>,
    footer_data: Arc<FooterDataProvider>,
    cached_session_data: Option<SessionFooterData>,
    session_override: Option<FooterSessionOverride>,
}

impl FooterComponent {
    pub fn new(session: Arc<AgentSession>, footer_data: Arc<FooterDataProvider>) -> Self {
        Self {
            auto_compact_enabled: true,
            session,
            footer_data,
            cached_session_data: None,
            session_override: None,
        }
    }

    pub fn set_session(&mut self, session: Arc<AgentSession>) {
        self.session = session;
        self.cached_session_data = None;
        self.clear_session_override();
    }

    pub fn set_auto_compact_enabled(&mut self, enabled: bool) {
        self.auto_compact_enabled = enabled;
    }

    pub fn set_session_override(&mut self, session_override: FooterSessionOverride) {
        self.session_override = Some(session_override);
        self.cached_session_data = None;
    }

    pub fn clear_session_override(&mut self) {
        self.session_override = None;
        self.cached_session_data = None;
    }

    fn get_session_data(&mut self) -> SessionFooterData {
        if let Some(cached) = &self.cached_session_data {
            return cached.clone();
        }

        let context_usage = self.read_context_usage();
        let session_manager = self.footer_session_manager();
        let mut data = SessionFooterData {
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
            cost: 0.0,
            latest_cache_hit_rate: None,
            context_usage,
            session_name: session_manager.as_ref().and_then(
                pi_coding_agent_tools::core::readonly_session_manager::ReadonlySessionManager::get_session_name,
            ),
        };
        let entries = session_manager
            .as_ref()
            .map(pi_coding_agent_tools::core::readonly_session_manager::ReadonlySessionManager::get_entries)
            .unwrap_or_default();
        accumulate_footer_usage(&mut data, entries);
        self.cached_session_data = Some(data.clone());
        data
    }

    /// Context usage from the session override, or from the live session.
    fn read_context_usage(&self) -> Option<FooterContextUsage> {
        let Some(override_) = self.session_override.as_ref() else {
            return self.session.get_context_usage().map(|usage| FooterContextUsage {
                context_window: usage.context_window,
                percent: Some(usage.percent),
            });
        };
        override_.context_usage.map(|usage| FooterContextUsage {
            context_window: usage.context_window,
            percent: usage.percent,
        })
    }

    /// The override's session manager when overridden; otherwise a read-only view of the live session.
    fn footer_session_manager(
        &self,
    ) -> Option<pi_coding_agent_tools::core::readonly_session_manager::ReadonlySessionManager> {
        match self.session_override.as_ref() {
            Some(override_) => override_.session_manager.clone(),
            None => Some(crate::core::readonly_session_manager::create_readonly_session_manager(
                self.session.session_manager_handle(),
            )),
        }
    }
}

/// Context window and percentage values shown in the footer stats.
struct FooterContextDisplay {
    context_window: f64,
    percent_value: f64,
    percent_text: String,
}

fn footer_context_display(
    context_usage: Option<FooterContextUsage>,
    displayed_model: Option<&Model>,
) -> FooterContextDisplay {
    let context_window = context_usage
        .as_ref()
        .map(|usage| usage.context_window)
        .or_else(|| displayed_model.map(|model| model.context_window))
        .unwrap_or(0.0);
    let percent = context_usage.as_ref().and_then(|usage| usage.percent);
    FooterContextDisplay {
        context_window,
        percent_value: percent.unwrap_or(0.0),
        percent_text: percent.map_or_else(|| "?".to_owned(), |percent| to_fixed(percent, 1)),
    }
}

/// Truncates the stats line to `width` and returns it with its visible width.
fn fit_stats_left(stats_left: JsString, width: usize) -> (JsString, usize) {
    let stats_left_width = visible_width(&stats_left);
    if stats_left_width <= width {
        return (stats_left, stats_left_width);
    }
    let truncated = truncate(&stats_left, width, "...");
    let truncated_width = visible_width(&truncated);
    (truncated, truncated_width)
}

/// Right-aligns the model label after the stats, truncating it when space is short.
fn place_right_label(right_side: JsString, right_side_width: usize, stats_left_width: usize, width: usize) -> JsString {
    let total_needed = stats_left_width + FOOTER_MIN_PADDING + right_side_width;
    if total_needed <= width {
        let padding = " ".repeat(width - stats_left_width - right_side_width);
        return js_format!("{}{}", padding, right_side);
    }
    let available_for_right = width.saturating_sub(stats_left_width + FOOTER_MIN_PADDING);
    if available_for_right == 0 {
        return JsString::default();
    }
    let truncated_right = truncate(&right_side, available_for_right, "");
    let truncated_right_width = visible_width(&truncated_right);
    let padding = " ".repeat(width.saturating_sub(stats_left_width + truncated_right_width));
    js_format!("{}{}", padding, truncated_right)
}

/// Token, cache, and cache-hit stats; zero (falsy) counters are omitted.
fn token_stat_parts(session_data: &SessionFooterData) -> Vec<JsString> {
    let counters = [
        ("↑", session_data.input),
        ("↓", session_data.output),
        ("R", session_data.cache_read),
        ("W", session_data.cache_write),
    ];
    let mut parts: Vec<JsString> = counters
        .into_iter()
        .filter(|(_, value)| is_truthy(&JsValue::Number(*value)))
        .map(|(prefix, value)| js_format!("{}{}", prefix, format_tokens(value)))
        .collect();
    let has_cache_usage = session_data.cache_read > 0.0 || session_data.cache_write > 0.0;
    if has_cache_usage && let Some(rate) = session_data.latest_cache_hit_rate {
        parts.push(js_format!("CH{}%", to_fixed(rate, 1)));
    }
    parts
}

const FOOTER_MIN_PADDING: usize = 2;
const CONTEXT_ERROR_PERCENT: f64 = 90.0;
const CONTEXT_WARNING_PERCENT: f64 = 70.0;

fn context_stat_part(context: &FooterContextDisplay, auto_compact_enabled: bool) -> JsString {
    let auto_indicator = if auto_compact_enabled { " (auto)" } else { "" };
    let context_window = format_tokens(context.context_window);
    let context_percent_display = if context.percent_text == "?" {
        format!("?/{context_window}{auto_indicator}")
    } else {
        format!("{}%/{context_window}{auto_indicator}", context.percent_text)
    };
    if context.percent_value > CONTEXT_ERROR_PERCENT {
        with_theme(|theme| theme.fg(ThemeColor::Error, &context_percent_display))
    } else if context.percent_value > CONTEXT_WARNING_PERCENT {
        with_theme(|theme| theme.fg(ThemeColor::Warning, &context_percent_display))
    } else {
        context_percent_display.into()
    }
}

fn accumulate_footer_usage(data: &mut SessionFooterData, entries: Vec<crate::core::session_manager::SessionEntry>) {
    let mut usage_totals = create_usage_totals();
    for entry in entries {
        if let Some(KnownSessionEntry::Message(message)) = entry.known().as_deref()
            && let pi_agent_core::agent::AgentMessage::Assistant(assistant) = message.message.as_ref()
        {
            add_usage_to_totals(&mut usage_totals, &assistant.usage);
            let latest_prompt_tokens = assistant.usage.input + assistant.usage.cache_read + assistant.usage.cache_write;
            data.latest_cache_hit_rate =
                (latest_prompt_tokens > 0.0).then(|| assistant.usage.cache_read / latest_prompt_tokens * 100.0);
        }
    }
    data.input = usage_totals.input;
    data.output = usage_totals.output;
    data.cache_read = usage_totals.cache_read;
    data.cache_write = usage_totals.cache_write;
    data.cost = usage_totals.cost;
}

impl FooterComponent {
    pub fn render_checked(&mut self, width: usize) -> Result<Vec<JsString>, CallbackError> {
        let (displayed_model, displayed_thinking_level) = self.displayed_model_and_thinking_level();
        let session_data = self.get_session_data();
        let context = footer_context_display(session_data.context_usage, displayed_model.as_ref());
        let pwd = self.render_pwd(&session_data);
        let stats_left = self.render_stats_left(&session_data, displayed_model.as_ref(), &context);
        let (stats_left, stats_left_width) = fit_stats_left(stats_left, width);
        let remainder = self.fit_model_label(
            displayed_model.as_ref(),
            &displayed_thinking_level,
            stats_left_width,
            width,
        );

        let dim_stats_left = with_theme(|theme| theme.fg(ThemeColor::Dim, &stats_left));
        let dim_remainder = with_theme(|theme| theme.fg(ThemeColor::Dim, &remainder));
        let dim_ellipsis = with_theme(|theme| theme.fg(ThemeColor::Dim, "..."));
        let pwd_line = truncate(
            &with_theme(|theme| theme.fg(ThemeColor::Dim, &pwd)),
            width,
            &dim_ellipsis,
        );
        let mut lines = vec![pwd_line, js_format!("{}{}", dim_stats_left, dim_remainder)];

        let extension_lines = format_extension_status_text_lines(&self.footer_data.get_extension_statuses()?)
            .into_iter()
            .map(|line| truncate(&line, width, &dim_ellipsis));
        lines.extend(extension_lines);
        Ok(lines)
    }

    fn displayed_model_and_thinking_level(&self) -> (Option<Model>, JsString) {
        if let Some(view) = &self.session_override {
            return (view.model.clone(), view.thinking_level.clone());
        }
        let (model, level) = self.session.agent().model_and_thinking_level();
        (Some(model), level.as_str().into())
    }

    fn fit_model_label(
        &self,
        displayed_model: Option<&Model>,
        displayed_thinking_level: &JsString,
        stats_left_width: usize,
        width: usize,
    ) -> JsString {
        let model_name = displayed_model
            .filter(|model| !model.id.is_empty())
            .map_or("no-model", |model| model.id.as_str());
        let model_label = if displayed_model.is_some_and(|model| model.reasoning) {
            js_format!("{} • effort {}", model_name, displayed_thinking_level)
        } else {
            JsString::from(model_name)
        };

        let provider_label = if self.footer_data.get_available_provider_count() > 1.0
            && let Some(model) = displayed_model
        {
            let label = js_format!("({}) {}", model.provider, model_label);
            let label_width = visible_width(&label);
            (stats_left_width + FOOTER_MIN_PADDING + label_width <= width).then_some((label, label_width))
        } else {
            None
        };
        let (right_side, right_side_width) = provider_label.unwrap_or_else(|| {
            let label_width = visible_width(&model_label);
            (model_label, label_width)
        });
        place_right_label(right_side, right_side_width, stats_left_width, width)
    }

    fn render_pwd(&self, session_data: &SessionFooterData) -> JsString {
        let cwd = self.session_override.as_ref().map_or_else(
            || self.session.session_manager().get_cwd().to_owned(),
            |override_| override_.cwd.clone(),
        );
        let home = pi_js_compat::process_env::get("HOME")
            .filter(|home| !home.is_empty())
            .or_else(|| pi_js_compat::process_env::get("USERPROFILE"));
        let home = home.map(JsString::from);
        let mut pwd = format_cwd_for_footer(&cwd, home.as_ref());

        let branch = if self.session_override.is_some() {
            None
        } else {
            self.footer_data.get_git_branch()
        };
        if let Some(branch) = branch.filter(|branch| !branch.is_empty()) {
            pwd = js_format!("{} ({})", pwd, branch);
        }
        if let Some(session_name) = session_data.session_name.as_ref().filter(|name| !name.is_empty()) {
            pwd = js_format!("{} • {}", pwd, pi_tui::utils::blank_control_characters(session_name));
        }

        pwd
    }

    fn render_stats_left(
        &self,
        session_data: &SessionFooterData,
        displayed_model: Option<&Model>,
        context: &FooterContextDisplay,
    ) -> JsString {
        let mut stats_parts: Vec<JsString> = Vec::new();
        if let Some(executable_name) = self.footer_data.get_executable_name().filter(|name| !name.is_empty()) {
            stats_parts.push(js_format!("[{}]", executable_name));
        }
        stats_parts.extend(token_stat_parts(session_data));

        let using_subscription =
            displayed_model.is_some_and(|model| self.session.model_registry().is_using_oauth(model));
        if is_truthy(&JsValue::Number(session_data.cost)) || using_subscription {
            stats_parts.push(js_format!(
                "${}{}",
                to_fixed(session_data.cost, 3),
                if using_subscription { " (sub)" } else { "" }
            ));
        }

        stats_parts.push(context_stat_part(context, self.auto_compact_enabled));
        if are_experimental_features_enabled() {
            stats_parts.push(js_format!(
                "{} {}",
                with_theme(|theme| theme.fg(ThemeColor::Dim, "•")),
                with_theme(|theme| theme.bold(theme.fg(ThemeColor::Warning, "xp")))
            ));
        }

        JsString::join(stats_parts, " ")
    }
}

impl Component for FooterComponent {
    fn render(&mut self, width: usize) -> Vec<JsString> {
        // Scheduled render errors propagate uncaught.
        self.render_checked(width)
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
    }

    fn wants_input(&self) -> bool {
        false
    }

    fn invalidate(&mut self) {
        self.cached_session_data = None;
    }
}
