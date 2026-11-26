use pi_js_compat::js_json::JsString;
use std::fmt::Debug;

use pi_coding_agent::core::tools::edit_primitives::{AffectedLineGroup, AppliedEditsResult};

fn assert_debug<T: Debug>(_: &T) {}

#[test]
fn applied_edits_result_preserves_required_fields_and_debug() {
    let result = AppliedEditsResult {
        base_content: JsString::from("before"),
        new_content: JsString::from("after"),
        affected_line_groups: vec![AffectedLineGroup {
            start_line: 1,
            end_line: 2,
            edited_content: JsString::from("after\n"),
            preserves_final_ending: true,
        }],
    };

    assert_eq!(result.base_content, "before");
    assert_eq!(result.new_content, "after");
    assert_eq!(result.affected_line_groups[0].start_line, 1);
    assert_eq!(result.affected_line_groups[0].end_line, 2);
    assert_eq!(result.affected_line_groups[0].edited_content, "after\n");
    assert!(result.affected_line_groups[0].preserves_final_ending);
    assert_debug(&result);
}

#[test]
fn applied_edits_result_preserves_empty_unicode_and_control_strings() {
    let result = AppliedEditsResult {
        base_content: JsString::from("\0旧\n\r\n🙂"),
        new_content: JsString::from(""),
        affected_line_groups: Vec::new(),
    };

    assert_eq!(result.base_content, "\0旧\n\r\n🙂");
    assert_eq!(result.new_content, "");
}

#[test]
fn applied_edits_result_fields_are_publicly_mutable() {
    let mut result = AppliedEditsResult {
        base_content: JsString::from("before"),
        new_content: JsString::from("after"),
        affected_line_groups: Vec::new(),
    };

    result.base_content = JsString::from("updated base");
    result.new_content = JsString::from("updated new");
    result.affected_line_groups.push(AffectedLineGroup {
        start_line: 0,
        end_line: 1,
        edited_content: JsString::from("updated new"),
        preserves_final_ending: false,
    });

    assert_eq!(result.base_content, "updated base");
    assert_eq!(result.new_content, "updated new");
    assert_eq!(result.affected_line_groups.len(), 1);
    assert!(!result.affected_line_groups[0].preserves_final_ending);
}
