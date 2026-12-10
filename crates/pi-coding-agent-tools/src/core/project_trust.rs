//! Project trust resolution (`core/project-trust.ts`).

use crate::config::package_config;
use crate::core::extensions::runner::emit_project_trust_event;
use crate::core::extensions::types::{
    ExtensionMode, LoadExtensionsResult, ProjectTrustContext, ProjectTrustEvent, ProjectTrustEventDecision,
};
use crate::core::settings_manager::DefaultProjectTrust;
use crate::core::trust_manager::{
    ProjectTrustDecision, ProjectTrustOption, ProjectTrustStore, TrustError, get_project_trust_options,
    has_trust_requiring_project_resources,
};
use pi_js_compat::{js_format, js_json::JsString};

/// `AppMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    Interactive,
    Print,
    Json,
    Rpc,
}

impl AppMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Print => "print",
            Self::Json => "json",
            Self::Rpc => "rpc",
        }
    }

    /// `mode === "interactive" ? "tui" : mode`.
    pub const fn extension_mode(self) -> ExtensionMode {
        match self {
            Self::Interactive => ExtensionMode::Tui,
            Self::Print => ExtensionMode::Print,
            Self::Json => ExtensionMode::Json,
            Self::Rpc => ExtensionMode::Rpc,
        }
    }
}

/// Options for [`resolve_project_trusted`].
pub struct ResolveProjectTrustedOptions<'a> {
    pub cwd: &'a JsString,
    pub trust_store: &'a ProjectTrustStore,
    pub trust_override: Option<bool>,
    pub default_project_trust: Option<DefaultProjectTrust>,
    pub extensions_result: Option<&'a LoadExtensionsResult>,
    pub project_trust_context: &'a ProjectTrustContext,
    pub on_extension_error: Option<&'a (dyn Fn(JsString) + Send + Sync)>,
}

/// `formatProjectTrustPrompt`. Control characters in the folder path show as spaces.
pub fn format_project_trust_prompt(cwd: &JsString) -> JsString {
    js_format!(
        "Trust project folder?\n{}\n\nThis allows pi to load {} settings and resources, install missing project packages, and execute project extensions.",
        pi_tui::utils::blank_control_characters(cwd),
        package_config().config_dir_name
    )
}

/// `resolveProjectTrusted`.
///
/// Returns `Err` when the trust store cannot be read or written.
pub async fn resolve_project_trusted(options: ResolveProjectTrustedOptions<'_>) -> Result<bool, TrustError> {
    if let Some(trust_override) = options.trust_override {
        return Ok(trust_override);
    }
    if !has_trust_requiring_project_resources(options.cwd)? {
        return Ok(match options.trust_store.get(options.cwd)? {
            ProjectTrustDecision::Trusted | ProjectTrustDecision::Unknown => true,
            ProjectTrustDecision::Untrusted => false,
        });
    }

    if let Some(trusted) = resolve_extension_trust(&options).await? {
        return Ok(trusted);
    }

    if let Some(trusted) = stored_or_default_trust(&options)? {
        return Ok(trusted);
    }

    if !options.project_trust_context.has_ui {
        return Ok(false);
    }

    match select_project_trust_option(options.cwd, options.project_trust_context).await? {
        Some(selected) => {
            save_project_trust_prompt_result(options.trust_store, &selected)?;
            Ok(selected.trusted)
        }
        None => Ok(false),
    }
}

fn stored_or_default_trust(options: &ResolveProjectTrustedOptions<'_>) -> Result<Option<bool>, TrustError> {
    match options.trust_store.get(options.cwd)? {
        ProjectTrustDecision::Trusted => return Ok(Some(true)),
        ProjectTrustDecision::Untrusted => return Ok(Some(false)),
        ProjectTrustDecision::Unknown => {}
    }

    match options.default_project_trust.unwrap_or(DefaultProjectTrust::Ask) {
        DefaultProjectTrust::Always => return Ok(Some(true)),
        DefaultProjectTrust::Never => return Ok(Some(false)),
        DefaultProjectTrust::Ask => {}
    }

    Ok(None)
}

async fn resolve_extension_trust(options: &ResolveProjectTrustedOptions<'_>) -> Result<Option<bool>, TrustError> {
    let Some(extensions_result) = options.extensions_result else {
        return Ok(None);
    };
    let (result, errors) = emit_project_trust_event(
        extensions_result,
        ProjectTrustEvent {
            cwd: options.cwd.to_owned(),
        },
        options.project_trust_context,
    )
    .await;
    for error in errors {
        if let Some(on_extension_error) = options.on_extension_error {
            on_extension_error(js_format!(
                "Extension \"{}\" project_trust error: {}",
                error.extension_path,
                error.error
            ));
        }
    }
    if let Some(result) = result {
        let trusted = result.trusted == ProjectTrustEventDecision::Yes;
        if result.remember == Some(true) {
            options.trust_store.set(
                options.cwd,
                if trusted {
                    ProjectTrustDecision::Trusted
                } else {
                    ProjectTrustDecision::Untrusted
                },
            )?;
        }
        return Ok(Some(trusted));
    }
    Ok(None)
}

async fn select_project_trust_option(
    cwd: &JsString,
    context: &ProjectTrustContext,
) -> Result<Option<ProjectTrustOption>, TrustError> {
    let options = get_project_trust_options(cwd, true)?;
    let labels: Vec<JsString> = options.iter().map(|option| option.label.clone()).collect();
    let selected = context
        .ui
        .select(&format_project_trust_prompt(cwd), &labels, None)
        .await
        .map_err(TrustError::from)?;
    Ok(selected.and_then(|selected| options.into_iter().find(|option| option.label == selected)))
}

fn save_project_trust_prompt_result(
    trust_store: &ProjectTrustStore,
    result: &ProjectTrustOption,
) -> Result<(), TrustError> {
    if result.updates.is_empty() {
        return Ok(());
    }
    trust_store.set_many(&result.updates)
}
