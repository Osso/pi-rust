#[path = "../examples/extensions/qna.rs"]
mod example;
use crate::shared_extensions as extension_support;
#[path = "support/extension_examples_b.rs"]
mod support;
use pi_coding_agent::core::extensions::*;
use serde_json::{Value, json};
use std::sync::Arc;
fn assistant(content: Value, reason: &str) -> Value {
    json!({"role":"assistant","content":content,"api":"faux","provider":"faux","model":"faux-1","usage":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":reason,"timestamp":0})
}
fn factory() -> ExtensionFactory {
    Arc::new(|api| {
        let result = example::qna_extension(api);
        Box::pin(async move { result })
    })
}
#[tokio::test]
async fn reopened_history_supplies_the_answer_for_question_extraction() {
    let questions = "Q: Which database?\nA: ";
    let mut request = json!({
        "savedMessages":[assistant(json!([{"type":"text","text":"Which database?"}]), "stop")],
        "modelFixture":{"provider":"qna-reopened-faux","id":"qna-reopened","content":[{"type":"text","text":questions}]},
        "cases":[{"event":"command","name":"qna"}]
    });
    let actual = support::run("qna", factory(), &mut request).await;
    let calls = actual["modelCalls"].as_array().unwrap();
    let ui = actual["cases"][0]["ui"].as_array().unwrap();
    assert_eq!(calls.len(), 1, "Q&A UI: {ui:?}");
    assert_eq!(
        calls[0]["context"]["messages"][0]["content"],
        json!([{"type":"text","text":"Which database?"}])
    );
    assert!(
        ui.ends_with(&[
            json!(["editorText", questions]),
            json!(["notify", "Questions loaded. Edit and submit when ready.", "info"])
        ]),
        "Q&A UI: {ui:?}"
    );
}

// Shared support is compiled once per integration target.
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
#[path = "support/ui_thread.rs"]
pub mod shared_ui_thread;
