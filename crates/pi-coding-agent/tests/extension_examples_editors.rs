#[path = "../examples/extensions/editor_composition.rs"]
mod editor_composition;
#[path = "../examples/extensions/modal_editor.rs"]
mod modal_editor;
#[path = "support/extension_examples_editors.rs"]
mod support;
use pi_coding_agent::core::extensions::*;
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn modal_editor_inherited_names_insert_text_without_leaving_normal_mode() {
    let factory: ExtensionFactory = Arc::new(|api| {
        let result = modal_editor::modal_editor_extension(api);
        Box::pin(async move { result })
    });
    let actual = support::native(
        "modal-editor",
        factory,
        json!({"widths":[70],"steps":[
            {"input":"\u{1b}"},{"input":"constructor"},{"input":"toString"}
        ]}),
    )
    .await;
    let frames = actual["renders"].as_array().unwrap();
    assert_eq!(frames[2]["text"], "constructor");
    assert_eq!(frames[3]["text"], "constructortoString");
    for frame in &frames[1..] {
        assert!(
            frame["lines"][0]
                .as_array()
                .unwrap()
                .iter()
                .any(|line| line.as_str().unwrap().contains(" NORMAL "))
        );
    }
}
