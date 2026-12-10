//! Regular-expression generation for parsed glob ASTs (`ast.ts` `toRegExpSource`).
use super::super::class::parse_class;
use super::super::escape::{regexp_escape, unescape};
use super::super::units::*;
use super::{Ast, AstPart, ExtKind, MmPattern, NodeId};
use crate::js_json::JsString;
use crate::js_regex::JsRegex as Regex;

const START_NO_TRAVERSAL: &str = "(?!(?:^|/)\\.\\.?(?:$|/))";
const START_NO_DOT: &str = "(?!\\.)";
const QMARK: &str = "[^/]";
const STAR_SOURCE: &str = "[^/]*?";
const STAR_NO_EMPTY: &str = "[^/]+?";

const RE_SPECIALS: &str = "().*{}+?[]^$\\!";
const JUST_DOTS: &[&str] = &["..", "."];
const ADD_PATTERN_START: &[u16] = &[OPEN_BRACKET, DOT];

impl Ast {
    pub(crate) fn mm_pattern(&mut self) -> MmPattern {
        let glob = self.to_string(self.root);
        let (source, body, has_magic, _uflag) = self.regexp_source(self.root, None);
        let any_magic = has_magic
            || self.nodes[self.root].has_magic.unwrap_or(false)
            || (self.options.nocase && !self.options.nocase_magic_only && has_case_variants(&glob));
        if !any_magic {
            return MmPattern::Literal(body);
        }
        let pattern = JsString::from("^") + &source + "$";
        let flags = match (self.options.nocase, _uflag) {
            (true, true) => "iu",
            (true, false) => "i",
            (false, true) => "u",
            (false, false) => "",
        };
        match Regex::with_flags(&pattern, flags) {
            Ok(regex) => MmPattern::Regex(regex),
            Err(_) => MmPattern::Invalid,
        }
    }

    fn regexp_source(&mut self, node: NodeId, allow_dot: Option<bool>) -> (JsString, JsString, bool, bool) {
        let dot = allow_dot.unwrap_or(self.options.dot);
        if node == self.root {
            self.flatten(node);
            self.fill_negs();
        }
        if self.nodes[node].kind.is_none() {
            return self.plain_regexp_source(node, allow_dot, dot);
        }
        self.extglob_regexp_source(node, allow_dot, dot)
    }

    fn plain_regexp_source(
        &mut self,
        node: NodeId,
        allow_dot: Option<bool>,
        dot: bool,
    ) -> (JsString, JsString, bool, bool) {
        let is_start = self.is_start(node);
        let is_end = self.is_end(node);
        let no_empty = is_start
            && is_end
            && !self.nodes[node]
                .parts
                .iter()
                .any(|part| !matches!(part, AstPart::Str(_)));
        let (source, has_magic, uflag) = self.plain_parts_source(node, allow_dot, no_empty);
        self.nodes[node].has_magic = Some(has_magic);
        self.nodes[node].uflag = self.nodes[node].uflag || uflag;
        let start = if is_start {
            self.start_anchor(node, &source, dot, allow_dot)
        } else {
            ""
        };
        let end = if self.is_negative_tail(node, is_end) {
            "(?:$|\\/)"
        } else {
            ""
        };
        let final_source = JsString::join(
            [JsString::from(start), JsString::from(&source), JsString::from(end)],
            "",
        );
        (final_source, unescape(&source), has_magic, self.nodes[node].uflag)
    }

    /// Concatenates the regexp sources of a plain node's parts; returns source, magic and uflag.
    fn plain_parts_source(&mut self, node: NodeId, allow_dot: Option<bool>, no_empty: bool) -> (JsString, bool, bool) {
        let mut has_magic = self.has_magic(node).unwrap_or(false);
        let mut uflag = false;
        let mut source = JsString::default();
        for part in self.nodes[node].parts.clone() {
            match part {
                AstPart::Str(value) => {
                    let (regex, _body, magic, needs_uflag) = parse_glob(&value, has_magic, no_empty);
                    has_magic = magic;
                    uflag = uflag || needs_uflag;
                    source.push_str(&regex);
                }
                AstPart::Node(child) => {
                    let (regex, _body, magic, needs_uflag) = self.regexp_source(child, allow_dot);
                    has_magic = has_magic || magic;
                    uflag = uflag || needs_uflag;
                    source.push_str(&regex);
                }
            }
        }
        (source, has_magic, uflag)
    }

