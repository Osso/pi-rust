use pi_ai::request::CallbackError;
use pi_js_compat::js_json::JsString;

use crate::core::agent_session::AgentSession;
use crate::core::extensions::types::{ExtensionUiContext, NotifyType};
use crate::core::permissions::presets::{
    APPROVAL_PRESETS, ApprovalPreset, ApprovalPresetName, SANDBOX_PROFILES, SandboxProfileName, SandboxProfileScope,
};
use crate::core::settings_manager::SettingsScope;

const INHERIT_LABEL: &str = "Inherit global/project";

pub(super) async fn select_approval_preset(session: AgentSession) -> Result<(), CallbackError> {
    let ui = session.extension_runner().get_ui_context();
    let Some(scope) = select_approval_scope(ui.as_ref()).await? else {
        return Ok(());
    };
    let current = session.settings_manager().get_approval_preset();
    let Some(preset) = select_approval_choice(ui.as_ref(), current).await? else {
        return Ok(());
    };
    let save = session
        .settings_manager()
        .set_approval_preset(preset.name, scope)
        .map_err(|error| error.message().clone());
    let message = format!(
        "Saved approval preset {} to {} settings. Restart pi for this to take effect.",
        preset.label,
        approval_scope_name(scope)
    );
    save_and_report(ui.as_ref(), save, &message.into())
}

async fn select_approval_scope(ui: &dyn ExtensionUiContext) -> Result<Option<SettingsScope>, CallbackError> {
    let options = [JsString::from("global"), JsString::from("project")];
    let choice = ui.select(&"Save approval preset to".into(), &options, None).await?;
    Ok(match choice.as_ref() {
        Some(value) if value == "global" => Some(SettingsScope::Global),
        Some(value) if value == "project" => Some(SettingsScope::Project),
        _ => None,
    })
}

async fn select_approval_choice(
    ui: &dyn ExtensionUiContext,
    current: ApprovalPresetName,
) -> Result<Option<ApprovalPreset>, CallbackError> {
    let labels = APPROVAL_PRESETS.iter().map(|preset| preset.label).collect::<Vec<_>>();
    let current_index = APPROVAL_PRESETS.iter().position(|preset| preset.name == current);
    let Some(index) = select_marked(ui, "Approval preset", &labels, current_index).await? else {
        return Ok(None);
    };
    Ok(APPROVAL_PRESETS.get(index).copied())
}

fn approval_scope_name(scope: SettingsScope) -> &'static str {
    match scope {
        SettingsScope::Global => "global",
        SettingsScope::Project => "project",
    }
}

pub(super) async fn select_sandbox_profile(session: AgentSession) -> Result<(), CallbackError> {
    let ui = session.extension_runner().get_ui_context();
    let Some(scope) = select_sandbox_scope(ui.as_ref()).await? else {
        return Ok(());
    };
    let active = current_sandbox_profile(&session, scope);
    let Some(profile) = select_sandbox_choice(ui.as_ref(), scope, active).await? else {
        return Ok(());
    };
    let save = session
        .extension_runner()
        .set_sandbox_profile(profile, scope)
        .map_err(|error| error.message);
    let message = format!(
        "Saved sandbox profile {} to {} scope.",
        profile.map_or("inherit", SandboxProfileName::as_str),
        scope.as_str()
    );
    save_and_report(ui.as_ref(), save, &message.into())
}

async fn select_sandbox_scope(ui: &dyn ExtensionUiContext) -> Result<Option<SandboxProfileScope>, CallbackError> {
    let options = [
        JsString::from("global"),
        JsString::from("project"),
        JsString::from("session"),
    ];
    let choice = ui.select(&"Save sandbox profile to".into(), &options, None).await?;
    Ok(match choice.as_ref() {
        Some(value) if value == "global" => Some(SandboxProfileScope::Global),
        Some(value) if value == "project" => Some(SandboxProfileScope::Project),
        Some(value) if value == "session" => Some(SandboxProfileScope::Session),
        _ => None,
    })
}

fn current_sandbox_profile(session: &AgentSession, scope: SandboxProfileScope) -> Option<SandboxProfileName> {
    let settings = session.settings_manager();
    if scope == SandboxProfileScope::Session {
        settings.get_session_sandbox_profile()
    } else {
        Some(settings.get_configured_sandbox_profile())
    }
}

async fn select_sandbox_choice(
    ui: &dyn ExtensionUiContext,
    scope: SandboxProfileScope,
    active: Option<SandboxProfileName>,
) -> Result<Option<Option<SandboxProfileName>>, CallbackError> {
    let (profiles, labels, current) = sandbox_profile_options(scope, active);
    let Some(index) = select_marked(ui, "Sandbox profile", &labels, current).await? else {
        return Ok(None);
    };
    Ok(profiles.get(index).copied())
}

fn sandbox_profile_options(
    scope: SandboxProfileScope,
    active: Option<SandboxProfileName>,
) -> (Vec<Option<SandboxProfileName>>, Vec<&'static str>, Option<usize>) {
    let mut profiles = SANDBOX_PROFILES
        .iter()
        .map(|profile| Some(profile.name))
        .collect::<Vec<_>>();
    let mut labels = SANDBOX_PROFILES.iter().map(|profile| profile.label).collect::<Vec<_>>();
    if scope == SandboxProfileScope::Session {
        profiles.insert(0, None);
        labels.insert(0, INHERIT_LABEL);
    }
    let current = profiles.iter().position(|profile| *profile == active);
    (profiles, labels, current)
}

async fn select_marked(
    ui: &dyn ExtensionUiContext,
    title: &str,
    labels: &[&str],
    current: Option<usize>,
) -> Result<Option<usize>, CallbackError> {
    let options = labels
        .iter()
        .enumerate()
        .map(|(index, label)| {
            if Some(index) == current {
                JsString::from(*label) + " (current)"
            } else {
                JsString::from(*label)
            }
        })
        .collect::<Vec<_>>();
    let Some(choice) = ui.select(&title.into(), &options, None).await? else {
        return Ok(None);
    };
    Ok(options.iter().position(|option| *option == choice))
}

fn save_and_report(
    ui: &dyn ExtensionUiContext,
    save: Result<(), JsString>,
    success: &JsString,
) -> Result<(), CallbackError> {
    match save {
        Ok(()) => ui.notify(success, Some(NotifyType::Info)),
        Err(error) => ui.notify(&error, Some(NotifyType::Error)),
    }
}
