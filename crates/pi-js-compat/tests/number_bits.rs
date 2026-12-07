//! Same-bit Node built-ins: literal text for formatting, binary64 for serde values.

use pi_js_compat::number::js_number_value;
use serde::Serialize;

fn number_bits() -> Vec<u64> {
    let mut bits = vec![
        1_000_000_000_000_000_128.0_f64.to_bits(),
        // Exact halfway decimal: shortest-digit tie must choose the even digit.
        2.9802322387695312e-8_f64.to_bits(),
        0,
        1 << 63,
        1,
        (1 << 63) | 1,
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        f64::NAN.to_bits(),
        0xfff0_0000_0000_0001,
        f64::MAX.to_bits(),
        f64::MIN_POSITIVE.to_bits(),
    ];
    for value in [1e18_f64, 2_f64.powi(53), 2_f64.powi(64), 1e20, 1e21, 1e-6, 1e-7] {
        for offset in -8_i64..=8 {
            let adjacent = value.to_bits().checked_add_signed(offset).unwrap();
            bits.extend([adjacent, adjacent | (1 << 63)]);
        }
    }
    // Fixed xorshift64 state: no filtering, sorting, decimal conversion or rounding.
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    for _ in 0..4096 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bits.push(state);
    }
    bits
}

#[derive(Serialize)]
struct NumericFields {
    #[serde(serialize_with = "pi_js_compat::number::serialize")]
    scalar: f64,
    #[serde(serialize_with = "pi_js_compat::number::serialize_option")]
    optional: Option<f64>,
}

#[test]
fn generic_serde_preserves_finite_numeric_meaning_without_range_errors() {
    for bits in number_bits() {
        let value = f64::from_bits(bits);
        let fields = NumericFields {
            scalar: value,
            optional: Some(value),
        };
        let encoded = serde_json::to_value(&fields).unwrap_or_else(|error| panic!("bits={bits:016x}: {error}"));
        for field in ["scalar", "optional"] {
            if value.is_finite() {
                let expected = if value == 0.0 { 0.0 } else { value };
                assert_eq!(
                    encoded[field].as_f64().unwrap().to_bits(),
                    expected.to_bits(),
                    "{field} bits={bits:016x}"
                );
            } else {
                assert!(encoded[field].is_null(), "{field} bits={bits:016x}");
            }
        }
        let stored = js_number_value(value);
        if value.is_finite() {
            let expected = if value == 0.0 { 0.0 } else { value };
            assert_eq!(
                stored.as_f64().unwrap().to_bits(),
                expected.to_bits(),
                "stored bits={bits:016x}"
            );
        } else {
            assert!(stored.is_null());
        }
    }
    // Keep the exact integer storage value, not the shortest decimal spelling
    // (1000000000000000100), which only round-trips to the same binary64.
    assert_eq!(
        js_number_value(1_000_000_000_000_000_128.0).as_i64(),
        Some(1_000_000_000_000_000_128)
    );
    let absent = serde_json::to_value(NumericFields {
        scalar: 0.0,
        optional: None,
    })
    .unwrap();
    assert!(absent["optional"].is_null());
}

#[test]
fn attributed_serde_fractions_write_literal_json_decimals() {
    for (value, expected) in [
        (0.000003, r#"{"scalar":0.000003,"optional":0.000003}"#),
        (0.0000003, r#"{"scalar":3e-7,"optional":3e-7}"#),
        (-0.125, r#"{"scalar":-0.125,"optional":-0.125}"#),
        (
            0.30000000000000004,
            r#"{"scalar":0.30000000000000004,"optional":0.30000000000000004}"#,
        ),
        (1e21, r#"{"scalar":1e+21,"optional":1e+21}"#),
    ] {
        let fields = NumericFields {
            scalar: value,
            optional: Some(value),
        };
        assert_eq!(serde_json::to_string(&fields).unwrap(), expected);
    }
}
