use crate::shared_corpus as corpus;
pub(super) use crate::shared_oracle as oracle;

use corpus::Corpus;
use pi_coding_agent::core::tools::truncate::{
    GREP_MAX_LINE_LENGTH, TruncationOptions, TruncationResult, truncate_head, truncate_line, truncate_tail,
};
use serde_json::{Value, json};

const ALPHABET: &[&str] = &["a", "b", " ", "\n", "\n", "\r\n", "é", "€", "😀", "\t", "\u{0}", "ab\n"];

enum Case {
    Head(String, Option<TruncationOptions>),
    Tail(String, Option<TruncationOptions>),
    Line(String, Option<f64>),
}

#[test]
fn coding_agent_truncate_matches_the_pinned_typescript_source() {
    let cases = cases();
    let mut oracle = oracle::TsOracle::spawn(
        "coding-agent-truncate-oracle.ts",
        "packages/coding-agent/src/core/tools/truncate.ts",
    );
    let request =
        json!({"id": 27_001, "operation": "truncate", "cases": cases.iter().map(request_case).collect::<Vec<_>>()});
    let expected = oracle.request(&request);
    let actual = json!({"id": 27_001, "ok": true, "output": cases.iter().map(actual_case).collect::<Vec<_>>()});

    assert_eq!(
        expected["output"].as_array().map(Vec::len),
        Some(cases.len()),
        "{expected}"
    );
    for (index, (actual, expected)) in actual["output"]
        .as_array()
        .unwrap()
        .iter()
        .zip(expected["output"].as_array().expect("oracle output array"))
        .enumerate()
    {
        assert_eq!(actual, expected, "case {index}");
    }
}

#[test]
fn integer_byte_suffix_and_line_limit_contract() {
    let mut oracle = oracle::TsOracle::spawn(
        "coding-agent-truncate-oracle.ts",
        "packages/coding-agent/src/core/tools/truncate.ts",
    );
    let result = oracle.request(&json!({"id": 27006, "cases": [
        {"kind": "tail", "content": "last", "options": {"maxLines": 10, "maxBytes": 1}},
        {"kind": "line", "line": "abcdef", "maxChars": 1},
        {"kind": "head", "content": "ab\nc", "options": {"maxLines": 2, "maxBytes": 100}}
    ]}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["output"][0]["content"], "t");
    assert_eq!(result["output"][0]["outputBytes"], 1);
    assert_eq!(
        result["output"][1],
        json!({"text": "a... [truncated]", "wasTruncated": true})
    );
    assert_eq!(result["output"][2]["content"], "ab\nc");
}

#[test]
fn bounded_tail_matches_node_with_paired_and_lone_surrogates_before_blank_lines() {
    use pi_js_compat::js_json::{JsString, JsValue, to_value};

    let content = JsString::from("x".repeat(4096))
        + JsString::from_utf16(vec![0xdfff, 0xd83d, 0xde00, 0xd800, 0xe9, 0x0a, 0x20, 0x0a]);
    let options = |bytes: usize| TruncationOptions {
        max_lines: 4.0,
        max_bytes: bytes as f64,
    };
    let cases: Vec<_> = (0..=16)
        .map(|bytes| {
            pi_js_compat::js_json!({
                "kind":"tail", "content":content, "options":{"maxLines":4,"maxBytes":bytes}
            })
        })
        .collect();
    let mut oracle = oracle::TsOracle::spawn(
        "coding-agent-truncate-oracle.ts",
        "packages/coding-agent/src/core/tools/truncate.ts",
    );
    let expected: JsValue = oracle.request(&pi_js_compat::js_json!({"id":27008,"cases":cases}));
    let outputs = expected["output"].as_array().expect("Node tail results");
    assert_eq!(outputs.len(), 17);
    for (bytes, output) in outputs.iter().enumerate() {
        assert_eq!(
            to_value(&truncate_tail(&content, options(bytes))).unwrap(),
            *output,
            "budget {bytes}"
        );
    }
}

#[test]
fn fractional_tail_byte_offset_throws_outside_the_typed_domain() {
    let mut oracle = oracle::TsOracle::spawn(
        "coding-agent-truncate-oracle.ts",
        "packages/coding-agent/src/core/tools/truncate.ts",
    );
    let result = oracle.request(&json!({"id": 27007, "cases": [
        {"kind": "tail", "content": "last", "options": {"maxLines": 10, "maxBytes": 1.25}}
    ]}));
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["error"]["name"], "Error");
    assert_eq!(result["error"]["message"], "UTF-8 buffer byte 2.75 is missing");
}

fn text(corpus: &mut Corpus, alphabet: &[&str], length: usize) -> String {
    (0..length).map(|_| alphabet[corpus.below(alphabet.len())]).collect()
}

