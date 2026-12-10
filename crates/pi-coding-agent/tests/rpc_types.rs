use pi_agent_core::harness::ThinkingLevel;
use pi_ai::types::{ImageContent, Modality, Model, ModelCost, ProviderId};
use pi_coding_agent::core::agent_session::CycleDirection;
use pi_coding_agent::core::source_info::{SourceInfo, SourceOrigin, SourceScope};
use pi_coding_agent::modes::rpc::{
    ExtensionUiRequestTag, ExtensionUiResponseTag, NotifyType, QueueMode, RpcCommand, RpcCommandBody,
    RpcExtensionUiRequest, RpcExtensionUiRequestPayload, RpcExtensionUiResponse, RpcExtensionUiResponsePayload,
    RpcResponse, RpcSessionState, RpcSlashCommand, RpcSlashCommandSource, StreamingBehavior, WidgetPlacement,
};
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use serde_json::{Value, json};

fn parse(line: &str) -> RpcCommand {
    serde_json::from_str(line).expect("command line must parse")
}

fn serialize_command(body: RpcCommandBody, id: Option<&str>) -> String {
    serde_json::to_string(&RpcCommand::new(body, id.map(JsString::from))).expect("command must serialize")
}

fn source_info() -> SourceInfo {
    SourceInfo {
        path: JsString::from("/tmp/command.ts"),
        source: JsString::from("test"),
        scope: SourceScope::Project,
        origin: SourceOrigin::TopLevel,
        base_dir: None,
    }
}

fn model() -> Model {
    Model {
        properties: Default::default(),
        id: "claude-sonnet-4-5".to_owned(),
        name: "Claude Sonnet 4.5".into(),
        api: "anthropic-messages".to_owned(),
        provider: ProviderId::from("anthropic"),
        base_url: JsString::from("https://api.anthropic.com"),
        reasoning: true,
        thinking_level_map: None,
        input: vec![Modality::Text],
        cost: ModelCost {
            properties: Default::default(),
            rates: pi_ai::types::ModelCostRates {
                input: 3.0,
                output: 15.0,
                cache_read: 0.3,
                cache_write: 3.75,
            },
        },
        context_window: 200_000.0,
        auto_compaction_threshold: None,
        max_tokens: 64_000.0,
        headers: None,
        compat: None,
    }
}

#[path = "rpc_types/part_1.rs"]
mod part_1;

#[path = "rpc_types/part_2.rs"]
mod part_2;
