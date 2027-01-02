use pi_agent_core::prefix_ignore_pattern;
use pi_js_compat::js_json::JsString;

#[test]
fn prefix_ignore_pattern_is_available_from_the_root_api() {
    assert_eq!(
        prefix_ignore_pattern(JsString::from("drafts/"), &JsString::from("collection/")),
        Some(JsString::from("collection/**/drafts/"))
    );
    assert_eq!(
        prefix_ignore_pattern(JsString::from("/drafts/"), &JsString::from("collection/")),
        Some(JsString::from("collection/drafts/"))
    );
    assert_eq!(
        prefix_ignore_pattern(JsString::from("/drafts/"), &JsString::default()),
        Some(JsString::from("/drafts/"))
    );
    assert_eq!(
        prefix_ignore_pattern(JsString::from("drafts/"), &JsString::from("team[1]/")),
        Some(JsString::from("team\\[1\\]/**/drafts/"))
    );
    assert_eq!(
        prefix_ignore_pattern(JsString::from("\u{feff}# comment"), &JsString::from("collection/")),
        None
    );
}
