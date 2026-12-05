//! Differential proof for `locale_compare` against Node's `Intl.Collator`.

use pi_js_compat::{compare_in_locale, host_locale, locale_compare};

const PAIRS: &[[&str; 2]] = &[
    ["", ""],
    ["", "a"],
    ["a", ""],
    ["a", "a"],
    ["a", "A"],
    ["A", "a"],
    ["a", "b"],
    ["B", "a"],
    ["a", "á"],
    ["á", "a"],
    ["á", "Á"],
    ["ä", "å"],
    ["å", "ä"],
    ["ö", "ø"],
    ["ø", "œ"],
    ["ß", "ss"],
    ["ss", "ß"],
    ["straße", "strasse"],
    ["STRASSE", "straße"],
    ["é", "e\u{301}"],
    ["e\u{301}", "é"],
    ["ñ", "n"],
    ["ü", "u"],
    ["ł", "l"],
    ["æ", "ae"],
    ["Æ", "ae"],
    ["ı", "i"],
    ["I", "ı"],
    ["file1", "file2"],
    ["file2", "file10"],
    ["file02", "file2"],
    ["1", "2"],
    ["10", "2"],
    ["01", "1"],
    ["001", "01"],
    ["a-b", "ab"],
    ["ab", "a-b"],
    ["a_b", "a-b"],
    ["a.b", "a b"],
    ["a b", "a.b"],
    ["a/b", "a-b"],
    ["a+b", "a@b"],
    ["co-op", "coop"],
    ["co op", "co-op"],
    ["Co-Op", "co-op"],
    ["Ångström", "Angstrom"],
    ["ängström", "Ångström"],
    ["中文", "日本語"],
    ["日本語", "한국어"],
    ["한국어", "中文"],
    ["русский", "ελληνικά"],
    ["ελληνικά", "عربي"],
    ["عربي", "עברית"],
    ["😀", "😁"],
    ["😁", "🎉"],
    ["a😀", "a😁"],
    ["Z", "z"],
    ["z", "Z"],
    ["abc", "ABC"],
    ["ABC", "abc"],
    ["a", "A "],
    ["a ", "a"],
];

#[test]
fn host_locale_compare_uses_the_resolved_environment_locale() {
    let locale = host_locale();
    for [left, right] in PAIRS {
        assert_eq!(
            locale_compare(left, right),
            compare_in_locale(left, right, &locale),
            "{left:?} vs {right:?} in {locale}"
        );
    }
}

#[test]
fn utf16_collation_distinguishes_raw_surrogates_in_en_us() {
    use pi_js_compat::collator::locale_compare_utf16;
    use std::cmp::Ordering::{Equal, Greater, Less};
    const CHILD: &str = "PI_UTF16_COLLATION_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "differential_locale_compare::utf16_collation_distinguishes_raw_surrogates_in_en_us",
            ])
            .env(CHILD, "1")
            .env("LC_ALL", "en_US.UTF-8")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}");
        assert!(stdout.contains("1 passed"), "{stdout}");
        return;
    }
    for (left, right, expected) in [
        (&[0xd800][..], &[0xd801][..], Less),
        (&[0xd800], &[0xdc00], Less),
        (&[0xdc00], &[0xfffd], Less),
        (&[0xd800], &[0xfffd], Less),
        (&[0x78, 0xd800, 0x61], &[0x78, 0xfffd, 0x61], Less),
        (&[0xd800, 0xe1], &[0xe1, 0xd800], Greater),
        (&[0xd800, 0xdc00], &[0xd800, 0xd800], Less),
        (&[0xd800, 0xdc00], &[0xd800, 0xdc00], Equal),
    ] {
        assert_eq!(locale_compare_utf16(left, right), expected, "{left:x?} vs {right:x?}");
        assert_eq!(locale_compare_utf16(right, left), expected.reverse());
    }
    for (left, right, expected) in [
        ("a", "A", Less),
        ("10", "2", Less),
        ("😀", "😁", Less),
        ("é", "e\u{301}", Equal),
    ] {
        let left_units: Vec<_> = left.encode_utf16().collect();
        let right_units: Vec<_> = right.encode_utf16().collect();
        assert_eq!(locale_compare_utf16(&left_units, &right_units), expected);
        assert_eq!(locale_compare(left, right), expected);
    }
}

#[test]
fn utf16_collation_initialization_failure_does_not_replace_raw_units() {
    use pi_js_compat::collator::locale_compare_utf16;
    use std::cmp::Ordering;
    const CHILD: &str = "PI_COLLATION_INIT_FAILURE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        assert_eq!(compare_in_locale("z", "å", "sv"), Ordering::Less);
        assert_eq!(compare_in_locale("z", "å", "en-US"), Ordering::Greater);
        let failure = std::panic::catch_unwind(|| locale_compare_utf16(&[0xd800], &[0xd801]))
            .expect_err("ICU initialization failure must not silently repair raw units");
        let message = failure
            .downcast_ref::<String>()
            .expect("ICU initialization panic message");
        assert!(
            message.contains("ICU4C must initialize the host-locale UTF-16 collator"),
            "{message}"
        );
        assert_eq!(compare_in_locale("z", "å", "sv"), Ordering::Less);
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "differential_locale_compare::utf16_collation_initialization_failure_does_not_replace_raw_units",
        ])
        .env(CHILD, "1")
        .env("LC_ALL", "x".repeat(4096))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}
