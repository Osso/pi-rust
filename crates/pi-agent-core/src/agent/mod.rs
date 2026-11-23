//! Port of the core of `packages/agent-core`.

pub mod agent_loop;
pub mod proxy;
#[path = "agent.rs"]
pub mod runtime;
mod steering_interruption;
mod stream_fn;
mod tool_result_cap;
pub mod types;

pub use agent_loop::{
    AgentEventSink, AgentEventStream, agent_loop, agent_loop_continue, restored_pending_tool_message, run_agent_loop,
    run_agent_loop_continue,
};
pub use proxy::{ProxyAssistantMessageEvent, ProxyStreamOptions, stream_proxy};
pub use runtime::{
    Agent, AgentInitialState, AgentListener, AgentMessageIdentity, AgentOptions, AgentStateIdentity, ContinueOptions,
    PrepareNextTurnSignalHook, PromptInput,
};
pub use steering_interruption::STEERING_INTERRUPTION_NOTE;
pub use tool_result_cap::is_tool_result_text_too_large;
pub use types::{
    AfterToolCallContext, AfterToolCallHook, AfterToolCallResult, AgentContext, AgentError, AgentEvent,
    AgentLoopConfig, AgentLoopTurnUpdate, AgentMessage, AgentState, AgentTool, AgentToolCall,
    AgentToolExecutionContext, AgentToolResult, AgentToolUpdateCallback, BeforeToolCallContext, BeforeToolCallHook,
    BeforeToolCallResult, ConvertToLlm, GetApiKey, MessageQueueHook, PrepareNextTurnContext, PrepareNextTurnHook,
    QueueMode, ShouldStopAfterTurnContext, ShouldStopAfterTurnHook, StreamFn, ThinkingLevel, ToolError,
    ToolExecutionMode, TransformContext, reasoning_for,
};
