//! Rust port of `packages/agent-core`.
//!
//! The crate root mirrors `packages/agent-core/src/index.ts`. See
//! `docs/porting/traceability/agent-index.md` for the export map.

pub mod agent;
pub mod harness;

pub use harness::session::uuid::uuidv7;

pub use agent::types::*;
pub use agent::{
    Agent, AgentEventSink, AgentEventStream, AgentInitialState, AgentListener, AgentOptions, ContinueOptions,
    PrepareNextTurnSignalHook, PromptInput, STEERING_INTERRUPTION_NOTE, agent_loop, agent_loop_continue,
    is_tool_result_text_too_large, restored_pending_tool_message, run_agent_loop, run_agent_loop_continue,
};
pub use harness::compaction::{calculate_context_tokens, estimate_context_tokens, estimate_tokens};
pub use harness::messages::*;
pub use harness::skills::*;
pub use harness::types::*;
pub use harness::utils::*;
