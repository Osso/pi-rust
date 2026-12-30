//! Bundled `default-footer` extension
//! (`packages/coding-agent/extensions/default-footer/src/index.ts`).

use pi_ai::request::CallbackError;
use std::sync::{Arc, Mutex};

use pi_js_compat::{js_format, js_json::JsString, number::to_fixed};
use pi_tui::utils::{truncate_to_width_with, visible_width};

use crate::core::extensions::types::{
    BoxFuture, ExtensionApi, ExtensionContext, ExtensionMode, ExtensionUiComponent, ExtensionUiFooterContext,
    ExtensionUiFooterFactory, ExtensionUiTheme, HandlerError, MessageEndEvent, MessageEndEventResult,
};
use crate::core::footer_data_provider::{BranchChangeSubscription, FooterDataProvider, FooterSessionOverride};
use crate::core::multi_agent_store::{
    AgentLifecycle, AgentSnapshot, MultiAgentStore, is_active_lifecycle, is_detached_runtime_agent, lifecycle_name,
};
use crate::core::readonly_session_manager::ReadonlySessionManager;
use crate::core::session_manager::{KnownSessionEntry, SessionEntry};
use crate::modes::interactive::components::footer::{format_cwd_for_footer, format_tokens};
use crate::modes::interactive::theme::{Theme, ThemeColor};
use crate::utils::footer_status::{format_extension_status_text_lines, sanitize_footer_status_text};

mod pull_request;
mod pull_request_rpc_status;
mod pull_request_status;
mod reply_speed;

use pull_request::format_pull_request;
pub use pull_request::{PullRequest, PullRequestChecks, PullRequestState};
use pull_request_rpc_status::{branch_can_have_pull_request, start_pull_request_rpc_status};
use pull_request_status::{GithubCliPullRequestReader, PullRequestStatus};
use reply_speed::ReplySpeed;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DefaultFooterAgentLifecycleCounts {
    pub running: i64,
    pub waiting_for_input: i64,
    pub steering_pending: i64,
    pub background_jobs: i64,
}

#[derive(Clone, Default)]
pub struct DefaultFooterExtensionOptions {
    pub multi_agent_store: Option<Arc<MultiAgentStore>>,
}

#[derive(Debug, Clone)]
pub struct DefaultFooterSelectedAgent {
    pub display_name: pi_js_compat::js_json::JsString,
    pub lifecycle: AgentLifecycle,
    pub slot_index: Option<i64>,
}

pub struct DefaultFooterComponentInput {
    pub ctx: ExtensionContext,
    pub footer_data: Arc<FooterDataProvider>,
    pub get_agent_counts: Option<Arc<dyn Fn() -> Option<DefaultFooterAgentLifecycleCounts> + Send + Sync>>,
    pub get_selected_agent: Option<Arc<dyn Fn() -> Option<DefaultFooterSelectedAgent> + Send + Sync>>,
    pub get_pull_request: Option<Arc<dyn Fn() -> Option<PullRequest> + Send + Sync>>,
    pub get_reply_speed: Option<Arc<dyn Fn() -> Option<f64> + Send + Sync>>,
    pub theme: ExtensionUiTheme,
}

fn format_cost(cost: f64) -> Option<String> {
    if cost == 0.0 || cost.is_nan() {
        return None;
    }
    Some(format!("cost ${}", to_fixed(cost, 2)))
}

fn footer_session(input: &DefaultFooterComponentInput) -> Result<FooterSessionOverride, HandlerError> {
    if let Some(session_override) = input.footer_data.get_session_override() {
        return Ok(session_override);
    }
    let session_manager = input.ctx.session_manager()?;
    let cwd = session_manager.get_cwd();
    Ok(FooterSessionOverride {
        cwd,
        session_manager: Some(session_manager),
        model: input.ctx.model()?,
        thinking_level: input.ctx.get_thinking_level()?.as_str().into(),
        context_usage: input
            .ctx
            .get_context_usage()?
            .map(|usage| crate::core::footer_data_provider::ContextUsage {
                tokens: usage.tokens,
                context_window: usage.context_window,
                percent: usage.percent,
            }),
    })
}

