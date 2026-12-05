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
