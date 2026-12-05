use std::sync::Arc;

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_regex::{JsCaptures, JsRegex};

#[test]
fn owned_capture_iteration_and_callbacks_preserve_raw_match_order() {
    let units = [0xd83d, 0xde00, 0xd800];
    for (pattern, flags, ranges) in [
        ("(.)", "", vec![0..1, 1..2, 2..3]),
        ("(.)", "u", vec![0..2, 2..3]),
        ("(.)", "v", vec![0..2, 2..3]),
        ("()", "", vec![0..0, 1..1, 2..2, 3..3]),
        ("()", "u", vec![0..0, 2..2, 3..3]),
        ("()", "v", vec![0..0, 2..2, 3..3]),
    ] {
        let expected: Vec<_> = ranges
            .iter()
            .map(|range| (range.clone(), JsString::from_utf16(units[range.clone()].to_vec())))
            .collect();
        let mut callbacks = Vec::new();
        let captures: std::vec::IntoIter<JsCaptures> = {
            let regex = JsRegex::with_flags(pattern, flags).unwrap();
            let mut delivered = Vec::new();
            regex.for_each_match_range(&units, |range| delivered.push(range));
            assert_eq!(delivered, ranges, "pattern={pattern} flags={flags}");
            let text = JsString::from_utf16(units.to_vec());
            regex.replace_all_with(&text, |capture| {
                callbacks.push(capture.clone());
                JsString::default()
            });
            regex.captures_iter(&text)
        };
        for actual in [captures, callbacks.into_iter()] {
            let groups: Vec<_> = actual
                .map(|capture| {
                    let group = capture.get(1).unwrap();
                    assert_eq!(capture.get(0).unwrap().range(), group.range());
                    (group.range(), group.text())
                })
                .collect();
            assert_eq!(groups, expected, "pattern={pattern} flags={flags}");
        }
    }
}

#[test]
fn prefix_matching_treats_utf16_suffix_as_independent_input() {
    let word = [0x61, 0x62];
    let suffix = &word[1..];
    for flags in ["", "u", "v"] {
        for (pattern, units, expected) in [
            ("^b", suffix, true),
            (r"\bb", suffix, true),
            ("(?<=a)b", suffix, false),
            ("(?<!a)b", suffix, true),
            ("b", &word[..], false),
            ("(?=b)", &word[..], false),
            ("(?=b)", suffix, true),
            ("", suffix, true),
            ("", &[][..], true),
            ("$", suffix, false),
            ("$", &[][..], true),
            (".", &[][..], false),
        ] {
            let regex = JsRegex::with_flags(pattern, flags).unwrap();
            assert_eq!(regex.matches_prefix(units), expected, "pattern={pattern} flags={flags}");
        }
    }

    let pair = [0xd83d, 0xde00];
    for flags in ["", "u", "v"] {
        let unicode = !flags.is_empty();
        let high = JsRegex::with_flags(r"\uD83D", flags).unwrap();
        assert!(high.matches_prefix(&pair[..1]));
        assert_eq!(high.matches_prefix(&pair), !unicode);
        let low = JsRegex::with_flags(r"\uDE00", flags).unwrap();
        assert!(low.matches_prefix(&pair[1..]));
        assert!(!low.matches_prefix(&pair));
        let single = JsRegex::with_flags("^.$", flags).unwrap();
        assert!(single.matches_prefix(&pair[..1]));
        assert_eq!(single.matches_prefix(&pair), unicode);
    }
}

#[test]
fn shared_capture_search_preserves_utf16_offsets_and_groups() {
    let units = [0x61, 0xd83d, 0xde00, 0xd800];
    for (flags, range) in [("", 2..3), ("u", 1..3), ("v", 1..3)] {
        let regex = JsRegex::with_flags("(?<letter>.)(z)?", flags).unwrap();
        let input = Arc::new(JsString::from_utf16(units.to_vec()));
        assert!(regex.captures_from_shared(&input, units.len()).is_none());
        let captures = regex.captures_from_shared(&input, 2).unwrap();
        drop(input);

        assert_eq!(captures.len(), 3);
        let expected = JsString::from_utf16(units[range.clone()].to_vec());
        for group in [captures.get(0), captures.get(1), captures.name("letter")] {
            let group = group.unwrap();
            assert_eq!(group.range(), range);
            assert_eq!(group.text(), expected);
        }
        assert!(captures.get(2).is_none());
    }
}
