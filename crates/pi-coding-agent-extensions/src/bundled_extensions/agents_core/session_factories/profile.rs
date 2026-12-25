//! Child agent profile resolution: model, settings, project trust, implement-as, and the child tool list and tool definitions.

use super::*;

pub(super) struct ChildAgentProfile {
    pub(super) model: Option<pi_ai::types::Model>,
    pub(super) thinking_level: Option<ThinkingLevel>,
    pub(super) tools: Option<Vec<String>>,
    pub(super) implement_as: Option<JsString>,
}

pub(super) fn resolve_child_agent_profile(
    agent: &AgentSnapshot,
    ctx: &ExtensionContext,
) -> Result<ChildAgentProfile, JsString> {
    let configured_model = match agent.model.as_ref() {
        Some(model) => {
            let registry = ctx.model_registry().map_err(|error| error.message)?;
            registry.find(&model.provider_id, &model.model_id)
        }
        None => None,
    };
    reject_unavailable_recorded_attached_model(agent, configured_model.as_ref())?;
    let thinking_level = agent
        .model
        .as_ref()
        .and_then(|model| model.thinking_level.as_deref())
        .and_then(ThinkingLevel::parse);
    let profile = ctx
        .settings_manager()
        .map_err(|error| error.message)?
        .and_then(|settings| settings.lock().expect("settings").get_agent_profile(&agent.agent_type));
    let tools = profile
        .as_ref()
        .and_then(|profile| profile.get("tools"))
        .filter(|value| pi_js_compat::js_json::is_truthy(value))
        .map(read_profile_tool_names)
        .transpose()?;
    let implement_as = profile.as_ref().and_then(read_configured_implement_as);
    Ok(ChildAgentProfile {
        model: configured_model,
        thinking_level,
        tools,
        implement_as,
    })
}

fn reject_unavailable_recorded_attached_model(
    agent: &AgentSnapshot,
    configured_model: Option<&pi_ai::types::Model>,
) -> Result<(), JsString> {
    if agent.origin != Some(AgentOrigin::Attached) || configured_model.is_some() {
        return Ok(());
    }
    let Some(model) = agent.model.as_ref() else {
        return Ok(());
    };
    Err(js_format!(
        "Recorded session model is unavailable: {}/{}",
        model.provider_id,
        model.model_id
    ))
}

pub(super) fn create_child_settings_manager(
    cwd: &JsString,
    ctx: &ExtensionContext,
    configured_agent_dir: Option<&JsString>,
) -> Result<Arc<Mutex<SettingsManager>>, JsString> {
    let agent_dir = match configured_agent_dir {
        Some(agent_dir) => agent_dir.clone(),
        None => crate::config::get_agent_dir().map_err(|error| error.message().clone())?,
    };
    let project_trusted = resolve_child_project_trusted(cwd, ctx, &agent_dir)?;
    let settings = SettingsManager::create(
        cwd,
        Some(&agent_dir),
        SettingsManagerCreateOptions {
            project_trusted: Some(project_trusted),
        },
    )
    .map_err(|error| error.message().clone())?;
    Ok(Arc::new(Mutex::new(settings)))
}

fn resolve_child_project_trusted(
    cwd: &JsString,
    ctx: &ExtensionContext,
    agent_dir: &JsString,
) -> Result<bool, JsString> {
    if cwd == &ctx.cwd().map_err(|error| error.message)?
        && let Some(settings) = ctx.settings_manager().map_err(|error| error.message)?
    {
        return settings
            .lock()
            .map(|settings| settings.is_project_trusted())
            .map_err(|_| "Child project trust settings are unavailable".into());
    }
    match ProjectTrustStore::new(agent_dir)
        .map_err(|error| error.message().clone())?
        .get(cwd)
        .map_err(|error| error.message().clone())?
    {
        ProjectTrustDecision::Trusted => Ok(true),
        ProjectTrustDecision::Untrusted => Ok(false),
        ProjectTrustDecision::Unknown => {
            Ok(!has_trust_requiring_project_resources(cwd).map_err(|error| error.message().clone())?)
        }
    }
}