    fn start_anchor(&self, node: NodeId, source: &JsString, dot: bool, allow_dot: Option<bool>) -> &'static str {
        let Some(AstPart::Str(first)) = self.nodes[node].parts.first() else {
            return "";
        };
        let dot_traversal_allowed = self.nodes[node].parts.len() == 1 && JUST_DOTS.iter().any(|dots| first == dots);
        if dot_traversal_allowed {
            return "";
        }
        let first_source = source.units().iter().copied().next();
        let need_no_traversal = (dot && first_source.is_some_and(|c| ADD_PATTERN_START.contains(&c)))
            || (source.starts_with("\\.")
                && source
                    .units()
                    .iter()
                    .copied()
                    .nth(2)
                    .is_some_and(|c| ADD_PATTERN_START.contains(&c)))
            || (source.starts_with("\\..\\")
                && source
                    .units()
                    .iter()
                    .copied()
                    .nth(4)
                    .is_some_and(|c| ADD_PATTERN_START.contains(&c)));
        let need_no_dot =
            !dot && allow_dot != Some(true) && first_source.is_some_and(|c| ADD_PATTERN_START.contains(&c));
        if need_no_traversal {
            START_NO_TRAVERSAL
        } else if need_no_dot {
            START_NO_DOT
        } else {
            ""
        }
    }

    fn is_negative_tail(&self, node: NodeId, is_end: bool) -> bool {
        is_end
            && self.filled_negs
            && self.nodes[node]
                .parent
                .is_some_and(|parent| self.nodes[parent].kind == Some(ExtKind::Bang))
    }

    fn extglob_close(
        &self,
        node: NodeId,
        kind: ExtKind,
        body_dot_allowed: &JsString,
        dot: bool,
        allow_dot: Option<bool>,
    ) -> JsString {
        match kind {
            ExtKind::Bang => {
                let prefix = if self.is_start(node) && !dot && allow_dot != Some(true) {
                    START_NO_DOT
                } else {
                    ""
                };
                JsString::join(
                    [
                        JsString::from("))"),
                        JsString::from(prefix),
                        JsString::from(STAR_SOURCE),
                        JsString::from(")"),
                    ],
                    "",
                )
            }
            ExtKind::At => JsString::from(")"),
            ExtKind::Question => JsString::from(")?"),
            ExtKind::Plus if !body_dot_allowed.is_empty() => JsString::from(")"),
            ExtKind::Star if !body_dot_allowed.is_empty() => JsString::from(")?"),
            ExtKind::Plus => JsString::from(")+"),
            ExtKind::Star => JsString::from(")*"),
        }
    }

    fn extglob_regexp_source(
        &mut self,
        node: NodeId,
        allow_dot: Option<bool>,
        dot: bool,
    ) -> (JsString, JsString, bool, bool) {
        let kind = self.nodes[node].kind.unwrap();
        let repeated = matches!(kind, ExtKind::Star | ExtKind::Plus);
        let start = if kind == ExtKind::Bang { "(?:(?!(?:" } else { "(?:" };
        let mut body = self.parts_to_regexp(node, dot);
        if self.is_start(node) && self.is_end(node) && body.is_empty() && kind != ExtKind::Bang {
            let literal = self.to_string(node);
            self.nodes[node].parts = vec![AstPart::Str(literal.clone())];
            self.nodes[node].kind = None;
            self.nodes[node].has_magic = None;
            return (literal.clone(), unescape(&literal), false, false);
        }
        let body_dot_allowed = self.repeat_dot_allowed_body(node, repeated, allow_dot, dot, &mut body);
        let final_source = if kind == ExtKind::Bang && self.nodes[node].empty_ext {
            let prefix = if self.is_start(node) && !dot { START_NO_DOT } else { "" };
            JsString::join([JsString::from(prefix), JsString::from(STAR_NO_EMPTY)], "")
        } else {
            let close = self.extglob_close(node, kind, &body_dot_allowed, dot, allow_dot);
            JsString::join([JsString::from(start), JsString::from(&body), close], "")
        };
        (final_source, unescape(&body), true, self.nodes[node].uflag)
    }

    fn repeat_dot_allowed_body(
        &mut self,
        node: NodeId,
        repeated: bool,
        allow_dot: Option<bool>,
        dot: bool,
        body: &mut JsString,
    ) -> JsString {
        let mut body_dot_allowed = if !repeated || allow_dot == Some(true) || dot {
            JsString::default()
        } else {
            self.parts_to_regexp(node, true)
        };
        if body_dot_allowed == *body {
            body_dot_allowed = JsString::default();
        }
        if !body_dot_allowed.is_empty() {
            *body = JsString::join(
                [
                    JsString::from("(?:"),
                    JsString::from(&*body),
                    JsString::from(")(?:"),
                    JsString::from(&body_dot_allowed),
                    JsString::from(")*?"),
                ],
                "",
            );
        }
        body_dot_allowed
    }

    fn parts_to_regexp(&mut self, node: NodeId, dot: bool) -> JsString {
        let is_start = self.is_start(node);
        let is_end = self.is_end(node);
        let mut parts = Vec::new();
        for part in self.nodes[node].parts.clone() {
            let AstPart::Node(child) = part else {
                continue;
            };
            let (regex, _body, _magic, uflag) = self.regexp_source(child, Some(dot));
            self.nodes[node].uflag = self.nodes[node].uflag || uflag;
            if !(is_start && is_end) || !regex.is_empty() {
                parts.push(regex);
            }
        }
        JsString::join(parts, "|")
    }
}

