//! Filter discovered skills, then append a synthetic SDK skill.
mod error;
mod resources;
use pi_coding_agent::core::{
    agent_session::AgentSession,
    resource_loader::{DefaultResourceLoader, ResourceLoader},
    sdk::{CreateAgentSessionOptions, create_agent_session},
    session_manager::SessionManager,
    skills::Skill,
    source_info::{SyntheticSourceInfoOptions, create_synthetic_source_info},
};
use pi_js_compat::js_json::JsString;
use std::io::Write;
use std::sync::Arc;

pub async fn run(
    mut options: CreateAgentSessionOptions,
    mut output: impl Write + Send + 'static,
    colors: bool,
) -> Result<AgentSession, pi_ai::request::CallbackError> {
    let mut loader_options = resources::options(&options)?;
    loader_options.skills_override = Some(Arc::new(|mut current| {
        current
            .skills
            .retain(|skill| skill.name.contains("browser") || skill.name.contains("search"));
        current.skills.push(Skill {
            name: "my-skill".into(),
            description: "Custom project instructions".into(),
            file_path: "/virtual/SKILL.md".into(),
            base_dir: "/virtual".into(),
            source_info: create_synthetic_source_info(
                &JsString::from("/virtual/SKILL.md"),
                &SyntheticSourceInfoOptions {
                    source: "sdk".into(),
                    scope: None,
                    origin: None,
                    base_dir: None,
                },
            ),
            disable_model_invocation: false,
        });
        current
    }));
    let loader = Arc::new(DefaultResourceLoader::new(loader_options)?);
    loader.reload().await?;
    report_discovered_skills(&loader, &mut output, colors)?;
    options.resource_loader = Some(loader);
    options.session_manager =
        Some(SessionManager::in_memory(options.cwd.as_ref(), None).map_err(pi_ai::request::CallbackError::from)?);
    let session = create_agent_session(options).await?.session;
    writeln!(output, "Session created with filtered skills").map_err(|e| JsString::from(e.to_string()))?;
    session.dispose();
    Ok(session)
}
fn report_discovered_skills(
    loader: &DefaultResourceLoader,
    output: &mut impl Write,
    colors: bool,
) -> Result<(), JsString> {
    let discovered = loader.get_skills();
    let names: Vec<_> = discovered.skills.iter().map(|skill| &skill.name).collect();
    writeln!(
        output,
        "Discovered skills: {}",
        pi_js_compat::js_json::encode_node_utf8(&pi_js_compat::node_fs::inspect_console_value_with_colors(
            &pi_js_compat::js_json::to_value(&names).map_err(|error| JsString::from(error.to_string()))?,
            colors,
        ))
    )
    .map_err(|e| JsString::from(e.to_string()))?;
    if !discovered.diagnostics.is_empty() {
        writeln!(
            output,
            "Warnings: {}",
            pi_js_compat::js_json::encode_node_utf8(&pi_js_compat::node_fs::inspect_console_value_with_colors(
                &pi_js_compat::js_json::to_value(&discovered.diagnostics)
                    .map_err(|error| JsString::from(error.to_string()))?,
                colors,
            ))
        )
        .map_err(|e| JsString::from(e.to_string()))?;
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
pub async fn main() -> Result<(), error::ExampleError> {
    run(
        CreateAgentSessionOptions::default(),
        std::io::stdout(),
        pi_js_compat::node_tty::stdout_should_colorize(),
    )
    .await
    .map(|_| ())
    .map_err(error::ExampleError::new)
}
