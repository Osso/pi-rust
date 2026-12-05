#[path = "../examples/extensions/space_invaders.rs"]
mod example;
#[path = "support/extension_space_invaders.rs"]
mod support;

use pi_coding_agent::core::extensions::ExtensionFactory;
use serde_json::{Value, json};
use std::sync::Arc;

fn factory() -> ExtensionFactory {
    Arc::new(|api| {
        let result = example::space_invaders_extension_with_random(api, Arc::new(|| 0.5));
        Box::pin(async move { result })
    })
}

fn saved_state() -> Value {
    json!({"player":{"x":30,"lives":3},"aliens":[{"x":4,"y":2,"type":2,"alive":true}],"alienDirection":1,"alienMoveCounter":0,"alienMoveDelay":18,"alienDropping":false,"bullets":[],"shields":[],"score":0,"highScore":40,"level":1,"gameOver":false,"victory":false,"alienShootCounter":0})
}

fn has_frame(result: &Value, text: &str) -> bool {
    result["trace"].as_array().unwrap().iter().any(|event| {
        event[0] == "render"
            && event[2].as_array().unwrap().iter().any(|line| {
                pi_tui::utils::strip_terminal_sequences(pi_js_compat::js_json::JsString::from(line.as_str().unwrap()))
                    .contains(text)
            })
    })
}

#[tokio::test]
async fn gap_interactive_space_invaders_requires_interactive_mode() {
    let default: ExtensionFactory = Arc::new(|api| {
        let result = example::space_invaders_extension(api);
        Box::pin(async move { result })
    });
    let actual = support::run_game(default, json!({"commands":[{"mode":"rpc"}]})).await;
    assert_eq!(actual["metadata"], json!([["invaders", "Play Space Invaders!"]]));
    assert_eq!(
        actual["trace"],
        json!([["notify", "Space Invaders requires interactive mode", "error"]])
    );
}

#[tokio::test(start_paused = true)]
async fn gap_interactive_space_invaders_held_movement_fire_release_and_save() {
    let result = support::run_game(
        factory(),
        json!({
            "entries":[{"customType":"space-invaders-save","data":saved_state()}],
            "commands":[{"widths":[90],"steps":[
                {"op":"key","key":"x"},{"op":"key","key":"a"},{"op":"key","key":" "},
                {"op":"ticks","count":2,"ms":50},{"op":"key","key":"\x1b[97;1:3u"},{"op":"key","key":"\x1b[32;1:3u"},
                {"op":"ticks","count":8,"ms":50},{"op":"key","key":"\x1b"}
            ]}]
        }),
    )
    .await;
    assert!(has_frame(&result, "PAUSED"));
    assert!(has_frame(&result, "SPACE INVADERS │ Score: 0 │ Hi: 40 │ Lv: 1 │ ♥♥♥"));
    let saved = &result["entries"][1]["data"];
    assert_eq!(saved["player"], json!({"x":29,"lives":3}));
    assert_eq!(saved["bullets"], json!([{"x":30,"y":11,"direction":-1}]));
    assert_eq!(saved["alienShootCounter"], 10);
}

#[tokio::test(start_paused = true)]
async fn gap_interactive_space_invaders_collision_score_restart_and_dispose() {
    let mut state = saved_state();
    state["bullets"] = json!([{"x":4,"y":3,"direction":-1}]);
    state["highScore"] = json!(20);
    let result = support::run_game(
        factory(),
        json!({
            "entries":[{"customType":"space-invaders-save","data":state}],
            "commands":[{"widths":[90],"steps":[
                {"op":"key","key":"x"},{"op":"ticks","count":1,"ms":50},
                {"op":"key","key":"R"},{"op":"ticks","count":1,"ms":50},{"op":"key","key":"\x1b"}
            ]}]
        }),
    )
    .await;
    assert!(has_frame(&result, "VICTORY! Press R for level 2"));
    assert!(has_frame(&result, "Score: 30 │ Hi: 30 │ Lv: 1"));
    assert_eq!(result["entries"][2]["data"]["level"], 2);
    assert_eq!(result["entries"][2]["data"]["score"], 0);
    assert_eq!(result["entries"][2]["data"]["highScore"], 30);
    let disposed = support::run_game(factory(), json!({"commands":[{"widths":[90],"disposeRunning":true,"steps":[{"op":"key","key":"a"},{"op":"ticks","count":2,"ms":50}]}]})).await;
    assert!(disposed["entries"].as_array().unwrap().is_empty());
}
