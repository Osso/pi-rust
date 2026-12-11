/// Fast deterministic hash over UTF-16 code units.
pub fn truncate_with_hash(value: &str, max_length: usize) -> String {
    if value.encode_utf16().count() <= max_length {
        return value.to_owned();
    }

    let hash = short_hash(value);
    let prefix_length = max_length.saturating_sub(hash.len() + 1);
    let mut prefix = String::new();
    let mut units = 0;
    for character in value.chars() {
        let character_units = character.len_utf16();
        if units + character_units > prefix_length {
            break;
        }
        prefix.push(character);
        units += character_units;
    }
    format!("{prefix}_{hash}")
}

pub(crate) fn sanitize_and_truncate_tool_call_id(id: &str, max_length: usize) -> String {
    let sanitized = id
        .encode_utf16()
        .map(|unit| {
            char::from_u32(u32::from(unit))
                .filter(|character| character.is_ascii_alphanumeric() || *character == '_' || *character == '-')
                .unwrap_or('_')
        })
        .collect::<String>();
    truncate_with_hash(&sanitized, max_length)
}

/// Initial states of the two cyrb53 hash lanes (seed 0).
const CYRB53_H1_INITIAL: u32 = 0xdeadbeef;
const CYRB53_H2_INITIAL: u32 = 0x41c6ce57;

pub fn short_hash(text: &str) -> String {
    let mut h1: i32 = CYRB53_H1_INITIAL as i32;
    let mut h2: i32 = CYRB53_H2_INITIAL as i32;

    for unit in text.encode_utf16() {
        h1 = (h1 ^ i32::from(unit)).wrapping_mul(2_654_435_761u32 as i32);
        h2 = (h2 ^ i32::from(unit)).wrapping_mul(1_597_334_677u32 as i32);
    }

    h1 = (h1 ^ unsigned_shift(h1, 16)).wrapping_mul(2_246_822_507u32 as i32)
        ^ (h2 ^ unsigned_shift(h2, 13)).wrapping_mul(3_266_489_909u32 as i32);
    h2 = (h2 ^ unsigned_shift(h2, 16)).wrapping_mul(2_246_822_507u32 as i32)
        ^ (h1 ^ unsigned_shift(h1, 13)).wrapping_mul(3_266_489_909u32 as i32);

    format!("{}{}", to_base36(h2 as u32), to_base36(h1 as u32))
}

fn unsigned_shift(value: i32, shift: u32) -> i32 {
    ((value as u32) >> shift) as i32
}

fn to_base36(mut value: u32) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }

    let mut reversed = Vec::new();
    while value > 0 {
        reversed.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    reversed.reverse();
    String::from_utf8(reversed).expect("base36 digits are ASCII")
}

#[cfg(test)]
mod tests {
    use super::sanitize_and_truncate_tool_call_id;

    #[test]
    fn tool_id_sanitization_replaces_each_utf16_unit_before_truncation() {
        assert_eq!(sanitize_and_truncate_tool_call_id("call🙈end", 64), "call__end");
        assert_eq!(sanitize_and_truncate_tool_call_id("call", 64), "call");
    }
}
