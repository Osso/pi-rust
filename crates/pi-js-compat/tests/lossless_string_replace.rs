use pi_js_compat::js_json::JsString;
use pi_js_compat::string::{replace, replace_global};

#[test]
fn first_replacement_can_match_one_half_of_a_surrogate_pair() {
    let input = JsString::from("😀😀");
    let high = JsString::from_utf16(vec![0xd83d]);
    let low = JsString::from_utf16(vec![0xdfff]);
    assert_eq!(replace(&input, &high, &low).units(), &[0xdfff, 0xde00, 0xd83d, 0xde00]);
    assert_eq!(input.units(), &[0xd83d, 0xde00, 0xd83d, 0xde00]);
}

#[test]
fn replacement_expansion_keeps_raw_original_prefix_and_suffix() {
    let high = JsString::from_utf16(vec![0xd800]);
    let low = JsString::from_utf16(vec![0xdc00]);
    let input = high.clone() + "X" + &low;
    let expected = high.clone() + &high + "|X|" + &low + "|$|$1" + low;
    assert_eq!(replace(&input, "X", "$`|$&|$'|$$|$1"), expected);
}

#[test]
fn global_replacement_preserves_raw_matches_and_replacement_units() {
    let high = JsString::from_utf16(vec![0xd800]);
    let input = high.clone() + "a" + &high;
    let replacement = JsString::from("$&") + JsString::from_utf16(vec![0xdc01]);
    let expected = high.clone() + JsString::from_utf16(vec![0xdc01]) + "a" + high + JsString::from_utf16(vec![0xdc01]);
    assert_eq!(
        replace_global(&input, JsString::from_utf16(vec![0xd800]), replacement),
        expected
    );
}
