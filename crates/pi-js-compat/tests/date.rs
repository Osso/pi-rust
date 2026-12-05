//! `Date.parse` parity for the ECMAScript ISO 8601 and HTTP-date forms.

use jiff::tz::TimeZone;
use pi_js_compat::date::{
    LocalDateFields, LocaleDateFormat, UtcDateTime, date_parse_with_time_zone, days_from_civil, local_date_fields_in,
    to_iso_string, to_locale_string, to_locale_string_in, utc_date_time,
};

fn utc(value: &str) -> f64 {
    date_parse_with_time_zone(value, &TimeZone::UTC)
}

fn chicago(value: &str) -> f64 {
    let zone = TimeZone::get("America/Chicago").expect("tzdb");
    date_parse_with_time_zone(value, &zone)
}

#[test]
fn parses_http_and_iso_dates_in_utc() {
    let cases: &[(&str, f64)] = &[
        ("Sun, 06 Nov 1994 08:49:37 GMT", 784_111_777_000.0),
        ("Sunday, 06-Nov-94 08:49:37 GMT", 784_111_777_000.0),
        ("Sun Nov  6 08:49:37 1994", 784_111_777_000.0),
        ("2020-01-01T00:00:00Z", 1_577_836_800_000.0),
        ("Jan 1 2020", 1_577_836_800_000.0),
        ("1/1/2020", 1_577_836_800_000.0),
        ("2020-01-01T00:00:00.123Z", 1_577_836_800_123.0),
        ("2020-01-01T00:00:00.123456789Z", 1_577_836_800_123.0),
        ("2020-01-01T00:00:00+02:00", 1_577_829_600_000.0),
        ("2020-01-01T00:00:00+0200", 1_577_829_600_000.0),
        ("2020-01-01T00:00:00-02:30", 1_577_845_800_000.0),
        ("2020-01-01T00:00Z", 1_577_836_800_000.0),
        ("2020-01-01 00:00:00Z", 1_577_836_800_000.0),
        ("2020-01-01t00:00:00z", 1_577_836_800_000.0),
        ("2020-01-01", 1_577_836_800_000.0),
        ("2020-01", 1_577_836_800_000.0),
        ("2020", 1_577_836_800_000.0),
        ("2020-1-1", 1_577_836_800_000.0),
        ("2020-01-1", 1_577_836_800_000.0),
        ("2020-001-01", 1_577_836_800_000.0),
        ("2020-01-001", 1_577_836_800_000.0),
        ("2020-02-30T00:00:00Z", 1_583_020_800_000.0),
        ("2020-02-31T00:00:00Z", 1_583_107_200_000.0),
        ("2020-04-31T00:00:00Z", 1_588_291_200_000.0),
        ("2020-01-01T24:00:00Z", 1_577_923_200_000.0),
        ("2020-01-01T24:00Z", 1_577_923_200_000.0),
        ("0000-01-01T00:00:00Z", -62_167_219_200_000.0),
        ("+002020-01-01T00:00:00Z", 1_577_836_800_000.0),
        ("-000001-01-01T00:00:00Z", -62_198_755_200_000.0),
        ("+275760-09-13T00:00:00Z", 8_640_000_000_000_000.0),
        ("-271821-04-20T00:00:00Z", -8_640_000_000_000_000.0),
    ];
    for (input, expected) in cases {
        let parsed = utc(input);
        assert_eq!(parsed.to_bits(), expected.to_bits(), "Date.parse({input:?})");
    }
}

#[test]
fn rejects_values_outside_the_supported_grammar() {
    for input in [
        "",
        "not a date",
        "2020-13-01T00:00:00Z",
        "2020-00-01T00:00:00Z",
        "2020-01-00T00:00:00Z",
        "2020-01-32T00:00:00Z",
        "2020-01-01T00:60:00Z",
        "2020-01-01T23:59:60Z",
        "2020-01-01T24:00:01Z",
        "2020-01-01T24:00:00.5Z",
        "2020-01-01T1:00Z",
        "2020-01-01T01:0Z",
        "2020-01-01T00:00:00+24:00",
        "2020-01-01T00:00:00+00:60",
        "2020-01-01T00:00:00+02",
        "2020-01-01T00:00:00.Z",
        " 2020-01-01T00:00:00Z ",
        "+999999-01-01T00:00:00Z",
        "-999999-01-01T00:00:00Z",
        "+275760-09-13T00:00:00.001Z",
        "-271821-04-19T23:59:59.999Z",
        "2020-1-1T00:00:00Z",
        "2020-001-01T00:00:00Z",
    ] {
        assert!(utc(input).is_nan(), "Date.parse({input:?}) should be NaN");
    }
}

