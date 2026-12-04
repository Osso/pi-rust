use crate::shared_oracle as oracle;

use pi_ai::utils::provider_retry::ProviderErrorHeaders;
use pi_ai::utils::retry_after::{get_error_retry_after_ms, get_retry_after_ms, get_retry_after_ms_from_text};
use pi_js_compat::js_json::JsString;
use serde_json::json;

fn headers(entries: &[(&str, &str)]) -> ProviderErrorHeaders {
    let mut headers = ProviderErrorHeaders::new();
    for (name, value) in entries {
        headers.insert(*name, *value);
    }
    headers
}

#[test]
fn retry_after_helpers_match_the_pinned_typescript_module() {
    let cases = [
        (
            vec![("retry-after-ms", "1500"), ("retry-after", "9")],
            None,
            vec![],
            None,
        ),
        (vec![("retry-after", "520526")], None, vec![], None),
        (vec![("retry-after-ms", ""), ("retry-after", "120")], None, vec![], None),
        (vec![("retry-after", "1e2")], None, vec![], None),
        (vec![("retry-after", "0x10")], None, vec![], None),
        (vec![("retry-after", "not-a-delay")], None, vec![], None),
        (
            vec![],
            Some("Rate limit reached. Please try again in 142h36m11.52s."),
            vec![],
            None,
        ),
        (
            vec![],
            Some("Rate limit reached. Please try again in 15.11s."),
            vec![],
            None,
        ),
        (vec![], Some("Please retry in 41.297487613s."), vec![], None),
        (
            vec![],
            Some("All credentials are cooling down (reset after 5h)"),
            vec![],
            None,
        ),
        (
            vec![],
            Some("All credentials are cooling down (reset after 17m)"),
            vec![],
            None,
        ),
        (
            vec![],
            Some("All credentials are cooling down (reset after 42s)"),
            vec![],
            None,
        ),
        (vec![], Some(r#"{"retryDelay":"120.500s"}"#), vec![], None),
        (
            vec![],
            Some(r#"{"retryDelay":"120.500s"} Please retry in 2s."#),
            vec![],
            None,
        ),
        (
            vec![],
            Some(r#"Please retry in 3 days. {"retryDelay":"7.25s"}"#),
            vec![],
            None,
        ),
        (vec![], Some("no delay here"), vec![], None),
        (
            vec![],
            Some("Rate limit reached. Please try again in 2m4s."),
            vec![("retry-after", "520526")],
            Some("Please try again in 2m4s."),
        ),
        (
            vec![],
            None,
            vec![("retry-after", "")],
            Some("Please try again in 2m4s."),
        ),
        (vec![], None, vec![], Some("plain error")),
        (
            vec![("retry-after-ms", "\u{00a0}1500\u{00a0}"), ("retry-after", "9")],
            None,
            vec![],
            None,
        ),
        (
            vec![("retry-after-ms", "invalid"), ("retry-after", "\u{00a0}9\u{00a0}")],
            None,
            vec![],
            None,
        ),
        (
            vec![("retry-after-ms", "\u{0085}1500\u{0085}"), ("retry-after", "9")],
            None,
            vec![],
            None,
        ),
    ];

    let mut oracle = oracle::TsOracle::spawn("retry-after-oracle.ts", "packages/ai/src/utils/retry-after.ts");
    for (id, (header_pairs, text, error_header_pairs, error_message)) in cases.into_iter().enumerate() {
        assert_retry_hints_match(&mut oracle, id, &header_pairs, text, &error_header_pairs, error_message);
    }
}

fn assert_retry_hints_match(
    oracle: &mut oracle::TsOracle,
    id: usize,
    header_pairs: &[(&str, &str)],
    text: Option<&str>,
    error_header_pairs: &[(&str, &str)],
    error_message: Option<&str>,
) {
    let header_values = headers(header_pairs);
    let error_header_values = headers(error_header_pairs);
    let text = text.map(JsString::from);
    let error_message = error_message.map(JsString::from);
    let request = json!({
        "id": id,
        "headers": header_pairs,
        "text": text,
        "errorHeaders": error_header_pairs,
        "errorMessage": error_message,
    });
    let expected = oracle.request(&request);
    let observed = json!({
        "id": id,
        "ok": true,
        "output": {
            "headerMs": get_retry_after_ms(Some(&header_values)),
            "textMs": get_retry_after_ms_from_text(text.as_ref()),
            "errorMs": get_error_retry_after_ms(Some(&error_header_values), error_message.as_ref()),
        }
    });
    crate::shared_json_compare::assert_json_eq_ordered(&observed, &expected, &format!("request {id}"));
}