fn format_context_usage(session: &FooterSessionOverride, theme: &Theme) -> JsString {
    let usage = session.context_usage.as_ref();
    let context_window = usage
        .map(|usage| usage.context_window)
        .or_else(|| session.model.as_ref().map(|model| model.context_window))
        .unwrap_or(0.0);
    let context_window_text = format_tokens(context_window);
    let Some(percent) = usage.and_then(|usage| usage.percent) else {
        return theme.fg(ThemeColor::Dim, format!("ctx ?/{context_window_text}"));
    };
    js_format!(
        "{}{}%{}",
        theme.fg(ThemeColor::Dim, "ctx "),
        to_fixed(percent, 1),
        theme.fg(ThemeColor::Dim, format!("/{context_window_text}"))
    )
}

fn format_agent_counts(counts: Option<DefaultFooterAgentLifecycleCounts>) -> Option<JsString> {
    let counts = counts?;
    let active_count = counts.running + counts.waiting_for_input + counts.steering_pending;
    let labels = [("agents", active_count), ("jobs", counts.background_jobs)]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(label, count)| format!("{label} {count}"))
        .collect::<Vec<_>>();
    (!labels.is_empty()).then(|| labels.join(" ").into())
}

fn format_agent_lifecycle(lifecycle: AgentLifecycle) -> String {
    lifecycle_name(lifecycle).replace('_', " ")
}

fn format_selected_agent(agent: Option<DefaultFooterSelectedAgent>) -> Option<JsString> {
    let agent = agent?;
    let slot = agent.slot_index.map(|index| format!(" #{index}")).unwrap_or_default();
    Some(sanitize_footer_status_text(js_format!(
        "selected{} {} {}",
        slot,
        agent.display_name,
        format_agent_lifecycle(agent.lifecycle)
    )))
}

fn home_directory() -> Option<JsString> {
    pi_js_compat::process_env::get("HOME")
        .filter(|home| !home.is_empty())
        .or_else(|| pi_js_compat::process_env::get("USERPROFILE").filter(|home| !home.is_empty()))
        .map(Into::into)
}

fn count_matching_lifecycle(
    mut counts: DefaultFooterAgentLifecycleCounts,
    lifecycle: AgentLifecycle,
) -> DefaultFooterAgentLifecycleCounts {
    match lifecycle {
        AgentLifecycle::Running => counts.running += 1,
        AgentLifecycle::WaitingForInput => counts.waiting_for_input += 1,
        AgentLifecycle::SteeringPending => counts.steering_pending += 1,
        AgentLifecycle::Cancelling | AgentLifecycle::Completed | AgentLifecycle::Failed | AgentLifecycle::Aborted => {}
    }
    counts
}

pub fn count_default_footer_agents(store: &MultiAgentStore) -> DefaultFooterAgentLifecycleCounts {
    store
        .list_agents()
        .into_iter()
        .fold(DefaultFooterAgentLifecycleCounts::default(), |mut counts, agent| {
            if is_detached_runtime_agent(&agent) {
                counts.background_jobs += i64::from(is_active_lifecycle(agent.lifecycle));
                return counts;
            }
            count_matching_lifecycle(counts, agent.lifecycle)
        })
}

#[derive(Debug, Clone, Copy, Default)]
struct SessionUsage {
    cost: f64,
}

/// `usageByLeaf` reset: tree navigation leaves replies off the parent chain, so it bumps this epoch.
static USAGE_CACHE_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Default)]
struct SessionUsageCache {
    epoch: u64,
    session_id: Option<JsString>,
    leaf_id: Option<JsString>,
    usage: Option<SessionUsage>,
}

const MAX_INCREMENTAL_USAGE_ENTRIES: usize = 256;

fn add_entry_usage(usage: SessionUsage, entry: &SessionEntry) -> SessionUsage {
    let known = entry.known();
    let Some(KnownSessionEntry::Message(message)) = known.as_deref() else {
        return usage;
    };
    let pi_agent_core::agent::AgentMessage::Assistant(assistant) = message.message.as_ref() else {
        return usage;
    };
    SessionUsage {
        cost: usage.cost + assistant.usage.cost.total,
    }
}

