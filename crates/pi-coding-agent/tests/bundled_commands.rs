//! Behavioral tests for the bundled `loop`, `codex-fast`, and `effort` extensions.

use crate::shared_bundled as bundled;
use crate::shared_extensions as support;
use pi_js_compat::js_json::JsString;

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use bundled::{Harness, HarnessOptions, test_model};
use pi_agent_core::harness::ThinkingLevel;
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::extensions::types::{
    CustomMessageContent, ExtensionEvent, MessageDelivery, NotifyType, SessionShutdownEvent, SessionStartEvent,
    SessionStartReason, SessionTreeEvent, ThinkingLevelSelectEvent,
};
use pi_coding_agent::core::extensions::{Extension, ExtensionRuntime, create_extension_runtime};
use pi_coding_agent::core::system_prompt::BuildSystemPromptOptions;
use pi_js_compat::js_json as json;

async fn load_exit(runtime: &ExtensionRuntime, cwd: &str) -> Extension {
    support::extension(runtime, cwd, "<first-party:exit-command>", |pi| {
        pi_coding_agent::bundled_extensions::exit_command::exit_command_extension(pi).expect("exit command")
    })
    .await
}

async fn load_loop(runtime: &ExtensionRuntime, cwd: &str) -> Extension {
    support::extension(runtime, cwd, "<first-party:loop>", |pi| {
        pi_coding_agent::bundled_extensions::r#loop::loop_extension(pi).expect("loop extension")
    })
    .await
}

async fn load_fast(
    runtime: &ExtensionRuntime,
    cwd: &str,
    authority: &pi_coding_agent::bundled_extensions::codex_fast::FastModeAuthority,
) -> Extension {
    let options = pi_coding_agent::bundled_extensions::codex_fast::CodexFastOptions {
        authority: authority.clone(),
    };
    support::extension(runtime, cwd, "<first-party:codex-fast>", move |pi| {
        pi_coding_agent::bundled_extensions::codex_fast::codex_fast_extension(pi, &options)
            .expect("codex-fast extension")
    })
    .await
}

async fn load_effort(runtime: &ExtensionRuntime, cwd: &str) -> Extension {
    support::extension(runtime, cwd, "<first-party:effort>", |pi| {
        pi_coding_agent::bundled_extensions::effort::effort_extension(pi).expect("effort extension")
    })
    .await
}

async fn build_harness(extension: Extension, runtime: ExtensionRuntime, options: HarnessOptions) -> Harness {
    Harness::new(vec![extension], runtime, options).await
}

fn tool(extension: &Extension, name: &str) -> pi_coding_agent::core::extensions::types::ToolDefinition {
    extension.read().tools.get(name).expect("tool").definition.clone()
}

fn text(result: &pi_agent_core::AgentToolResult) -> JsString {
    let TextOrImageContent::Text(text) = &result.content[0] else {
        panic!("text result");
    };
    text.text.clone()
}

struct ViewedThinkingTarget {
    model: pi_ai::types::Model,
    level: std::sync::Mutex<ThinkingLevel>,
    registry: Arc<pi_coding_agent::core::model_registry::ModelRegistry>,
}

impl pi_coding_agent::core::extensions::types::SessionMutationTarget for ViewedThinkingTarget {
    fn model(&self) -> Option<pi_ai::types::Model> {
        Some(self.model.clone())
    }

    fn thinking_level(&self) -> ThinkingLevel {
        *self.level.lock().unwrap()
    }

    fn set_model(
        &self,
        _model: pi_ai::types::Model,
    ) -> pi_coding_agent::core::extensions::types::BoxFuture<
        'static,
        Result<bool, pi_coding_agent::core::extensions::types::HandlerError>,
    > {
        Box::pin(async { Ok(false) })
    }

    fn set_thinking_level(
        &self,
        level: ThinkingLevel,
    ) -> Result<(), pi_coding_agent::core::extensions::types::HandlerError> {
        *self.level.lock().unwrap() = level;
        Ok(())
    }
}

impl pi_coding_agent::core::extensions::types::ViewedSessionMutationTarget for ViewedThinkingTarget {
    fn cycle_model(
        &self,
        _direction: pi_coding_agent::core::agent_session::CycleDirection,
    ) -> pi_coding_agent::core::extensions::types::BoxFuture<
        'static,
        Result<
            Option<pi_coding_agent::core::agent_session::ModelCycleResult>,
            pi_coding_agent::core::extensions::types::HandlerError,
        >,
    > {
        Box::pin(async { Ok(None) })
    }

    fn cycle_thinking_level(
        &self,
    ) -> Result<Option<ThinkingLevel>, pi_coding_agent::core::extensions::types::HandlerError> {
        Ok(None)
    }

    fn set_model_with_thinking_level(
        &self,
        _model: pi_ai::types::Model,
        _thinking_level: Option<ThinkingLevel>,
    ) -> pi_coding_agent::core::extensions::types::BoxFuture<
        'static,
        Result<bool, pi_coding_agent::core::extensions::types::HandlerError>,
    > {
        Box::pin(async { Ok(false) })
    }

    fn model_registry(&self) -> Arc<pi_coding_agent::core::model_registry::ModelRegistry> {
        Arc::clone(&self.registry)
    }

    fn scoped_models(&self) -> Vec<pi_coding_agent::core::model_resolver::ScopedModel> {
        Vec::new()
    }
}

#[path = "bundled_commands/part_1.rs"]
mod part_1;

#[path = "bundled_commands/part_2.rs"]
mod part_2;

#[path = "bundled_commands/part_3.rs"]
mod part_3;
