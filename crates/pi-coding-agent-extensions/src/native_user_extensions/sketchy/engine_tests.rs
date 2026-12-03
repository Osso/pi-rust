use super::*;
use serde_json::json;
use std::path::Path;

fn reference_engine() -> Engine {
    Engine::with_root(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/sketchy-reference/engine"))
}

#[tokio::test]
#[ignore = "requires the separately built pinned Sketchy reference checkout"]
async fn real_engine_render_patch_and_search() {
    let engine = reference_engine();
    let before = engine
        .render(
            "title Before\na One\nb Two\na -> b next\nstep Start: Follow the arrow | a b a->b",
            None,
        )
        .await
        .unwrap();
    assert_eq!(before.title.as_deref(), Some("Before"));
    assert_eq!(before.summary, "2 nodes, 1 edge, 1 step");
    assert_eq!(before.steps, 1);
    assert_eq!(before.scene["nodes"][0]["label"], "One");
    assert!(before.layout["positions"]["a"]["x"].is_number());
    assert!(before.html.contains("id=\"sketchy-scene\""));
    let patched = engine
        .patch(
            &before.scene,
            Some(&before.layout),
            "title After\nb Updated\nc Three\nb -> c\nremove steps",
        )
        .await
        .unwrap();
    assert_eq!(patched.title.as_deref(), Some("After"));
    assert_eq!(patched.steps, 0);
    assert_eq!(patched.summary, "3 nodes, 2 edges");
    assert_eq!(patched.scene["nodes"][1]["label"], "Updated");
    assert_eq!(patched.layout["direction"], before.layout["direction"]);

    let error = engine
        .patch(&before.scene, Some(&before.layout), "remove nowhere")
        .await
        .err()
        .unwrap();
    assert_eq!(error.message, "There is nothing called \"nowhere\" to remove.");
    assert!(error.layout.is_none());
    assert_eq!(before.scene["nodes"][1]["label"], "Two");

    let detail = engine.search(" arduino-uno ").await.unwrap();
    assert_eq!(detail.details, json!({"type":"arduino-uno"}));
    assert!(detail.text.contains("Pins:"));
    assert!(detail.text.contains("13 (spi SCK)"));
    let absent = engine.search("frobnicationxyz").await.unwrap();
    assert_eq!(absent.details, json!({"count":0}));
    assert_eq!(
        absent.text,
        "No parts match \"frobnicationxyz\". Draw it as a box instead."
    );
}

#[tokio::test]
#[ignore = "requires the separately built pinned Sketchy reference checkout"]
async fn pinned_prompt_descriptions_match_engine_exports() {
    let engine = reference_engine();
    let descriptions: Value = engine.invoke(&Request::Describe).await.unwrap();
    assert_eq!(
        descriptions,
        json!({
            "COMPACT_INSTRUCTIONS": COMPACT_INSTRUCTIONS,
            "COMPACT_SYNTAX": COMPACT_SYNTAX,
            "EDIT_SYNTAX": EDIT_SYNTAX,
        })
    );
}

#[tokio::test]
#[ignore = "requires the separately built pinned Sketchy reference checkout"]
async fn template_failure_advances_layout_and_remains_cached() {
    let reference = reference_engine();
    let root = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(reference.root.join("dist"), root.path().join("dist")).unwrap();
    let engine = Engine::with_root(root.path().to_path_buf());
    let source = "a One\nb Two\na -> b";
    let first = engine.render(source, None).await.unwrap_err();
    assert!(first.message.contains("standalone.html"));
    let layout = first.layout.unwrap();
    assert!(layout["positions"]["a"]["x"].is_number());

    std::os::unix::fs::symlink(reference.root.join("build"), root.path().join("build")).unwrap();
    let cached_failure = engine.render(source, Some(&layout)).await.unwrap_err();
    assert_eq!(cached_failure.message, first.message);
    assert!(cached_failure.layout.is_some());

    let fresh = Engine::with_root(root.path().to_path_buf());
    assert!(fresh.render(source, Some(&layout)).await.is_ok());
    fresh.close().await;
    engine.close().await;
}

#[tokio::test]
async fn output_bound_rejects_extra_bytes() {
    let error = read_bounded(&b"abcd"[..], 3).await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(read_bounded(&b"abc"[..], 3).await.unwrap(), b"abc");
}

#[tokio::test]
async fn missing_engine_reports_failure_and_does_not_succeed() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::with_root(dir.path().to_path_buf());
    let error = engine.render("a A", None).await.err().unwrap();
    assert!(error.message.contains("Cannot find module"));
    assert!(error.layout.is_none());
}