fn usage_since_leaf(
    session_manager: &ReadonlySessionManager,
    from_leaf_id: Option<&JsString>,
    usage: SessionUsage,
) -> Option<SessionUsage> {
    let mut id = session_manager.get_leaf_id();
    let mut pending = Vec::new();
    for _ in 0..MAX_INCREMENTAL_USAGE_ENTRIES {
        if id.as_ref() == from_leaf_id {
            return Some(pending.iter().rev().fold(usage, add_entry_usage));
        }
        let entry_id = id.as_ref()?;
        let entry = session_manager.get_entry(entry_id);
        id = entry.as_ref().and_then(|entry| entry.parent_id().cloned());
        let entry = entry?;
        pending.push(entry);
    }
    None
}

fn session_usage(session: &FooterSessionOverride, cache: &mut SessionUsageCache) -> SessionUsage {
    let Some(session_manager) = session.session_manager.as_ref() else {
        return SessionUsage::default();
    };
    let session_id = session_manager.get_session_id();
    let leaf_id = session_manager.get_leaf_id();
    let epoch = USAGE_CACHE_EPOCH.load(std::sync::atomic::Ordering::SeqCst);
    let same_session = cache.epoch == epoch && cache.session_id.as_ref() == Some(&session_id);
    if same_session
        && cache.leaf_id == leaf_id
        && let Some(usage) = cache.usage
    {
        return usage;
    }
    let incremental = same_session
        .then(|| {
            cache
                .usage
                .and_then(|usage| usage_since_leaf(session_manager, cache.leaf_id.as_ref(), usage))
        })
        .flatten();
    let usage = incremental.unwrap_or_else(|| {
        session_manager
            .get_entries()
            .iter()
            .fold(SessionUsage::default(), add_entry_usage)
    });
    cache.epoch = epoch;
    cache.session_id = Some(session_id);
    cache.leaf_id = leaf_id;
    cache.usage = Some(usage);
    usage
}

/// The left-side stats in display order; each entry is one whole stat.
fn format_stats(
    input: &DefaultFooterComponentInput,
    cache: &mut SessionUsageCache,
    theme: &Theme,
) -> Result<Vec<JsString>, HandlerError> {
    let session = footer_session(input)?;
    let usage = session_usage(&session, cache);
    let executable_name = input.footer_data.get_executable_name();
    let selected_agent = format_selected_agent(input.get_selected_agent.as_ref().and_then(|get| get()));
    let reply_speed = if input.footer_data.get_session_override().is_some() {
        None
    } else {
        input.get_reply_speed.as_ref().and_then(|get| get())
    };
    let mut parts = vec![
        executable_name.map(|name| theme.fg(ThemeColor::Dim, js_format!("[{}]", name))),
        selected_agent.map(|agent| theme.fg(ThemeColor::Dim, &agent)),
        format_agent_counts(input.get_agent_counts.as_ref().and_then(|get| get())),
        reply_speed.map(|speed| theme.fg(ThemeColor::Dim, format!("{} tok/s", speed.round()))),
    ];
    if let Some(cost) = format_cost(usage.cost) {
        parts.push(Some(theme.fg(ThemeColor::Dim, &cost)));
    }
    parts.push(Some(format_context_usage(&session, theme)));
    Ok(parts.into_iter().flatten().collect())
}

fn format_right_side(input: &DefaultFooterComponentInput, include_provider: bool) -> Result<JsString, HandlerError> {
    let session = footer_session(input)?;
    let model_name = session
        .model
        .as_ref()
        .map(|model| model.id.clone())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| "no-model".to_owned());
    let effort_suffix = match session.model.as_ref() {
        Some(model) if model.reasoning => js_format!(" • effort {}", session.thinking_level),
        _ => JsString::default(),
    };
    if include_provider && input.footer_data.get_available_provider_count() > 1.0 && session.model.is_some() {
        let provider = session
            .model
            .as_ref()
            .map(|model| model.provider.as_str())
            .unwrap_or_default();
        return Ok(js_format!("({}) {}{}", provider, model_name, effort_suffix));
    }
    Ok(js_format!("{}{}", model_name, effort_suffix))
}

