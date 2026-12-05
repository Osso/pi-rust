use pi_coding_agent::core::source_info::{SyntheticSourceInfoOptions, create_synthetic_source_info};
use pi_js_compat::js_json::JsString;

#[test]
fn source_metadata_retains_native_path_identity() {
    let path = JsString::from("/skills/") + JsString::from_utf16(vec![0xd800]) + "/SKILL.md";
    let base = JsString::from("/skills/") + JsString::from_utf16(vec![0xd800]);
    let source = create_synthetic_source_info(
        &path,
        &SyntheticSourceInfoOptions {
            source: "local".into(),
            scope: None,
            origin: None,
            base_dir: Some(base.clone()),
        },
    );
    assert_eq!(source.path, path);
    assert_eq!(source.base_dir, Some(base));
}