fn cases() -> Vec<Case> {
    let mut cases = targeted_cases();
    for limit in [0.0, 1.0, 2.0, 1e30] {
        let options = Some(TruncationOptions {
            max_lines: limit,
            max_bytes: limit,
        });
        cases.push(Case::Head("ab\nc€😀".into(), options));
        cases.push(Case::Tail("ab\nc€😀".into(), options));
        cases.push(Case::Line("ab😀cd".into(), Some(limit)));
    }
    let mut corpus = Corpus::new(0x7275_6e63);
    for _ in 0..1_500 {
        let length = corpus.below(40);
        let content = text(&mut corpus, ALPHABET, length);
        let limits = TruncationOptions {
            max_lines: corpus.below(8) as f64,
            max_bytes: corpus.below(48) as f64,
        };
        if corpus.below(2) == 0 {
            cases.push(Case::Head(content, Some(limits)));
        } else {
            cases.push(Case::Tail(content, Some(limits)));
        }
    }
    for _ in 0..200 {
        let length = corpus.below(12);
        let line = text(&mut corpus, &["a", "é", "€", "\n", " "], length);
        cases.push(Case::Line(line, Some(corpus.below(10) as f64)));
    }
    cases
}

fn targeted_cases() -> Vec<Case> {
    let big = "line\n".repeat(2_100);
    let wide = "x".repeat(10_241);
    let final_newline_lines = (0..10)
        .map(|index| {
            let width = if index == 0 { 1024 } else { 1023 };
            format!("{index}{}", "x".repeat(width - 1))
        })
        .collect::<Vec<_>>();
    let final_newline = format!("{}\n", final_newline_lines.join("\n"));
    let surrogate_boundary = format!("{}😀tail", "a".repeat(GREP_MAX_LINE_LENGTH - 1));
    vec![
        Case::Tail(
            "last".to_owned(),
            Some(TruncationOptions {
                max_lines: 10.0,
                max_bytes: 1.0,
            }),
        ),
        Case::Head(String::new(), None),
        Case::Tail(String::new(), None),
        Case::Head(big.clone(), None),
        Case::Tail(big, None),
        Case::Tail(
            "abcdefgh界\n\u{a0}\n\n".into(),
            Some(TruncationOptions {
                max_lines: 4.0,
                max_bytes: 8.0,
            }),
        ),
        Case::Tail(
            "abcdefgh界\n\u{85}\n\n".into(),
            Some(TruncationOptions {
                max_lines: 4.0,
                max_bytes: 8.0,
            }),
        ),
        Case::Head(wide.clone(), None),
        Case::Tail(wide, None),
        Case::Head("a\nb\n".to_owned(), None),
        Case::Head(final_newline.clone(), None),
        Case::Tail(final_newline, None),
        Case::Line(surrogate_boundary, None),
        Case::Tail(
            "first\nxé😀".to_owned(),
            Some(TruncationOptions {
                max_lines: 10_f64,
                max_bytes: 5_f64,
            }),
        ),
        Case::Tail(
            "😀".to_owned(),
            Some(TruncationOptions {
                max_lines: 1_f64,
                max_bytes: 0 as f64,
            }),
        ),
        Case::Head(
            "\n\n\n".to_owned(),
            Some(TruncationOptions {
                max_lines: 0 as f64,
                max_bytes: 0 as f64,
            }),
        ),
        Case::Line("x".repeat(501), None),
        Case::Line("x".repeat(500), None),
        Case::Line("abcdef".to_owned(), Some(0.0)),
    ]
}

fn encode_limit(value: f64) -> Value {
    if value.is_nan() {
        return json!("NaN");
    }
    if value == f64::INFINITY {
        return json!("Infinity");
    }
    if value == f64::NEG_INFINITY {
        return json!("-Infinity");
    }
    if value == 0.0 && value.is_sign_negative() {
        return json!("-0");
    }
    json!(value)
}

fn options_json(options: &Option<TruncationOptions>) -> Value {
    options.map_or(
        Value::Null,
        |value| json!({"maxLines": encode_limit(value.max_lines), "maxBytes": encode_limit(value.max_bytes)}),
    )
}

fn request_case(case: &Case) -> Value {
    let mut value = match case {
        Case::Head(content, options) => json!({"kind": "head", "content": content, "options": options_json(options)}),
        Case::Tail(content, options) => json!({"kind": "tail", "content": content, "options": options_json(options)}),
        Case::Line(line, max_chars) => json!({"kind": "line", "line": line, "maxChars": max_chars.map(encode_limit)}),
    };
    let object = value.as_object_mut().unwrap();
    object.retain(|_, field| !field.is_null());
    value
}

fn actual_case(case: &Case) -> Value {
    match case {
        Case::Head(content, options) => result_json(truncate_head(content, options.unwrap_or_default())),
        Case::Tail(content, options) => result_json(truncate_tail(content, options.unwrap_or_default())),
        Case::Line(line, max_chars) => {
            let result = truncate_line(line, *max_chars);
            json!({"text": result.text, "wasTruncated": result.was_truncated})
        }
    }
}

fn result_json(result: TruncationResult) -> Value {
    serde_json::to_value(result).expect("serialize the public result contract without rebuilding it")
}