fn truncate(text: &JsString, width: usize, ellipsis: &JsString) -> JsString {
    truncate_to_width_with(text, width, ellipsis, false)
}

fn format_stats_line(
    input: &DefaultFooterComponentInput,
    width: usize,
    usage_cache: &Mutex<SessionUsageCache>,
    theme: &Theme,
) -> Result<JsString, HandlerError> {
    let stats = {
        let mut cache = usage_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        format_stats(input, &mut cache, theme)?
    };
    let stats_width = visible_width(JsString::join(stats.iter().cloned(), " "));
    let mut right = theme.fg(ThemeColor::Dim, &format_right_side(input, true)?);
    if stats_width + 2 + visible_width(&right) > width {
        right = theme.fg(ThemeColor::Dim, &format_right_side(input, false)?);
    }
    let left = fit_whole_stats(&stats, width.saturating_sub(visible_width(&right) + 2));
    let padding_width = width
        .saturating_sub(visible_width(&left) + visible_width(&right))
        .max(2);
    let line = js_format!("{}{}{}", left, " ".repeat(padding_width), right);
    Ok(truncate(&line, width, &theme.fg(ThemeColor::Dim, "...")))
}

/// The leading stats that fit whole in `max_width`; the first stat that does not fit and all later ones are dropped.
fn fit_whole_stats(stats: &[JsString], max_width: usize) -> JsString {
    let mut used = 0;
    let mut kept = Vec::new();
    for stat in stats {
        let stat_width = visible_width(stat) + usize::from(!kept.is_empty());
        if used + stat_width > max_width {
            break;
        }
        used += stat_width;
        kept.push(stat.clone());
    }
    JsString::join(kept, " ")
}

fn format_pwd_line(input: &DefaultFooterComponentInput, width: usize, theme: &Theme) -> Result<JsString, HandlerError> {
    let session = footer_session(input)?;
    let pwd = format_cwd_for_footer(&session.cwd, home_directory().as_ref());
    let branch = if input.footer_data.get_session_override().is_some() {
        None
    } else {
        input.footer_data.get_git_branch()
    };
    let branch_line = branch
        .as_ref()
        .filter(|branch| !branch.is_empty())
        .map(|branch| js_format!("{} ({})", pwd, branch))
        .unwrap_or(pwd);
    let mut parts = vec![theme.fg(ThemeColor::Dim, &branch_line)];
    if branch.as_ref().is_some_and(branch_can_have_pull_request)
        && let Some(pull_request) = input.get_pull_request.as_ref().and_then(|get| get())
    {
        parts.push(format_pull_request(&pull_request, theme));
    }
    if let Some(session_manager) = session.session_manager.as_ref()
        && let Some(session_name) = session_manager.get_session_name()
    {
        parts.push(theme.fg(
            ThemeColor::Dim,
            js_format!("• {}", pi_tui::utils::blank_control_characters(&session_name)),
        ));
    }
    let line = JsString::join(parts, " ");
    Ok(truncate(&line, width, &theme.fg(ThemeColor::Dim, "...")))
}

fn selected_agent_slot_index(store: &MultiAgentStore, selected_agent: &AgentSnapshot) -> Option<i64> {
    if let Some(slot) = selected_agent.slot.as_ref() {
        return Some(slot.index);
    }
    store
        .list_agents()
        .iter()
        .filter(|agent| is_active_lifecycle(agent.lifecycle))
        .position(|agent| agent.id == selected_agent.id)
        .map(|index| index as i64 + 1)
}

fn selected_agent_for_footer(store: &MultiAgentStore) -> Option<DefaultFooterSelectedAgent> {
    let selected_agent_id = store.get_selected_agent_id()?;
    let selected_agent = store.get_agent(&selected_agent_id)?;
    if !is_active_lifecycle(selected_agent.lifecycle) {
        return None;
    }
    Some(DefaultFooterSelectedAgent {
        display_name: selected_agent.display_name.clone(),
        lifecycle: selected_agent.lifecycle,
        slot_index: selected_agent_slot_index(store, &selected_agent),
    })
}

