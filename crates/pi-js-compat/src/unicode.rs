//! Named Unicode code points and UTF-16 code unit ranges shared by the crates
//! that work on JavaScript (UTF-16) strings.

use std::ops::RangeInclusive;

pub const TAB: u16 = 0x0009;
pub const LINE_FEED: u16 = 0x000A;
pub const CARRIAGE_RETURN: u16 = 0x000D;
pub const SPACE: u16 = 0x0020;
pub const LINE_SEPARATOR: u16 = 0x2028;
pub const PARAGRAPH_SEPARATOR: u16 = 0x2029;

/// Code point of ZERO WIDTH JOINER, compared against decoded scalar values.
pub const ZERO_WIDTH_JOINER: u32 = 0x200D;

/// Regional indicator symbols A–Z; two of them form a flag emoji.
pub const REGIONAL_INDICATORS: RangeInclusive<u32> = 0x1F1E6..=0x1F1FF;

/// UTF-16 units that start a surrogate pair.
pub const HIGH_SURROGATES: RangeInclusive<u16> = 0xD800..=0xDBFF;
/// UTF-16 units that end a surrogate pair.
pub const LOW_SURROGATES: RangeInclusive<u16> = 0xDC00..=0xDFFF;

pub fn is_high_surrogate(unit: u16) -> bool {
    HIGH_SURROGATES.contains(&unit)
}

pub fn is_low_surrogate(unit: u16) -> bool {
    LOW_SURROGATES.contains(&unit)
}

pub fn is_surrogate(unit: u16) -> bool {
    is_high_surrogate(unit) || is_low_surrogate(unit)
}

/// ECMAScript `LineTerminator` code units: LF, CR, LINE SEPARATOR, PARAGRAPH SEPARATOR.
pub fn is_js_line_terminator_unit(unit: u16) -> bool {
    matches!(unit, LINE_FEED | CARRIAGE_RETURN | LINE_SEPARATOR | PARAGRAPH_SEPARATOR)
}
