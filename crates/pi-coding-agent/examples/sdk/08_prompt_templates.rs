//! Append a synthetic deploy template to normal prompt discovery.
mod error;
mod resources;
use pi_coding_agent::core::{
    agent_session::AgentSession,
    prompt_templates::PromptTemplate,
    resource_loader::{DefaultResourceLoader, ResourceLoader},
    sdk::{CreateAgentSessionOptions, create_agent_session},
    session_manager::SessionManager,
    source_info::{SyntheticSourceInfoOptions, create_synthetic_source_info},
};
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use std::io::Write;
use std::sync::Arc;

pub async fn run(
    mut options: CreateAgentSessionOptions,
    mut output: impl Write,
) -> Result<(Vec<PromptTemplate>, AgentSession), pi_ai::request::CallbackError> {
    let mut loader_options = resources::options(&options)?;
    loader_options.prompts_override = Some(Arc::new(|mut current| {
        current.prompts.push(deploy_template());
        current
    }));
    let loader = Arc::new(DefaultResourceLoader::new(loader_options)?);
    loader.reload().await?;
    let discovered = loader.get_prompts().prompts;
    list_templates(&mut output, &discovered)?;
    options.resource_loader = Some(loader);
    options.session_manager =
        Some(SessionManager::in_memory(options.cwd.as_ref(), None).map_err(pi_ai::request::CallbackError::from)?);
    let session = create_agent_session(options).await?.session;
    // Preserve the source's double-counted inline template in the printed label.
    writeln!(output, "Session created with {} prompt templates", discovered.len() + 1)
        .map_err(|e| JsString::from(e.to_string()))?;
    session.dispose();
    Ok((discovered, session))
}
fn deploy_template() -> PromptTemplate {
    PromptTemplate {
        name: "deploy".into(),
        description: "Deploy the application".into(),
        file_path: "/virtual/prompts/deploy.md".into(),
        argument_hint: None,
        source_info: create_synthetic_source_info(
            &JsString::from("/virtual/prompts/deploy.md"),
            &SyntheticSourceInfoOptions {
                source: "sdk".into(),
                scope: None,
                origin: None,
                base_dir: None,
            },
        ),
        content: "# Deploy Instructions\n\n1. Build: npm run build\n2. Test: npm test\n3. Deploy: npm run deploy"
            .into(),
    }
}
fn list_templates(output: &mut impl Write, discovered: &[PromptTemplate]) -> Result<(), JsString> {
    writeln!(output, "Discovered prompt templates:").map_err(|e| JsString::from(e.to_string()))?;
    for template in discovered {
        writeln!(
            output,
            "  /{}: {}",
            encode_node_utf8(&template.name),
            encode_node_utf8(&template.description)
        )
        .map_err(|e| JsString::from(e.to_string()))?;
    }
    Ok(())
}
#[tokio::main(flavor = "current_thread")]
pub async fn main() -> Result<(), error::ExampleError> {
    run(CreateAgentSessionOptions::default(), std::io::stdout())
        .await
        .map(|_| ())
        .map_err(error::ExampleError::new)
}