fn extension_status_lines(
    input: &DefaultFooterComponentInput,
    width: usize,
    theme: &Theme,
) -> Result<Vec<JsString>, CallbackError> {
    Ok(
        format_extension_status_text_lines(&input.footer_data.get_extension_statuses()?)
            .into_iter()
            .map(|line| truncate(&line, width, &theme.fg(ThemeColor::Dim, "...")))
            .collect(),
    )
}

pub struct DefaultFooterComponent {
    input: DefaultFooterComponentInput,
    usage_cache: Mutex<SessionUsageCache>,
    pull_request_status: Option<Arc<PullRequestStatus>>,
    subscriptions: Mutex<Vec<BranchChangeSubscription>>,
    agent_subscription: Mutex<Option<crate::core::multi_agent_store::AgentSubscription>>,
}

impl DefaultFooterComponent {
    fn new(input: DefaultFooterComponentInput, pull_request_status: Option<Arc<PullRequestStatus>>) -> Self {
        let subscription = input.footer_data.on_branch_change(|| Ok(()));
        Self {
            input,
            usage_cache: Mutex::new(SessionUsageCache::default()),
            pull_request_status,
            subscriptions: Mutex::new(vec![subscription]),
            agent_subscription: Mutex::new(None),
        }
    }

    fn add_branch_change_subscription(&self, subscription: BranchChangeSubscription) {
        self.subscriptions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(subscription);
    }

    fn set_agent_subscription(&self, subscription: crate::core::multi_agent_store::AgentSubscription) {
        *self
            .agent_subscription
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(subscription);
    }

    pub fn render_checked(&self, width: usize) -> Result<Vec<JsString>, CallbackError> {
        let theme = self.input.theme.read();
        let mut lines = vec![
            format_pwd_line(&self.input, width, &theme)?,
            format_stats_line(&self.input, width, &self.usage_cache, &theme)?,
        ];
        lines.extend(extension_status_lines(&self.input, width, &theme)?);
        Ok(lines)
    }
}

impl ExtensionUiComponent for DefaultFooterComponent {
    fn render(&self, width: usize) -> Vec<JsString> {
        self.render_checked(width)
            .unwrap_or_else(|error| crate::utils::uncaught::throw_callback_uncaught(error))
    }

