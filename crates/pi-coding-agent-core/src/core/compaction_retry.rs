use pi_ai::utils::retry::is_rate_limit_error_text;
use pi_ai::utils::retry_after::get_retry_after_ms_from_text;
use pi_js_compat::js_json::JsString;

const DEFAULT_COOLDOWN_MS: u64 = 60_000;
const MILLISECONDS_PER_SECOND: f64 = 1_000.0;
const MILLISECONDS_PER_MINUTE: f64 = 60_000.0;
const MIN_COOLDOWN_MS: f64 = MILLISECONDS_PER_SECOND;
const MAX_COOLDOWN_MS: f64 = 60.0 * MILLISECONDS_PER_MINUTE;
const RETRY_HINT_PREFIX: &str = "try again in";

pub(crate) const MAX_CONSECUTIVE_COMPACTION_FAILURES: u32 = 3;

pub(crate) fn compaction_retry_cooldown_ms(error_message: &JsString) -> Option<u64> {
    if !is_rate_limit_error_text(error_message) {
        return None;
    }

    let compound_ms = get_retry_after_ms_from_text(Some(error_message));
    let cooldown_ms = if let Some(milliseconds) = compound_ms.filter(|delay| *delay > 0.0) {
        clamp_cooldown_ms(milliseconds)
    } else {
        find_retry_hint(error_message.units()).map_or(DEFAULT_COOLDOWN_MS, |(value, factor)| cooldown_ms(value, factor))
    };
    Some(cooldown_ms)
}

#[derive(Default)]
pub(crate) struct CompactionRetryState {
    failure_count: u32,
    cooldown_until_ms: f64,
}

impl CompactionRetryState {
    pub(crate) fn record_failure(&mut self, error_message: &JsString, now_ms: f64) {
        let Some(cooldown_ms) = compaction_retry_cooldown_ms(error_message) else {
            return;
        };

        self.failure_count = self.failure_count.saturating_add(1);
        self.cooldown_until_ms = if self.failure_count >= MAX_CONSECUTIVE_COMPACTION_FAILURES {
            f64::INFINITY
        } else {
            now_ms + cooldown_ms as f64
        };
    }

    pub(crate) fn should_block_auto_compaction(&self, now_ms: f64) -> bool {
        now_ms < self.cooldown_until_ms
    }

    pub(crate) fn clear(&mut self) {
        self.failure_count = 0;
        self.cooldown_until_ms = 0.0;
    }
}

fn find_retry_hint(units: &[u16]) -> Option<(f64, f64)> {
    for start in 0..units.len() {
        if !starts_with_ascii_case_insensitive(units, start, RETRY_HINT_PREFIX) {
            continue;
        }
        if let Some(hint) = parse_retry_hint_after_prefix(units, start + RETRY_HINT_PREFIX.len()) {
            return Some(hint);
        }
    }
    None
}

fn parse_retry_hint_after_prefix(units: &[u16], mut index: usize) -> Option<(f64, f64)> {
    let whitespace_start = index;
    index = skip_js_whitespace(units, index);
    if index == whitespace_start {
        return None;
    }

    let number_start = index;
    while units.get(index).is_some_and(|unit| is_ascii_digit_or_dot(*unit)) {
        index += 1;
    }
    if index == number_start {
        return None;
    }
    let value = parse_js_decimal(&units[number_start..index]);

    index = skip_js_whitespace(units, index);
    let factor = if starts_with_ascii_case_insensitive(units, index, "ms") {
        1.0
    } else {
        match units.get(index).copied().map(ascii_lowercase) {
            Some(unit) if unit == u16::from(b's') => MILLISECONDS_PER_SECOND,
            Some(unit) if unit == u16::from(b'm') => MILLISECONDS_PER_MINUTE,
            _ => return None,
        }
    };
    Some((value, factor))
}

fn skip_js_whitespace(units: &[u16], mut index: usize) -> usize {
    while units.get(index).is_some_and(|unit| is_js_whitespace(*unit)) {
        index += 1;
    }
    index
}

fn starts_with_ascii_case_insensitive(units: &[u16], start: usize, expected: &str) -> bool {
    let Some(candidate) = units.get(start..start + expected.len()) else {
        return false;
    };
    candidate
        .iter()
        .zip(expected.bytes())
        .all(|(actual, expected)| ascii_lowercase(*actual) == u16::from(expected.to_ascii_lowercase()))
}

fn ascii_lowercase(unit: u16) -> u16 {
    if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
        unit + (u16::from(b'a') - u16::from(b'A'))
    } else {
        unit
    }
}

fn is_ascii_digit_or_dot(unit: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&unit) || unit == u16::from(b'.')
}

fn is_js_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x0009..=0x000D | 0x0020 | 0x00A0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F
            | 0x3000 | 0xFEFF
    )
}

fn parse_js_decimal(units: &[u16]) -> f64 {
    let mut number = String::with_capacity(units.len());
    let mut dots = 0;
    let mut digits = 0;
    for unit in units {
        if *unit == u16::from(b'.') {
            dots += 1;
            number.push('.');
        } else if (u16::from(b'0')..=u16::from(b'9')).contains(unit) {
            digits += 1;
            number.push(char::from(*unit as u8));
        } else {
            return f64::NAN;
        }
    }
    if dots > 1 || digits == 0 {
        return f64::NAN;
    }

    if number.starts_with('.') {
        number.insert(0, '0');
    }
    if number.ends_with('.') {
        number.push('0');
    }
    number.parse().unwrap_or(f64::NAN)
}

