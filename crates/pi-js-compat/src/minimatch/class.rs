//! POSIX character class parsing (`brace-expressions.ts`).
use super::units::*;
use crate::js_json::JsString;

use super::escape::{brace_escape, regexp_escape};

const POSIX_CLASSES: &[(&str, &str, bool, bool)] = &[
    ("[:alnum:]", "\\p{L}\\p{Nl}\\p{Nd}", true, false),
    ("[:alpha:]", "\\p{L}\\p{Nl}", true, false),
    ("[:ascii:]", "\\x00-\\x7f", false, false),
    ("[:blank:]", "\\p{Zs}\\t", true, false),
    ("[:cntrl:]", "\\p{Cc}", true, false),
    ("[:digit:]", "\\p{Nd}", true, false),
    ("[:graph:]", "\\p{Z}\\p{C}", true, true),
    ("[:lower:]", "\\p{Ll}", true, false),
    ("[:print:]", "\\p{C}", true, true),
    ("[:punct:]", "\\p{P}", true, false),
    ("[:space:]", "\\p{Z}\\t\\r\\n\\v\\f", true, false),
    ("[:upper:]", "\\p{Lu}", true, false),
    ("[:word:]", "\\p{L}\\p{Nl}\\p{Nd}\\p{Pc}", true, false),
    ("[:xdigit:]", "A-Fa-f0-9", false, false),
];

pub(crate) struct ParsedClass {
    pub source: JsString,
    pub needs_uflag: bool,
    pub consumed: usize,
    pub magic: bool,
}

pub(crate) fn parse_class(glob: &[u16], position: usize) -> ParsedClass {
    debug_assert_eq!(glob.get(position), Some(&OPEN_BRACKET));
    let mut state = ClassState::default();
    let negate = matches!(glob.get(position + 1).copied(), Some(BANG | CARET));
    let mut index = position + 1 + usize::from(negate);
    let mut saw_start = false;
    let mut escaping = false;
    let mut end_position = position;

    while index < glob.len() {
        let character = glob[index];
        if character == CLOSE_BRACKET && saw_start && !escaping {
            end_position = index + 1;
            break;
        }
        saw_start = true;
        if character == BACKSLASH && !escaping {
            escaping = true;
            index += 1;
            continue;
        }
        if let Some(posix) = unescaped_posix_class(glob, index, escaping) {
            if !state.add_posix(&posix) {
                return invalid_class(glob.len() - position);
            }
            index += posix.consumed;
            continue;
        }
        escaping = false;
        index += state.add_character(glob, index, character);
    }

    if end_position < index {
        return ParsedClass {
            source: JsString::default(),
            needs_uflag: false,
            consumed: 0,
            magic: false,
        };
    }
    render_class(
        &state.ranges,
        &state.negs,
        negate,
        state.uflag,
        end_position - position,
        glob.len() - position,
    )
}

#[derive(Default)]
struct ClassState {
    ranges: Vec<JsString>,
    negs: Vec<JsString>,
    uflag: bool,
    range_start: Option<u16>,
}

impl ClassState {
    fn add_posix(&mut self, posix: &PosixClass) -> bool {
        if self.range_start.is_some() {
            return false;
        }
        let target = if posix.negated {
            &mut self.negs
        } else {
            &mut self.ranges
        };
        target.push(JsString::from(posix.replacement));
        self.uflag = self.uflag || posix.needs_uflag;
        true
    }

    fn add_character(&mut self, glob: &[u16], index: usize, character: u16) -> usize {
        if let Some(start) = self.range_start.take() {
            if character > start {
                self.ranges.push(JsString::join(
                    [brace_escape(start), JsString::from("-"), brace_escape(character)],
                    "",
                ));
            } else if character == start {
                self.ranges.push(brace_escape(character));
            }
            return 1;
        }
        if glob.get(index + 1) == Some(&DASH) {
            if glob.get(index + 2) == Some(&CLOSE_BRACKET) {
                self.ranges
                    .push(JsString::join([brace_escape(character), JsString::from("-")], ""));
            } else {
                self.range_start = Some(character);
            }
            return 2;
        }
        self.ranges.push(brace_escape(character));
        1
    }
}

