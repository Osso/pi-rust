#[path = "../examples/extensions/custom_footer.rs"]
mod example;
use crate::shared_extensions as extension_support;
#[path = "support/extension_examples_a.rs"]
mod harness;
use serde_json::{Value, json};
fn assistant(input: f64, output: f64, cost: f64) -> Value {
    json!({"role":"assistant","content":[],"api":"faux","provider":"faux","model":"faux-1","usage":{"input":input,"output":output,"cacheRead":99,"cacheWrite":88,"totalTokens":input+output+187.0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":cost}},"stopReason":"stop","timestamp":0})
}
#[tokio::test]
async fn reopened_history_contributes_to_footer_usage() {
    let actual = harness::run(
        harness::factory(example::custom_footer_extension),
        &json!({
            "footer":true,
            "savedMessages":[assistant(100.0, 20.0, 0.003)],
            "steps":[{"op":"command","name":"footer"},{"op":"footer","width":80}]
        }),
    )
    .await;
    let rendered = actual["trace"][2][1][0].as_str().unwrap();
    assert!(rendered.contains("↑100 ↓20 $0.003"), "footer: {rendered:?}");
}

// Shared support is compiled once per integration target.
#[path = "support/extensions.rs"]
pub mod shared_extensions;
