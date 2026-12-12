//! `String.prototype.localeCompare` / `Intl.Collator` ordering.

use std::cell::RefCell;
use std::cmp::Ordering;

use icu_collator::options::{CollatorOptions, Strength};
use icu_collator::{Collator, CollatorBorrowed, CollatorPreferences};
use icu_locale_core::Locale;

/// `String.prototype.localeCompare` in the host locale, like Node.
pub fn locale_compare(left: &str, right: &str) -> Ordering {
    HOST_COLLATOR.with(|collator| collator.borrow().compare(left, right))
}

/// Compare lossless JavaScript UTF-16 strings in the host locale.
#[cfg(unix)]
pub fn locale_compare_utf16(left: &[u16], right: &[u16]) -> Ordering {
    // UChar::from(Vec<u16>) adopts code units without repairing unpaired surrogates.
    let left = rust_icu_ustring::UChar::from(left.to_vec());
    let right = rust_icu_ustring::UChar::from(right.to_vec());
    HOST_UTF16_COLLATOR.with(|collator| collator.strcoll(&left, &right))
}

/// The Windows SDK does not supply the versioned ICU4C development libraries.
#[cfg(windows)]
pub fn locale_compare_utf16(left: &[u16], right: &[u16]) -> Ordering {
    locale_compare(&collation_text(left), &collation_text(right))
}

// ICU gives surrogates implicit weights immediately before private use. Encode
// each lone surrogate under the first private-use character, escaping that
// character after all 2048 surrogates so real private-use text stays distinct.
#[cfg(windows)]
fn collation_text(units: &[u16]) -> String {
    const ESCAPE: char = '\u{e000}';
    let mut text = String::with_capacity(units.len());
    for scalar in char::decode_utf16(units.iter().copied()) {
        match scalar {
            Ok(ESCAPE) => text.push_str("\u{e000}\u{e800}"),
            Ok(c) => text.push(c),
            Err(error) => {
                let offset = error.unpaired_surrogate() - 0xd800;
                text.push(ESCAPE);
                text.push(char::from_u32(ESCAPE as u32 + u32::from(offset)).expect("private-use scalar"));
            }
        }
    }
    text
}

/// `new Intl.Collator(locale).compare(left, right)` for an explicit locale.
pub fn compare_in_locale(left: &str, right: &str, locale: &str) -> Ordering {
    build_collator(locale).compare(left, right)
}

thread_local! {
    /// `Collator` holds `Rc` payloads, so it is not `Sync`; one per thread.
    static HOST_COLLATOR: RefCell<CollatorBorrowed<'static>> =
        RefCell::new(build_collator(&host_locale()));
    // Node's ICU4C supports UTF-16 code units outside Rust's Unicode-scalar string domain.
    #[cfg(unix)]
    static HOST_UTF16_COLLATOR: rust_icu_ucol::UCollator =
        rust_icu_ucol::UCollator::try_from(host_locale().as_str())
            .expect("ICU4C must initialize the host-locale UTF-16 collator");
}

fn build_collator(locale: &str) -> CollatorBorrowed<'static> {
    let locale: Locale = locale
        .parse()
        .unwrap_or_else(|_| "und".parse().expect("und is a valid locale"));
    let mut options = CollatorOptions::default();
    options.strength = Some(Strength::Tertiary);
    Collator::try_new(CollatorPreferences::from(&locale), options).unwrap_or_else(|_| {
        Collator::try_new(CollatorPreferences::default(), CollatorOptions::default()).expect("root collator")
    })
}

/// ICU's default locale comes from the environment; so does Node's.
pub fn host_locale() -> String {
    locale_from_env(crate::process_env::get)
}

/// ICU4C `uprv_getPOSIXIDForDefaultLocale`: LC_ALL, then LC_MESSAGES, then LANG (LC_COLLATE is ignored).
fn locale_from_env(get: impl Fn(&str) -> Option<String>) -> String {
    let raw = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|name| get(name).filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "und".to_owned());
    let language = raw.split(['.', '@']).next().unwrap_or("und");
    let normalized = language.replace('_', "-");
    if normalized.is_empty() {
        "und".to_owned()
    } else {
        normalized
    }
}

#[cfg(test)]
mod tests {
    use super::locale_from_env;

    fn resolve(vars: &[(&str, &str)]) -> String {
        locale_from_env(|name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn default_locale_follows_icu_environment_precedence() {
        let lang = ("LANG", "en_US.UTF-8");
        assert_eq!(resolve(&[lang, ("LC_COLLATE", "sv_SE.UTF-8")]), "en-US");
        assert_eq!(resolve(&[lang, ("LC_CTYPE", "sv_SE.UTF-8")]), "en-US");
        assert_eq!(resolve(&[lang, ("LC_MESSAGES", "sv_SE.UTF-8")]), "sv-SE");
        assert_eq!(resolve(&[lang, ("LC_ALL", "sv_SE.UTF-8")]), "sv-SE");
        assert_eq!(resolve(&[("LANG", "sv_SE.UTF-8"), ("LC_ALL", "")]), "sv-SE");
        assert_eq!(resolve(&[]), "und");
    }
}