#[test]
fn resolves_zone_less_values_in_the_system_zone() {
    let cases: &[(&str, f64)] = &[
        ("2020-01-01T00:00:00", 1_577_858_400_000.0),
        ("2020-07-01T00:00:00", 1_593_579_600_000.0),
        ("2020-01-01", 1_577_836_800_000.0),
        ("2020-1-1", 1_577_858_400_000.0),
        ("2020-01-01T00:00", 1_577_858_400_000.0),
        ("Sun Nov  6 08:49:37 1994", 784_133_377_000.0),
        ("+010000-01-01T00:00:00", 253_402_322_400_000.0),
        ("-000001-01-01T00:00:00", -62_198_734_164_000.0),
        ("-271821-04-20T00:00:00", -8_639_999_978_964_000.0),
    ];
    for (input, expected) in cases {
        let parsed = chicago(input);
        assert_eq!(parsed.to_bits(), expected.to_bits(), "Date.parse({input:?})");
    }
    assert!(chicago("+275760-09-13T00:00:00").is_nan());
}

#[test]
fn uses_compatible_disambiguation_for_dst_transitions() {
    let cases: &[(&str, f64)] = &[
        ("2020-03-08T01:59:59", 1_583_654_399_000.0),
        ("2020-03-08T02:00:00", 1_583_654_400_000.0),
        ("2020-03-08T02:30:00", 1_583_656_200_000.0),
        ("2020-03-08T03:00:00", 1_583_654_400_000.0),
        ("2020-11-01T01:00:00", 1_604_210_400_000.0),
        ("2020-11-01T01:30:00", 1_604_212_200_000.0),
        ("2020-11-01T02:00:00", 1_604_217_600_000.0),
    ];
    for (input, expected) in cases {
        let parsed = chicago(input);
        assert_eq!(parsed.to_bits(), expected.to_bits(), "Date.parse({input:?})");
    }
}

#[test]
fn legacy_numeric_dates_use_months_and_year_pivots() {
    let cases = [
        ("0", 946_684_800_000.0),
        ("1", 978_307_200_000.0),
        ("2", 980_985_600_000.0),
        ("3", 983_404_800_000.0),
        ("4", 986_083_200_000.0),
        ("5", 988_675_200_000.0),
        ("6", 991_353_600_000.0),
        ("7", 993_945_600_000.0),
        ("8", 996_624_000_000.0),
        ("9", 999_302_400_000.0),
        ("10", 1_001_894_400_000.0),
        ("11", 1_004_572_800_000.0),
        ("12", 1_007_164_800_000.0),
        ("32", 1_956_528_000_000.0),
        ("40", 2_208_988_800_000.0),
        ("49", 2_493_072_000_000.0),
        ("50", -631_152_000_000.0),
        ("70", 0.0),
        ("99", 915_148_800_000.0),
        ("001", 978_307_200_000.0),
        ("049", 2_493_072_000_000.0),
        ("050", -631_152_000_000.0),
        ("+1", 978_307_200_000.0),
        ("-1", 978_307_200_000.0),
        (" 0 ", 946_684_800_000.0),
        ("0Z", 946_684_800_000.0),
        ("00000000000000002020", 1_577_836_800_000.0),
        ("0000", -62_167_219_200_000.0),
        ("10000", 253_402_300_800_000.0),
        ("-000001", -62_198_755_200_000.0),
        ("+000001", -62_135_596_800_000.0),
    ];
    for (input, expected) in cases {
        assert_eq!(utc(input), expected, "{input}");
    }
    for value in 13..=31 {
        assert!(utc(&value.to_string()).is_nan(), "{value}");
    }
    for invalid in ["013", "275761", "999999", "1x"] {
        assert!(utc(invalid).is_nan(), "{invalid}");
    }
    assert_eq!(chicago("1"), 978_328_800_000.0);
    assert_eq!(chicago("2020Z"), 1_577_836_800_000.0);
    assert_eq!(chicago("2020"), 1_577_836_800_000.0);
}

