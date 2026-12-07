use pi_js_compat::{base64::atob, js_json::JsString};
use serde_json::{Value, json};

#[test]
fn atob_preserves_decoded_bytes_and_reports_exact_encoding_errors() {
    let explicit_cases: [(&[u16], Value); 9] = [
        (
            &[0x59, 0x20, 0x51, 0x09, 0x3d, 0x0a, 0x3d, 0x0c, 0x0d],
            json!({"bytes": [97]}),
        ),
        (&[0xd800], invalid_character()),
        (&[0xdc00], invalid_character()),
        (&[0x100], invalid_character()),
        (&[0xff], invalid_character()),
        (&[0x59, 0x51, 0x0b, 0x3d, 0x3d], invalid_character()),
        (&[0x59, 0x51, 0xa0, 0x3d, 0x3d], invalid_character()),
        (&[0x59, 0x51, 0xfeff, 0x3d, 0x3d], invalid_character()),
        (&[0xd83d, 0xde00], invalid_character()),
    ];
    for (units, expected) in explicit_cases {
        assert_decode(units.to_vec(), expected);
    }

    let alphabet = [0x41, 0x3d, 0x21, 0x20, 0xd800];
    for length in 0..=5_u32 {
        for index in 0..alphabet.len().pow(length) {
            let mut digits = index;
            let units = (0..length)
                .map(|_| {
                    let unit = alphabet[digits % alphabet.len()];
                    digits /= alphabet.len();
                    unit
                })
                .collect();
            assert_decode(units, expected_generated_result(length, index));
        }
    }
}

fn expected_generated_result(length: u32, index: usize) -> Value {
    // The first input unit is the least significant base-5 digit of each index.
    // All indices not listed here produce an invalid-character error.
    match (length, index) {
        (0, 0) | (1, 3) | (2, 18) | (3, 93) | (4, 468) | (5, 2343) => json!({"bytes": []}),
        (2, 0)
        | (3, 3 | 15 | 75)
        | (4, 18 | 78 | 90 | 150 | 378 | 390 | 450)
        | (5, 93 | 393 | 453 | 465 | 753 | 765 | 825 | 1025 | 1893 | 1953 | 1965 | 2025 | 2253 | 2265 | 2325) => {
            json!({"bytes": [0]})
        }
        (3, 0)
        | (4, 3 | 15 | 75 | 125 | 375)
        | (5, 18 | 78 | 90 | 378 | 390 | 450 | 628 | 640 | 700 | 1000 | 1878 | 1890 | 1950 | 2000 | 2250) => {
            json!({"bytes": [0, 0]})
        }
        (4, 0) | (5, 3 | 15 | 75 | 375 | 1875) => json!({"bytes": [0, 0, 0]}),
        (1, 0)
        | (2, 3 | 5 | 15)
        | (3, 18 | 28 | 30 | 40 | 78 | 80 | 90)
        | (4, 93 | 143 | 153 | 165 | 203 | 205 | 215 | 393 | 403 | 405 | 415 | 453 | 455 | 465)
        | (
            5,
            0 | 468 | 718 | 768 | 828 | 840 | 1018 | 1028 | 1040 | 1078 | 1080 | 1090 | 1968 | 2018 | 2028 | 2040
            | 2078 | 2080 | 2090 | 2268 | 2278 | 2280 | 2290 | 2328 | 2330 | 2340,
        ) => json!({"name": "InvalidCharacterError", "message": "The string to be decoded is not correctly encoded."}),
        _ => invalid_character(),
    }
}

fn invalid_character() -> Value {
    json!({"name": "InvalidCharacterError", "message": "Invalid character"})
}

fn assert_decode(units: Vec<u16>, expected: Value) {
    let input = JsString::from_utf16(units);
    let actual = match atob(&input) {
        Ok(bytes) => json!({"bytes": bytes}),
        Err(error) => json!({"name": error.name(), "message": error.message()}),
    };
    assert_eq!(actual, expected, "input units: {:?}", input.units());
}
