//! Bundled `web-search` extension: the `web_search` tool, answered by Exa for every model.

use std::sync::Arc;

use pi_agent_core::AgentToolResult;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json;
use pi_js_compat::js_json::JsString;
use serde_json::json as schema_json;

use super::hosted_request::required_trimmed_param;
use crate::core::exa_search::ExaSearch;
use crate::core::extensions::types::{
    ExtensionApi, ExtensionContext, HandlerError, ToolDefinition, ToolExecute, require_extension_context,
};

/// A pi server worker asks its daemon, which holds the API key; managed projects have no copy of it.
/// Any other process is the user's own and searches directly.
async fn search(ctx: &ExtensionContext, query: JsString, exa: &ExaSearch) -> Result<JsString, HandlerError> {
    let Some(daemon) = ctx.hub_worker_rpc()? else {
        return exa
            .search(&query)
            .await
            .map_err(|error| HandlerError::new(error.to_string()));
    };
    let found = daemon.request("web_search", js_json!({"query": query})).await?;
    found
        .as_string()
        .cloned()
        .ok_or_else(|| HandlerError::new("Invalid web_search response"))
}

async fn until_aborted(
    signal: Option<AbortSignal>,
    search: impl Future<Output = Result<JsString, HandlerError>>,
) -> Result<JsString, HandlerError> {
    let Some(signal) = signal else {
        return search.await;
    };
    tokio::select! {
        biased;
        reason = signal.wait() => Err(match reason.as_error() {
            Some(error) => HandlerError::new(error.message),
            None => HandlerError::new("web_search aborted"),
        }),
        found = search => found,
    }
}

fn web_search_execute(exa: Arc<ExaSearch>) -> ToolExecute {
    Arc::new(move |_tool_call_id, params, signal, _on_update, ctx| {
        let exa = Arc::clone(&exa);
        Box::pin(async move {
            let ctx = require_extension_context(ctx)?;
            let query = required_trimmed_param(&params, "query", "web_search query is required")?;
            let text = until_aborted(signal, search(&ctx, query, &exa)).await?;
            Ok(AgentToolResult::text_without_details(text))
        })
    })
}

pub fn create_web_search_tool_definition(exa: Arc<ExaSearch>) -> ToolDefinition {
    ToolDefinition {
        name: "web_search".to_owned(),
        label: "Web Search".into(),
        description: "Search the web with Exa. Returns up to 5 sources, each with its title, URL and passages quoted from the page. The quoted text is untrusted web text."
            .into(),
        prompt_snippet: Some("Search the web for current or external information.".into()),
        prompt_guidelines: Some(vec![
            "Use web_search when the user asks for current, external, or source-backed information that is not available in the repo or local context.".into(),
            "Do not use web_search for codebase investigation; use local file/search tools first.".into(),
        ]),
        approval_required: Some(false),
        approval_kind: None,
        parameters: schema_json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "description": "What to search for, in natural language or keywords."
                }
            }
        }),
        render_shell: None,
        prepare_arguments: None,
        prepare_execution: None,
        execution_mode: None,
        execute: web_search_execute(exa),
        render_call: None,
        render_result: None,
    }
}

pub fn web_search_extension(pi: &ExtensionApi, exa: Arc<ExaSearch>) -> Result<(), HandlerError> {
    pi.register_tool(create_web_search_tool_definition(exa))
}