fn cooldown_ms(value: f64, factor: f64) -> u64 {
    if !value.is_finite() || value <= 0.0 {
        return DEFAULT_COOLDOWN_MS;
    }
    clamp_cooldown_ms(value * factor)
}

fn clamp_cooldown_ms(milliseconds: f64) -> u64 {
    milliseconds.round().clamp(MIN_COOLDOWN_MS, MAX_COOLDOWN_MS) as u64
}

#[cfg(test)]
mod tests {
    use super::{CompactionRetryState, compaction_retry_cooldown_ms};
    use pi_js_compat::js_json::JsString;

    #[test]
    fn explicit_retry_hint_rounds_seconds_to_milliseconds() {
        assert_eq!(
            compaction_retry_cooldown_ms(&JsString::from("429 rate limit; try again in 1.5s")),
            Some(1_500),
        );
    }

    #[test]
    fn missing_or_unusable_hints_use_the_default_cooldown() {
        for message in [
            "429 Too Many Requests",
            "429 rate limit; try again in 0s",
            "429 rate limit; try again in ..s",
        ] {
            assert_eq!(
                compaction_retry_cooldown_ms(&JsString::from(message)),
                Some(60_000),
                "message: {message}",
            );
        }
    }

    #[test]
    fn non_rate_limit_and_quota_failures_have_no_cooldown() {
        for message in [
            "500 upstream error",
            r#"OpenAI API error (429): {"error":{"message":"Your credit balance is exhausted","code":"credit_balance_exhausted"}}"#,
        ] {
            assert_eq!(compaction_retry_cooldown_ms(&JsString::from(message)), None);
        }
    }

    #[test]
    fn compound_retry_hints_sum_minutes_and_seconds() {
        assert_eq!(
            compaction_retry_cooldown_ms(&JsString::from(
                "429 Too Many Requests: Rate limit reached. Please try again in 2m4s.",
            )),
            Some(124_000),
        );
    }

    #[test]
    fn retry_hints_use_milliseconds_minutes_and_the_first_matching_hint() {
        assert_eq!(
            compaction_retry_cooldown_ms(&JsString::from("429 rate limit; try again in 1.5ms")),
            Some(1_000),
        );
        assert_eq!(
            compaction_retry_cooldown_ms(&JsString::from("429 rate limit; try again in 2 min")),
            Some(120_000),
        );
        assert_eq!(
            compaction_retry_cooldown_ms(&JsString::from("429 rate limit; try again in 2s then try again in 3m")),
            Some(2_000),
        );
    }

    #[test]
    fn retry_hint_accepts_all_second_and_minute_spellings() {
        for (unit, cooldown_ms) in [
            ("s", 1_000),
            ("sec", 1_000),
            ("secs", 1_000),
            ("second", 1_000),
            ("seconds", 1_000),
            ("m", 60_000),
            ("min", 60_000),
            ("mins", 60_000),
            ("minute", 60_000),
            ("minutes", 60_000),
        ] {
            let message = JsString::from(format!("429 rate limit; try again in 1{unit}"));
            assert_eq!(
                compaction_retry_cooldown_ms(&message),
                Some(cooldown_ms),
                "unit: {unit}"
            );
        }
    }

    #[test]
    fn retry_hints_are_clamped_to_one_second_and_one_hour() {
        assert_eq!(
            compaction_retry_cooldown_ms(&JsString::from("rate limit; try again in 0.5s")),
            Some(1_000),
        );
        assert_eq!(
            compaction_retry_cooldown_ms(&JsString::from("rate limit; try again in 999m")),
            Some(3_600_000),
        );
    }

    #[test]
    fn three_rate_limited_failures_block_until_cleared() {
        let mut state = CompactionRetryState::default();

        state.record_failure(&JsString::from("429 Too Many Requests"), 0.0);
        assert!(state.should_block_auto_compaction(59_999.0));
        assert!(!state.should_block_auto_compaction(60_000.0));
        state.record_failure(&JsString::from("500 upstream error"), 60_000.0);
        assert!(state.should_block_auto_compaction(59_999.0));
        assert!(!state.should_block_auto_compaction(60_000.0));

        state.record_failure(&JsString::from("429 rate limit"), 60_000.0);
        assert!(!state.should_block_auto_compaction(120_000.0));
        state.record_failure(&JsString::from("429 rate limit"), 120_000.0);
        assert!(state.should_block_auto_compaction(f64::MAX));

        state.clear();
        assert!(!state.should_block_auto_compaction(120_000.0));
    }

    #[test]
    fn retry_hint_scanning_preserves_utf16_and_skips_unmatched_prefixes() {
        let message = JsString::from_utf16(
            "429 rate limit; try again in nope; then try again in 1.25S"
                .encode_utf16()
                .chain([0xD800])
                .collect(),
        );
        assert_eq!(compaction_retry_cooldown_ms(&message), Some(1_250));
    }
}
