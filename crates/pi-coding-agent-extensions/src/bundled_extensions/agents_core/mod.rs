//! Bundled `agents-core` extension
//! (`packages/coding-agent/extensions/agents-core/src`).

use crate::core::extensions::types::{ExtensionApi, HandlerError};
use runtime::MultiAgentExtensionOptions;

mod acp_session;
pub mod agent_model_tool;
pub mod agent_name_tool;
mod attach_session_lookup;
pub mod child_report;
pub mod child_response;
mod child_stall;
pub mod control_runtime;
pub mod descendant_settlement;
pub mod dispatch_runtime;
pub mod end_design_tool;
pub mod lifecycle_runtime;
pub mod mailbox_runtime;
pub mod question_relay_tools;
pub mod registration;
pub mod remote_child_session;
pub mod runtime;
pub mod runtime_utils;
pub mod session_factories;
pub mod session_message_route;
pub mod shared;
pub mod spawn_attach_runtime;
pub mod tool_results;
pub mod viewer;
pub mod wait_runtime;

/// `extensions/agents-core/src/index.ts` default factory.
pub(super) fn agents_core_extension(
    pi: &ExtensionApi,
    options: &MultiAgentExtensionOptions,
) -> Result<(), HandlerError> {
    registration::register_agents_core_tools(pi, options)?;
    agent_name_tool::register_rename_agent_tool(pi)
}