    fn dispose(&self) {
        if let Some(status) = &self.pull_request_status {
            status.dispose();
        }
        self.subscriptions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.agent_subscription
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

pub fn create_default_footer_component(input: DefaultFooterComponentInput) -> DefaultFooterComponent {
    DefaultFooterComponent::new(input, None)
}

fn build_footer_factory(
    ctx: ExtensionContext,
    cwd: JsString,
    store: Option<Arc<MultiAgentStore>>,
    reply_speed: Arc<Mutex<ReplySpeed>>,
) -> ExtensionUiFooterFactory {
    Arc::new(
        move |footer: ExtensionUiFooterContext| -> Box<dyn ExtensionUiComponent> {
            let pull_request_status = create_footer_pull_request_status(cwd.clone(), &footer);
            let unsubscribe = subscribe_footer_branch_changes(&footer, &pull_request_status);
            let input = DefaultFooterComponentInput {
                ctx: ctx.clone(),
                footer_data: Arc::new(footer.footer_data.clone()),
                get_agent_counts: store.clone().map(agent_counts_getter),
                get_selected_agent: store.clone().map(selected_agent_getter),
                get_pull_request: Some(pull_request_getter(&pull_request_status)),
                get_reply_speed: Some(reply_speed_getter(&reply_speed)),
                theme: footer.theme,
            };
            let component = DefaultFooterComponent::new(input, Some(Arc::clone(&pull_request_status)));
            component.add_branch_change_subscription(unsubscribe);
            if let Some(store) = store.as_ref() {
                component.set_agent_subscription(subscribe_agent_count_redraws(store, footer.tui));
            }
            pull_request_status.start();
            Box::new(component)
        },
    )
}

fn create_footer_pull_request_status(cwd: JsString, footer: &ExtensionUiFooterContext) -> Arc<PullRequestStatus> {
    let branch_data = footer.footer_data.clone();
    let status_tui = footer.tui.clone();
    Arc::new(PullRequestStatus::new(
        cwd,
        Arc::new(move || branch_data.get_git_branch()),
        Arc::new(move || status_tui.request_render()),
        Arc::new(GithubCliPullRequestReader::default()),
    ))
}

/// Refreshes the pull request status and redraws when the git branch changes.
fn subscribe_footer_branch_changes(
    footer: &ExtensionUiFooterContext,
    pull_request_status: &Arc<PullRequestStatus>,
) -> crate::core::footer_data_provider::BranchChangeSubscription {
    let branch_status = Arc::clone(pull_request_status);
    let tui = footer.tui.clone();
    footer.footer_data.on_branch_change(move || {
        branch_status.branch_changed();
        tui.request_render();
        Ok(())
    })
}

fn agent_counts_getter(
    store: Arc<MultiAgentStore>,
) -> Arc<dyn Fn() -> Option<DefaultFooterAgentLifecycleCounts> + Send + Sync> {
    Arc::new(move || Some(count_default_footer_agents(&store)))
}

fn selected_agent_getter(
    store: Arc<MultiAgentStore>,
) -> Arc<dyn Fn() -> Option<DefaultFooterSelectedAgent> + Send + Sync> {
    Arc::new(move || selected_agent_for_footer(&store))
}

fn pull_request_getter(status: &Arc<PullRequestStatus>) -> Arc<dyn Fn() -> Option<PullRequest> + Send + Sync> {
    let status = Arc::clone(status);
    Arc::new(move || status.get())
}

fn reply_speed_getter(reply_speed: &Arc<Mutex<ReplySpeed>>) -> Arc<dyn Fn() -> Option<f64> + Send + Sync> {
    let reply_speed = Arc::clone(reply_speed);
    Arc::new(move || {
        reply_speed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get()
    })
}

/// The agents widget redraws only its own lines, so a lifecycle change that alters the counts redraws here.
fn subscribe_agent_count_redraws(
    store: &Arc<MultiAgentStore>,
    tui: crate::core::extensions::types::ExtensionUiTui,
) -> crate::core::multi_agent_store::AgentSubscription {
    let counts = Mutex::new(count_default_footer_agents(store));
    let counted = Arc::clone(store);
    store.subscribe_agent_updates(move |_previous, _current| {
        let next = count_default_footer_agents(&counted);
        let mut counts = counts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *counts != next {
            *counts = next;
            tui.request_render();
        }
        Ok(())
    })
}

fn set_background_compaction_status(ctx: &ExtensionContext, text: Option<&str>) -> Result<(), HandlerError> {
    let ui = ctx.ui()?;
    ui.set_status(
        &"background-compaction".into(),
        text.map(|text| crate::core::footer_data_provider::ExtensionStatus::Text(text.into())),
    )?;
    ui.request_render();
    Ok(())
}

fn register_background_compaction_status(pi: &ExtensionApi) -> Result<(), HandlerError> {
    pi.on_background_compaction_start(
        |_, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            Box::pin(async move {
                set_background_compaction_status(&ctx, Some("compacting context"))?;
                Ok(None)
            })
        },
    )?;
    pi.on_background_compaction_end(
        |_, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            Box::pin(async move {
                set_background_compaction_status(&ctx, None)?;
                Ok(None)
            })
        },
    )?;
    pi.on_session_shutdown(
        |_, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            Box::pin(async move {
                set_background_compaction_status(&ctx, None)?;
                Ok(None)
            })
        },
    )?;
    Ok(())
}

fn record_provider_request_start(
    reply_speed: Arc<Mutex<ReplySpeed>>,
) -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
    let now = pi_js_compat::date::js_now_millis();
    Box::pin(async move {
        reply_speed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record_request_start(now);
        Ok(None)
    })
}