#[test]
fn legacy_month_dates_normalize_days_and_distinguish_second_grammars() {
    for (input, expected) in [
        ("January 1, 2020", 1_577_836_800_000.0),
        ("1 Jan 2020", 1_577_836_800_000.0),
        ("2020 Jan 1", 1_577_836_800_000.0),
        ("jan 1 20", 1_577_836_800_000.0),
        ("1/2/20", 1_577_923_200_000.0),
        ("2/30/2020", 1_583_020_800_000.0),
        ("4/31/2020", 1_588_291_200_000.0),
        ("Fri, 01 Jan 1960 00:00:00 GMT", -315_619_200_000.0),
        ("Friday, 01-Jan-60 00:00:00 GMT", -315_619_200_000.0),
        ("Jan 1 1960 00:00:00 UTC", -315_619_200_000.0),
        ("Jan 1 1960 00:00:00 +0200", -315_626_400_000.0),
        ("Jan 1 1960 00:00:00 -0600", -315_597_600_000.0),
        ("Jan 1 1960 00:00:59 GMT", -315_619_141_000.0),
        ("Jan 1 1960 00:00:60 GMT", -315_619_200_000.0),
        ("Jan 1 1960 00:00:61 GMT", -315_619_200_000.0),
        ("Jan 1 1960 00:00:99 GMT", -315_619_200_000.0),
    ] {
        assert_eq!(utc(input), expected, "{input}");
    }
    for (input, expected) in [
        ("Fri Jan  1 00:00:00 1960", -315_597_600_000.0),
        ("Mar 8 2020 02:30:00", 1_583_656_200_000.0),
        ("Nov 1 2020 01:30:00", 1_604_212_200_000.0),
    ] {
        assert_eq!(chicago(input), expected, "{input}");
    }
    for invalid in [
        "13/1/2020",
        "1/0/2020",
        "Jan 0 2020",
        "Jan 32 2020",
        "Foo 1 2020",
        "1/1/1960 00:00:60",
    ] {
        assert!(utc(invalid).is_nan(), "{invalid}");
    }
}

#[test]
fn locale_date_format_has_fixed_us_punctuation_and_clock() {
    let zone = TimeZone::get("America/New_York").unwrap();
    let cases = [
        (1_577_941_200_999.75, "1/2/2020, 12:00:00 AM"),
        (1_577_984_400_000.0, "1/2/2020, 12:00:00 PM"),
        (1_607_889_845_123.0, "12/13/2020, 3:04:05 PM"),
        (1_583_650_799_999.0, "3/8/2020, 1:59:59 AM"),
        (1_583_650_800_000.0, "3/8/2020, 3:00:00 AM"),
        (1_604_210_399_999.0, "11/1/2020, 1:59:59 AM"),
        (1_604_210_400_000.0, "11/1/2020, 1:00:00 AM"),
    ];
    for (millis, expected) in cases {
        assert_eq!(
            to_locale_string_in(millis, LocaleDateFormat::DateTimeEnUs, &zone),
            expected
        );
    }
}

#[test]
fn locale_date_format_uses_process_zone_but_not_process_locale() {
    const CHILD_MARKER: &str = "PI_TEST_LOCAL_DATE_CHILD";
    if std::env::var_os(CHILD_MARKER).is_some() {
        assert_eq!(
            to_locale_string(1_577_941_200_000.0, LocaleDateFormat::DateTimeEnUs),
            "1/2/2020, 12:00:00 AM"
        );
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "date::locale_date_format_uses_process_zone_but_not_process_locale",
        ])
        .env(CHILD_MARKER, "1")
        .env("TZ", "America/New_York")
        .env("LC_ALL", "fr_FR.UTF-8")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
}

#[test]
fn days_from_civil_matches_known_dates() {
    assert_eq!(days_from_civil(1970, 1, 1), 0);
    assert_eq!(days_from_civil(1969, 12, 31), -1);
    assert_eq!(days_from_civil(2000, 2, 29), 11_016);
    assert_eq!(days_from_civil(2020, 1, 1), 18_262);
    assert_eq!(days_from_civil(0, 1, 1), -719_528);
}

#[test]
fn reads_local_date_fields_like_date_getters() {
    let zone = TimeZone::get("America/Chicago").expect("tzdb");
    // 2026-01-01T05:30:00Z is 2025-12-31 23:30 in Chicago (UTC-6).
    assert_eq!(
        local_date_fields_in(1_767_245_400_000, &zone),
        Some(LocalDateFields {
            year: 2025,
            month: 11,
            day: 31,
            hours: 23,
            minutes: 30,
        })
    );
    assert_eq!(
        local_date_fields_in(0, &TimeZone::UTC),
        Some(LocalDateFields {
            year: 1970,
            month: 0,
            day: 1,
            hours: 0,
            minutes: 0,
        })
    );
    assert_eq!(local_date_fields_in(8_640_000_000_000_001, &TimeZone::UTC), None);
}

