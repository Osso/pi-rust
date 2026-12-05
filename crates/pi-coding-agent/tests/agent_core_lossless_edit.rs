use pi_coding_agent::core::tools::edit_primitives::{
    Edit, apply_edits_to_normalized_content, generate_diff_string, generate_unified_patch,
};
use pi_js_compat::js_json::JsString;

#[test]
fn an_edit_can_match_one_utf16_unit_inside_a_valid_surrogate_pair() {
    let content = JsString::from("😀");
    let edits = [Edit {
        old_text: JsString::from_utf16(vec![0xde00]),
        new_text: JsString::from("x"),
    }];
    let path = JsString::from("file");
    let result = apply_edits_to_normalized_content(&content, &edits, &path).unwrap();
    assert_eq!(result.new_content.units(), &[0xd83d, 0x78]);
    let diff = generate_diff_string(&result.base_content, &result.new_content, 4);
    assert!(diff.diff.contains(JsString::from_utf16(vec![0xd83d])));
    let patch = generate_unified_patch(&path, &result.base_content, &result.new_content, 4);
    assert!(patch.contains(JsString::from_utf16(vec![0xd83d])));
}

#[test]
fn raw_new_text_and_path_reach_diff_and_errors_without_utf8_projection() {
    let path = JsString::from_utf16(vec![0xdfff]);
    let replacement = JsString::from_utf16(vec![0xd800]);
    let edits = [Edit {
        old_text: "old".into(),
        new_text: replacement.clone(),
    }];
    let result = apply_edits_to_normalized_content(JsString::from("old"), &edits, &path).unwrap();
    assert_eq!(result.new_content, replacement);
    let missing = [Edit {
        old_text: "missing".into(),
        new_text: "replacement".into(),
    }];
    let error = apply_edits_to_normalized_content(JsString::from("old"), &missing, &path).unwrap_err();
    assert!(error.message.contains(&path));
}