fn invalid_class(consumed: usize) -> ParsedClass {
    ParsedClass {
        source: JsString::from("$."),
        needs_uflag: false,
        consumed,
        magic: true,
    }
}

struct PosixClass {
    consumed: usize,
    replacement: &'static str,
    needs_uflag: bool,
    negated: bool,
}

fn unescaped_posix_class(glob: &[u16], index: usize, escaping: bool) -> Option<PosixClass> {
    if escaping || glob[index] != OPEN_BRACKET {
        return None;
    }
    find_posix_class(&glob[index..])
}

fn find_posix_class(glob: &[u16]) -> Option<PosixClass> {
    POSIX_CLASSES
        .iter()
        .find_map(|&(name, replacement, needs_uflag, negated)| {
            let name_chars: Vec<u16> = name.encode_utf16().collect();
            glob.starts_with(&name_chars).then_some(PosixClass {
                consumed: name_chars.len(),
                replacement,
                needs_uflag,
                negated,
            })
        })
}

fn render_class(
    ranges: &[JsString],
    negs: &[JsString],
    negate: bool,
    uflag: bool,
    consumed: usize,
    invalid_consumed: usize,
) -> ParsedClass {
    if ranges.is_empty() && negs.is_empty() {
        return invalid_class(invalid_consumed);
    }
    if let Some(single) = single_class_character(ranges, negs, negate) {
        return ParsedClass {
            source: regexp_escape(&JsString::from_utf16(vec![single])),
            needs_uflag: false,
            consumed,
            magic: false,
        };
    }

    let joined_ranges = JsString::join(ranges.iter(), "");
    let joined_negs = JsString::join(negs.iter(), "");
    let sranges = JsString::join(
        [
            JsString::from("["),
            JsString::from(if negate { "^" } else { "" }),
            joined_ranges,
            JsString::from("]"),
        ],
        "",
    );
    let snegs = JsString::join(
        [
            JsString::from("["),
            JsString::from(if negate { "" } else { "^" }),
            joined_negs,
            JsString::from("]"),
        ],
        "",
    );
    let combined = if !ranges.is_empty() && !negs.is_empty() {
        JsString::join(
            [
                JsString::from("("),
                sranges,
                JsString::from("|"),
                snegs,
                JsString::from(")"),
            ],
            "",
        )
    } else if !ranges.is_empty() {
        sranges
    } else {
        snegs
    };
    ParsedClass {
        source: combined,
        needs_uflag: uflag,
        consumed,
        magic: true,
    }
}

fn single_class_character(ranges: &[JsString], negs: &[JsString], negate: bool) -> Option<u16> {
    if !negs.is_empty() || ranges.len() != 1 || negate {
        return None;
    }
    match ranges[0].units() {
        [single] | [BACKSLASH, single] => Some(*single),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_class;

    #[test]
    fn parses_posix_classes_with_literal_ranges_and_flags() {
        for (pattern, source, needs_uflag, consumed, magic) in [
            ("[[:ascii:]]x", r"[\x00-\x7f]", false, 11, true),
            (
                "[[:alpha:][:graph:]a]x",
                r"([\p{L}\p{Nl}a]|[^\p{Z}\p{C}])",
                true,
                21,
                true,
            ),
            ("[![:graph:]]x", r"[\p{Z}\p{C}]", true, 12, true),
            ("[[:foo:]]", r"[\[:foo:]", false, 8, true),
            (r"[\[:alpha:]]", r"[\[:alpha:]", false, 11, true),
        ] {
            let units: Vec<u16> = pattern.encode_utf16().collect();
            let parsed = parse_class(&units, 0);
            assert_eq!(parsed.source, source, "{pattern}");
            assert_eq!(parsed.needs_uflag, needs_uflag, "{pattern}");
            assert_eq!(parsed.consumed, consumed, "{pattern}");
            assert_eq!(parsed.magic, magic, "{pattern}");
        }
    }

    #[test]
    fn rejects_posix_class_as_range_end_and_consumes_remaining_units() {
        let units: Vec<u16> = "pre[a-[:digit:]]tail".encode_utf16().collect();
        let parsed = parse_class(&units, 3);
        assert_eq!(parsed.source, "$.");
        assert!(!parsed.needs_uflag);
        assert_eq!(parsed.consumed, 17);
        assert!(parsed.magic);
    }
}
