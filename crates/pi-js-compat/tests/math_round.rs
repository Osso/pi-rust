use pi_js_compat::number::{js_number_to_string, math_round};

#[test]
fn round_preserves_signed_zero_and_rounds_binary64_ties_toward_positive_infinity() {
    let cases = [
        (f64::NEG_INFINITY, "-Infinity"),
        (-4503599627370495.5, "-4503599627370495"),
        (-2.5, "-2"),
        (-1.5, "-1"),
        (-0.5, "-0"),
        (-0.49999999999999994, "-0"),
        (-0.0, "-0"),
        (0.0, "0"),
        (0.49999999999999994, "0"),
        (0.5, "1"),
        (1.5, "2"),
        (4503599627370495.5, "4503599627370496"),
        (f64::INFINITY, "Infinity"),
        (f64::NAN, "NaN"),
    ];
    for (input, expected) in cases {
        let n = math_round(input);
        let actual = if n == 0.0 && n.is_sign_negative() {
            "-0".into()
        } else {
            js_number_to_string(n)
        };
        assert_eq!(actual, expected, "input: {input:?}");
    }
}