#[test]
fn formats_iso_strings_like_date_to_iso_string() {
    // Values from `new Date(ms).toISOString()` in Node.
    let cases: &[(i64, &str)] = &[
        (0, "1970-01-01T00:00:00.000Z"),
        (1_700_000_000_123, "2023-11-14T22:13:20.123Z"),
        (-1, "1969-12-31T23:59:59.999Z"),
        (951_782_400_000, "2000-02-29T00:00:00.000Z"),
        (253_402_300_800_000, "+010000-01-01T00:00:00.000Z"),
        (-62_198_755_200_000, "-000001-01-01T00:00:00.000Z"),
    ];
    for (millis, expected) in cases {
        assert_eq!(to_iso_string(*millis), *expected, "{millis}");
    }
}

#[test]
fn splits_epoch_millis_into_utc_fields() {
    assert_eq!(
        utc_date_time(1_700_000_000_123),
        UtcDateTime {
            year: 2023,
            month: 11,
            day: 14,
            hour: 22,
            minute: 13,
            second: 20,
            millisecond: 123,
        }
    );
}

#[test]
fn date_construction_clips_fractional_milliseconds_and_inclusive_bounds() {
    use pi_js_compat::date::time_clip_millis;
    for (input, expected) in [
        (-0.5, Some(0)),
        (0.5, Some(0)),
        (-1000.9, Some(-1000)),
        (1000.9, Some(1000)),
        (-0.0, Some(0)),
        (-8_640_000_000_000_000.0, Some(-8_640_000_000_000_000)),
        (8_640_000_000_000_000.0, Some(8_640_000_000_000_000)),
        (-8_640_000_000_000_001.0, None),
        (8_640_000_000_000_001.0, None),
        (f64::NAN, None),
        (f64::INFINITY, None),
        (f64::NEG_INFINITY, None),
    ] {
        assert_eq!(time_clip_millis(input), expected, "{input:?}");
    }
}

#[test]
fn locale_date_formats_cover_wide_years_and_invalid_dates() {
    use LocaleDateFormat::{DateTimeEnUs, TimeEnGb, TimeEnUs};
    let zone = TimeZone::UTC;
    for (millis, full, us, gb) in [
        (
            -8_640_000_000_000_000.0,
            "4/20/271822, 12:00:00 AM",
            "12:00:00 AM",
            "00:00:00",
        ),
        (
            8_640_000_000_000_000.0,
            "9/13/275760, 12:00:00 AM",
            "12:00:00 AM",
            "00:00:00",
        ),
        (-62_167_219_200_000.0, "1/1/1, 12:00:00 AM", "12:00:00 AM", "00:00:00"),
        (
            253_402_300_800_000.0,
            "1/1/10000, 12:00:00 AM",
            "12:00:00 AM",
            "00:00:00",
        ),
        (-0.5, "1/1/1970, 12:00:00 AM", "12:00:00 AM", "00:00:00"),
        (-1000.9, "12/31/1969, 11:59:59 PM", "11:59:59 PM", "23:59:59"),
    ] {
        for (format, expected) in [(DateTimeEnUs, full), (TimeEnUs, us), (TimeEnGb, gb)] {
            assert_eq!(
                to_locale_string_in(millis, format, &zone),
                expected,
                "{millis} {format:?}"
            );
        }
    }
    for invalid in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        -8_640_000_000_000_001.0,
        8_640_000_000_000_001.0,
    ] {
        for format in [DateTimeEnUs, TimeEnUs, TimeEnGb] {
            assert_eq!(
                to_locale_string_in(invalid, format, &zone),
                "Invalid Date",
                "{invalid} {format:?}"
            );
        }
    }
}

#[test]
fn local_date_fields_preserve_gregorian_year_and_offset_at_range_edges() {
    let zone = TimeZone::get("America/Chicago").unwrap();
    for (millis, year, month, day, hours, minutes, text) in [
        (-8_640_000_000_000_000, -271821, 3, 19, 18, 9, "4/19/271822, 6:09:24 PM"),
        (8_640_000_000_000_000, 275760, 8, 12, 19, 0, "9/12/275760, 7:00:00 PM"),
        (253_402_300_800_000, 9999, 11, 31, 18, 0, "12/31/9999, 6:00:00 PM"),
        (-62_167_219_200_000, -1, 11, 31, 18, 9, "12/31/2, 6:09:24 PM"),
    ] {
        assert_eq!(
            local_date_fields_in(millis, &zone),
            Some(LocalDateFields {
                year,
                month,
                day,
                hours,
                minutes
            }),
            "{millis}"
        );
        assert_eq!(
            to_locale_string_in(millis as f64, LocaleDateFormat::DateTimeEnUs, &zone),
            text
        );
    }
}
