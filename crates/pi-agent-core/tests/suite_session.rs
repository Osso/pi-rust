// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

#[path = "agent_tool_execution_context.rs"]
pub mod agent_tool_execution_context;
#[path = "compaction.rs"]
pub mod compaction;
#[path = "compaction_details.rs"]
pub mod compaction_details;
#[path = "compaction_errors.rs"]
pub mod compaction_errors;
#[path = "compaction_settings.rs"]
pub mod compaction_settings;
#[path = "compaction_utils.rs"]
pub mod compaction_utils;
#[path = "context_usage_estimate.rs"]
pub mod context_usage_estimate;
#[path = "repin_tree_session.rs"]
pub mod repin_tree_session;
