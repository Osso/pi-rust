//! Bundled `mcp-servers` extension: registers the tools of the MCP servers listed in the global
//! `mcpServers` setting in ordinary sessions with network access.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pi_ai::request::Fetch;
use pi_js_compat::js_json::JsString;
use serde_json::Value;

use crate::core::extensions::types::{
    BoxFuture, ExtensionApi, ExtensionContext, HandlerError, NotifyType, SessionStartEvent,
};
use crate::core::settings_manager::Settings;
use crate::core::tools::mcp::discover_tools;

/// One `mcpServers.<name>` entry. The token stays in an owner-private file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: String,
    pub url: String,
    pub token_file: PathBuf,
}

/// Reads `mcpServers` from the global settings; each entry is valid or carries its error.
pub fn read_mcp_server_configs(global: &Settings) -> Vec<Result<McpServerConfig, String>> {
    let Some(servers) = global.get("mcpServers") else {
        return Vec::new();
    };
    let servers = servers.to_serde().unwrap_or(Value::Null);
    let Some(servers) = servers.as_object() else {
        return vec![Err("mcpServers setting must be an object".to_owned())];
    };
    servers
        .iter()
        .map(|(name, entry)| parse_server_entry(name, entry))
        .collect()
}

fn parse_server_entry(name: &str, entry: &Value) -> Result<McpServerConfig, String> {
    let is_valid_name = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !is_valid_name {
        return Err(format!(
            "mcpServers.{name}: name must use only letters, digits, '_' or '-'"
        ));
    }
    let url = entry["url"].as_str().unwrap_or_default();
    if !url.starts_with("https://") {
        return Err(format!("mcpServers.{name}.url must be an https:// URL"));
    }
    let token_file = PathBuf::from(entry["tokenFile"].as_str().unwrap_or_default());
    if !token_file.is_absolute() {
        return Err(format!("mcpServers.{name}.tokenFile must be an absolute path"));
    }
    Ok(McpServerConfig {
        name: name.to_owned(),
        url: url.to_owned(),
        token_file,
    })
}

/// Reads the bearer token from a file only its owner can access.
pub fn read_token_file(path: &Path) -> Result<String, String> {
    let display = path.display();
    let metadata = std::fs::metadata(path).map_err(|error| format!("cannot read token file {display}: {error}"))?;
    ensure_owner_private(&metadata, path)?;
    let token = std::fs::read_to_string(path).map_err(|error| format!("cannot read token file {display}: {error}"))?;
    let token = token.trim();
    if token.is_empty() {
        return Err(format!("token file {display} is empty"));
    }
    Ok(token.to_owned())
}

#[cfg(unix)]
fn ensure_owner_private(metadata: &std::fs::Metadata, path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    if metadata.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "token file {} must be private to its owner (chmod 600)",
            path.display()
        ));
    }
    Ok(())
}

/// Windows has no mode bits; files under the user's profile inherit its owner-only ACL.
#[cfg(windows)]
fn ensure_owner_private(_metadata: &std::fs::Metadata, _path: &Path) -> Result<(), String> {
    Ok(())
}

pub fn mcp_servers_extension(pi: &ExtensionApi, fetch: Option<Arc<dyn Fetch>>) -> Result<(), HandlerError> {
    let pi_for_start = pi.clone();
    pi.on_session_start(
        move |_event: SessionStartEvent,
              ctx: ExtensionContext|
              -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let pi = pi_for_start.clone();
            let fetch = fetch.clone().unwrap_or_else(pi_ai::http::global_fetch);
            Box::pin(async move {
                if ctx.is_network_disabled()? || ctx.is_child_agent_runtime()? {
                    return Ok(None);
                }
                let Some(settings) = ctx.settings_manager()? else {
                    return Ok(None);
                };
                let global = settings
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get_global_settings();
                for config in read_mcp_server_configs(&global) {
                    let (pi, ctx, fetch) = (pi.clone(), ctx.clone(), Arc::clone(&fetch));
                    // Discovery runs in the background so a slow server does not delay startup.
                    tokio::spawn(async move { register_server_tools(&pi, &ctx, config, fetch).await });
                }
                Ok(None)
            })
        },
    )
    .map_err(HandlerError::new)
}

async fn register_server_tools(
    pi: &ExtensionApi,
    ctx: &ExtensionContext,
    config: Result<McpServerConfig, String>,
    fetch: Arc<dyn Fetch>,
) {
    let outcome = async {
        let config = config?;
        let token = read_token_file(&config.token_file)?;
        let discovery = discover_tools(&config.name, &config.url, &token, fetch).await?;
        let count = discovery.tools.len();
        for tool in discovery.tools {
            pi.register_tool(tool).map_err(|error| error.to_string())?;
        }
        Ok::<_, String>((config.name, count, discovery.skipped))
    }
    .await;
    let (message, kind) = match outcome {
        Ok((name, count, skipped)) if skipped.is_empty() => {
            (format!("MCP server {name}: {count} tools"), NotifyType::Info)
        }
        Ok((name, count, skipped)) => (
            format!("MCP server {name}: {count} tools; skipped {}", skipped.join("; ")),
            NotifyType::Warning,
        ),
        Err(error) => (format!("MCP: {error}"), NotifyType::Warning),
    };
    let notified = ctx.ui().and_then(|ui| {
        ui.notify(&JsString::from(message.as_str()), Some(kind))
            .map_err(HandlerError::from)
    });
    if let Err(error) = notified {
        crate::utils::uncaught::throw_uncaught(crate::utils::uncaught::ERROR, error.message);
    }
}

#[cfg(test)]
mod tests;