fn read_configured_implement_as(profile: &JsValue) -> Option<JsString> {
    profile
        .get("implementAs")
        .and_then(JsValue::as_string)
        .filter(|name| !name.is_empty())
        .cloned()
}

fn read_profile_tool_names(value: &JsValue) -> Result<Vec<String>, JsString> {
    let names: Vec<JsString> = match value {
        JsValue::Array(_) => {
            pi_js_compat::js_json::from_value(value).map_err(|error| JsString::from(error.to_string()))?
        }
        JsValue::String(text) => char::decode_utf16(text.units().iter().copied())
            .map(|unit| match unit {
                Ok(character) => JsString::from(character),
                Err(error) => JsString::from_utf16(vec![error.unpaired_surrogate()]),
            })
            .collect(),
        _ => return Err("tools is not iterable".into()),
    };
    names.iter().map(provider_tool_name).collect()
}

/// Tool names are provider-opaque names (approved scalar metadata, 2026-10-21): a profile tool
/// name with an unpaired surrogate is rejected explicitly instead of replaced.
fn provider_tool_name(name: &JsString) -> Result<String, JsString> {
    name.to_utf8().map_err(|_| {
        js_format!(
            "Agent profile tool name contains an unpaired UTF-16 surrogate: {}",
            name
        )
    })
}

pub(super) fn resolve_child_agent_tools(agent: &AgentSnapshot, tools: Option<Vec<String>>) -> Option<Vec<String>> {
    if is_explore_consultation(agent) {
        return Some(
            EXPLORE_CONSULTATION_TOOLS
                .iter()
                .filter(|name| {
                    // As for other children, a profile's tool list does not take web search away.
                    **name == "web_search"
                        || tools
                            .as_ref()
                            .is_none_or(|configured| configured.iter().any(|tool| tool == **name))
                })
                .map(|name| (*name).to_owned())
                .collect(),
        );
    }
    let agent_type = &agent.agent_type;
    let tools = tools?;
    Some(
        tools
            .into_iter()
            .chain(CHILD_AGENT_CONTROL_TOOL_NAMES.iter().map(|name| (*name).to_owned()))
            .chain(
                FOREMAN_TOOL_NAMES
                    .iter()
                    .filter(|_| agent_type == "foreman")
                    .map(|name| (*name).to_owned()),
            )
            .chain((agent_type == "browser").then(|| "read".to_owned()))
            .collect::<indexmap::IndexSet<_>>()
            .into_iter()
            .collect(),
    )
}

fn create_child_tools(
    agent: &AgentSnapshot,
    options: &SharedProductionSessionOptions,
) -> Result<Vec<crate::core::extensions::types::ToolDefinition>, JsString> {
    let end_turn = if agent.agent_type == "foreman" {
        super::super::child_report::create_foreman_end_turn_tool_definition()
    } else {
        super::super::child_report::create_child_end_turn_tool_definition()
    };
    let mut tools = vec![
        end_turn,
        crate::core::tools::search_current_session_history::create_search_parent_session_history_tool_definition(),
    ];
    if agent.agent_type == "browser" {
        let root = match options.browser_agent_config_root.as_ref() {
            Some(root) => root,
            None => super::super::runtime::default_browser_agent_config_root().map_err(|error| error.message)?,
        };
        tools.push(crate::core::tools::read::create_agent_config_read_tool_definition(
            agent.cwd.clone(),
            root.clone(),
        ));
    }
    Ok(tools)
}

pub(super) fn create_child_tool_definitions(
    agent: &AgentSnapshot,
    options: &SharedProductionSessionOptions,
    implement_as: Option<&JsString>,
) -> Result<Vec<crate::core::extensions::types::ToolDefinition>, JsString> {
    let mut tools = create_child_tools(agent, options)?;
    if let Some(implement_as) = implement_as {
        tools.push(super::super::end_design_tool::create_end_design_tool_definition(
            implement_as.clone(),
        ));
    }
    Ok(tools)
}