fn record_reply_end(
    reply_speed: Arc<Mutex<ReplySpeed>>,
    event: MessageEndEvent,
    ctx: ExtensionContext,
) -> BoxFuture<'static, Result<Option<MessageEndEventResult>, HandlerError>> {
    let now = pi_js_compat::date::js_now_millis();
    Box::pin(async move {
        let changed = reply_speed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record_end(&event.message, now);
        if changed {
            ctx.ui()?.request_render();
        }
        Ok(None)
    })
}

fn register_reply_speed(pi: &ExtensionApi, reply_speed: Arc<Mutex<ReplySpeed>>) -> Result<(), HandlerError> {
    let start_speed = Arc::clone(&reply_speed);
    pi.on_model_request_start(move |_, _ctx| record_provider_request_start(Arc::clone(&start_speed)))?;
    pi.on_message_end(move |event, ctx| record_reply_end(Arc::clone(&reply_speed), event, ctx))?;
    Ok(())
}

pub fn default_footer_extension(
    pi: &ExtensionApi,
    options: &DefaultFooterExtensionOptions,
) -> Result<(), HandlerError> {
    let store = options.multi_agent_store.clone();
    let reply_speed = Arc::new(Mutex::new(ReplySpeed::default()));
    register_background_compaction_status(pi)?;
    register_reply_speed(pi, Arc::clone(&reply_speed))?;
    pi.on_session_tree(|_event, _ctx: ExtensionContext| {
        USAGE_CACHE_EPOCH.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async { Ok(None) }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
    })
    .map_err(HandlerError::new)?;
    let rpc_pull_request: RpcPullRequestSlot = Arc::new(Mutex::new(None));
    register_rpc_pull_request_shutdown(pi, Arc::clone(&rpc_pull_request))?;
    pi.on_session_start(
        move |_event, ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let store = store.clone();
            let reply_speed = Arc::clone(&reply_speed);
            let rpc_pull_request = Arc::clone(&rpc_pull_request);
            Box::pin(async move {
                start_session_footer(&ctx, store, reply_speed, &rpc_pull_request)?;
                Ok(None)
            })
        },
    )?;
    Ok(())
}

type RpcPullRequestSlot = Arc<Mutex<Option<pull_request_rpc_status::PullRequestRpcStatus>>>;

/// Stops the RPC pull request status when the session shuts down.
fn register_rpc_pull_request_shutdown(
    pi: &ExtensionApi,
    rpc_pull_request: RpcPullRequestSlot,
) -> Result<(), HandlerError> {
    pi.on_session_shutdown(move |_, _ctx| {
        let status = rpc_pull_request
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        Box::pin(async move {
            drop(status);
            Ok(None)
        }) as BoxFuture<'static, Result<Option<()>, HandlerError>>
    })?;
    Ok(())
}

/// RPC sessions publish pull request status; interactive sessions install the footer.
fn start_session_footer(
    ctx: &ExtensionContext,
    store: Option<Arc<MultiAgentStore>>,
    reply_speed: Arc<Mutex<ReplySpeed>>,
    rpc_pull_request: &RpcPullRequestSlot,
) -> Result<(), HandlerError> {
    set_background_compaction_status(ctx, None)?;
    if ctx.mode()? == ExtensionMode::Rpc {
        let mut running = rpc_pull_request
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(running.take());
        *running = Some(start_pull_request_rpc_status(ctx)?);
        return Ok(());
    }
    let cwd = ctx.cwd()?;
    let factory = build_footer_factory(ctx.clone(), cwd, store, reply_speed);
    ctx.ui()?.set_default_footer(Some(factory));
    Ok(())
}

#[cfg(test)]
mod raw_text_tests {
    use super::*;

    #[test]
    fn selected_agent_label_retains_unmatched_units() {
        for raw in [
            JsString::from_utf16(vec![0xd800]),
            JsString::from_utf16(vec![0xdc00]),
            JsString::from("😀"),
        ] {
            let result = format_selected_agent(Some(DefaultFooterSelectedAgent {
                display_name: raw.clone(),
                lifecycle: AgentLifecycle::Running,
                slot_index: Some(2),
            }))
            .unwrap();
            assert_eq!(result, JsString::from("selected #2 ") + &raw + " running");
        }
    }
}
