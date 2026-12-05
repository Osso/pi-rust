use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
#[path = "../examples/sdk/02_custom_model.rs"]
pub mod example;
use crate::shared_scripted_registry as scripted_registry;
#[path = "support/sdk_examples.rs"]
mod support;

#[tokio::test]
async fn streaming_stops_after_first_writer_error() {
    use pi_ai::providers::faux::{
        FauxAssistantMessageOptions, FauxResponseStep, RegisterFauxProviderOptions, faux_assistant_message,
        faux_provider, faux_text, faux_tool_call,
    };
    use std::sync::{Arc, Mutex};
    struct FailDeltas(Arc<Mutex<Vec<String>>>);
    impl std::io::Write for FailDeltas {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let text = String::from_utf8_lossy(bytes).to_string();
            if text == "first" || text == "second" {
                self.0.lock().unwrap().push(text.clone());
                return Err(std::io::Error::other(format!("{text} failure")));
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (_home, mut options, _requests) = support::fixture().await;
    let faux = faux_provider(RegisterFauxProviderOptions::default());
    options.model = faux.get_model(None);
    scripted_registry::register_scripted_provider(options.model_registry.as_ref().unwrap(), Arc::clone(&faux.provider));
    faux.set_responses(vec![FauxResponseStep::Message(Box::new(faux_assistant_message(
        vec![
            faux_text("first"),
            faux_text("second"),
            faux_tool_call(
                "end_turn",
                serde_json::Map::from_iter([("reason".into(), serde_json::json!("done"))])
                    .into_iter()
                    .map(|(key, value)| (JsString::from(key), JsValue::from(value)))
                    .collect::<pi_js_compat::js_json::JsObject>(),
                Some("done".into()),
            ),
        ],
        FauxAssistantMessageOptions::default(),
    )))]);
    let writes = Arc::new(Mutex::new(Vec::new()));
    let error = example::run(options, FailDeltas(Arc::clone(&writes)), false)
        .await
        .unwrap_err();
    assert_eq!(error.message, "first failure");
    assert_eq!(*writes.lock().unwrap(), ["first"]);
}

#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