fn parse_glob(glob: &JsString, has_magic: bool, no_empty: bool) -> (JsString, JsString, bool, bool) {
    let characters: Vec<u16> = glob.units().to_vec();
    let all_stars = !characters.is_empty() && characters.iter().all(|character| *character == STAR);
    let star_source = if no_empty && all_stars {
        STAR_NO_EMPTY
    } else {
        STAR_SOURCE
    };
    let mut state = GlobSource {
        has_magic,
        ..GlobSource::default()
    };
    let mut index = 0;
    while index < characters.len() {
        index += state.append_character(&characters, index, star_source);
    }
    (state.regex, unescape(glob), state.has_magic, state.uflag)
}

#[derive(Default)]
struct GlobSource {
    escaping: bool,
    regex: JsString,
    uflag: bool,
    has_magic: bool,
    in_star: bool,
}

impl GlobSource {
    fn append_character(&mut self, characters: &[u16], index: usize, star_source: &str) -> usize {
        let character = characters[index];
        if self.escaping {
            self.escaping = false;
            if escaped_glob_character_needs_backslash(character) {
                self.regex.push_unit(BACKSLASH);
            }
            self.regex.push_unit(character);
            return 1;
        }
        if character == STAR {
            if !self.in_star {
                self.in_star = true;
                self.regex.push_str(star_source);
                self.has_magic = true;
            }
            return 1;
        }
        self.in_star = false;
        self.append_nonstar(characters, index, character)
    }

    fn append_nonstar(&mut self, characters: &[u16], index: usize, character: u16) -> usize {
        match character {
            BACKSLASH => {
                if index == characters.len() - 1 {
                    self.regex.push_str("\\\\");
                } else {
                    self.escaping = true;
                }
            }
            QUESTION => {
                self.regex.push_str(QMARK);
                self.has_magic = true;
            }
            OPEN_BRACKET => {
                let parsed = parse_class(characters, index);
                if parsed.consumed > 0 {
                    self.regex.push_str(&parsed.source);
                    self.uflag = self.uflag || parsed.needs_uflag;
                    self.has_magic = self.has_magic || parsed.magic;
                    return parsed.consumed;
                }
                self.append_literal(character);
            }
            _ => self.append_literal(character),
        }
        1
    }

    fn append_literal(&mut self, character: u16) {
        self.regex
            .push_str(regexp_escape(&JsString::from_utf16(vec![character])));
    }
}

fn escaped_glob_character_needs_backslash(character: u16) -> bool {
    RE_SPECIALS.encode_utf16().any(|unit| unit == character)
        && matches!(
            character,
            BACKSLASH
                | DOT
                | PLUS
                | STAR
                | QUESTION
                | OPEN_PAREN
                | CLOSE_PAREN
                | OPEN_BRACKET
                | CLOSE_BRACKET
                | OPEN_BRACE
                | CLOSE_BRACE
                | CARET
                | DOLLAR
        )
}

fn has_case_variants(text: &JsString) -> bool {
    char::decode_utf16(text.units().iter().copied())
        .filter_map(Result::ok)
        .any(|point| point.to_uppercase().to_string() != point.to_lowercase().to_string())
}
