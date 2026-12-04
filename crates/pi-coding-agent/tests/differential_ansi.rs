use crate::shared_oracle as oracle;

use pi_coding_agent::utils::ansi::{split_incomplete_ansi_suffix, strip_ansi};
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};

const REQUEST_ID: u64 = 26_001;
const RAW_REQUEST_ID: u64 = 26_002;

fn compatibility_inputs() -> Vec<String> {
    let mut inputs = vec![
        "plain".to_owned(),
        "a\x1b[31mred\x1b[0mz".to_owned(),
        "a\x1b]8;;https://example.com\x07link\x1b]8;;\x07z".to_owned(),
        "a\x1b]unterminated".to_owned(),
        "a\x1b]funterminated".to_owned(),
        "a\x1bPabc\x1b\\z".to_owned(),
        "a\x1b^abc\x07z".to_owned(),
        "a\x1b_abc\u{9c}z".to_owned(),
        "a\u{90}abc\u{9c}z".to_owned(),
        "a\u{9d}abc\u{9c}z".to_owned(),
        "a\u{9b}31mred".to_owned(),
        "a\x1b(0x".to_owned(),
        "a\x1b*0x".to_owned(),
        "a\x1b+c".to_owned(),
        "a\x1b/0x".to_owned(),
        "a\x1bcok".to_owned(),
        "a\x1b\\ok".to_owned(),
    ];
    let characters = [
        "a", "f", "0", "1", ";", ":", "[", "]", "(", ")", "#", "?", "m", "P", "_", "\\", "\u{7}", "\u{1b}", "\u{9b}",
        "\u{9c}", "\u{90}", "\u{9d}",
    ];

    for character in characters {
        inputs.push(format!("x\u{1b}{character}y"));
        inputs.push(format!("x\u{9b}{character}y"));
        for sampled in characters.iter().step_by(3) {
            inputs.push(format!("x\u{1b}{character}{sampled}y"));
        }
    }

    inputs
}

#[test]
fn coding_agent_ansi_matches_the_pinned_typescript_source() {
    let inputs = compatibility_inputs();
    let mut oracle = oracle::TsOracle::spawn("coding-agent-ansi-oracle.ts", "packages/coding-agent/src/utils/ansi.ts");
    let expected = oracle.request(&request(&inputs));
    let actual = response(&inputs);

    assert_eq!(actual, expected, "coding-agent ansi mismatch");
}

fn request(inputs: &[String]) -> Value {
    json!({
        "id": REQUEST_ID,
        "operation": "coding_agent_ansi",
        "cases": inputs
            .iter()
            .enumerate()
            .map(|(index, input)| json!({"name": format!("case {index}"), "input": input}))
            .collect::<Vec<_>>(),
    })
}

fn response(inputs: &[String]) -> Value {
    let results = inputs
        .iter()
        .enumerate()
        .map(|(index, input)| json!({"name": format!("case {index}"), "value": strip_ansi(&JsString::from(input))}))
        .collect::<Vec<_>>();
    json!({"id": REQUEST_ID, "ok": true, "output": {"results": results}})
}

fn osc_with_length(length: usize, payload: &JsString, ending: &str) -> JsString {
    let start = JsString::from("\x1b]") + payload;
    let padding = length - start.len() - ending.encode_utf16().count();
    start + "x".repeat(padding) + ending
}

fn raw_unit_cases() -> Vec<(&'static str, JsString)> {
    let raw = JsString::from_utf16(vec![0xd800, 0, 0xdfff, 0xd83d, 0xde00, 0xffff]);
    let pair = JsString::from("😀");
    let osc_255 = osc_with_length(255, &raw, "");
    vec![
        ("empty", JsString::default()),
        ("raw text without introducer", raw.clone()),
        (
            "OSC starts 256 units from end",
            raw.clone() + osc_with_length(256, &raw, ""),
        ),
        (
            "OSC starts 257 units from end",
            raw.clone() + osc_with_length(257, &raw, ""),
        ),
        (
            "raw unit at window start",
            JsString::from_utf16(vec![0xd800]) + &osc_255,
        ),
        ("pair crosses window start", pair + &osc_255),
        ("window starts in raw OSC payload", osc_with_length(258, &raw, "")),
        ("window bisects pair inside OSC payload", osc_with_length(262, &raw, "")),
        ("OSC trailing ESC at 256", osc_with_length(256, &raw, "\x1b")),
        ("OSC trailing ESC at 257", osc_with_length(257, &raw, "\x1b")),
        ("OSC completed by ESC-backslash", osc_with_length(257, &raw, "\x1b\\")),
        ("C1 CSI complete", raw.clone() + "\u{9b}<35;59;1M" + &raw),
        ("C1 CSI incomplete", raw.clone() + "\u{9b}<35;59;"),
        ("C1 CSI at window start", JsString::from("\u{9b}") + ";".repeat(255)),
        ("C1 CSI outside window", JsString::from("\u{9b}") + ";".repeat(256)),
        (
            "adjacent complete CSI and incomplete OSC",
            raw.clone() + "\x1b[31m\x1b]" + &raw,
        ),
        (
            "adjacent complete OSC and incomplete C1 CSI",
            raw.clone() + "\x1b]" + &raw + "\x07\u{9b}31;",
        ),
        (
            "adjacent complete OSC and trailing ESC",
            raw.clone() + "\x1b]" + &raw + "\u{9c}\x1b",
        ),
        (
            "adjacent incomplete OSC and CSI",
            raw.clone() + "\x1b]" + &raw + "\u{9b}31;",
        ),
        (
            "adjacent complete sequences",
            raw.clone() + "\x1b[0m\x1b]" + &raw + "\x1b\\\u{9b}31m" + &raw,
        ),
    ]
}

#[test]
fn coding_agent_ansi_split_and_strip_match_raw_utf16() {
    let cases = raw_unit_cases();
    let mut oracle = oracle::TsOracle::spawn("coding-agent-ansi-oracle.ts", "packages/coding-agent/src/utils/ansi.ts");
    let expected = oracle.request(&json!({
        "id": RAW_REQUEST_ID,
        "operation": "coding_agent_ansi_raw_units",
        "cases": cases.iter().map(|(name, input)| json!({"name": name, "units": input.units()})).collect::<Vec<_>>(),
    }));

    let results = cases.iter().map(|(name, input)| {
        let (complete, pending) = split_incomplete_ansi_suffix(input).expect(name);
        let stripped = strip_ansi(input);
        json!({"name": name, "complete": complete.units(), "pending": pending.units(), "stripped": stripped.units()})
    }).collect::<Vec<_>>();
    assert_eq!(
        json!({"id": RAW_REQUEST_ID, "ok": true, "output": {"results": results}}),
        expected
    );
}
