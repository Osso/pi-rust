//! The highlight.js parse loop: mode stack, begin/end/illegal lexemes, keywords, sub-languages and continuations.

use super::*;

pub(super) struct Highlighted {
    pub(super) value: JsString,
    pub(super) relevance: f64,
    pub(super) illegal: bool,
    language: String,
    top: usize,
    pub(super) emitter: Emitter,
}

#[derive(Clone, Copy)]
struct Entry {
    mode: usize,
    parent: usize,
}

enum Lexeme {
    Advance(usize),
    Illegal,
}

struct Highlighter<'a> {
    language: &'a CompiledLanguage,
    code: &'a Arc<JsString>,
    ignore_illegals: bool,
    next_rule: usize,
    continuations: HashMap<String, usize>,
    emitter: Emitter,
    entries: Vec<Entry>,
    mode_buffer: JsString,
    relevance: f64,
    index: usize,
    iterations: u64,
    resume_scan: bool,
    last_empty_begin: Option<usize>,
    end_overrides: HashMap<usize, Arc<JsRegex>>,
    begin_data: HashMap<usize, Range<usize>>,
}

pub(super) fn highlight_compiled(
    language: &CompiledLanguage,
    code: &Arc<JsString>,
    ignore_illegals: bool,
    continuation: Option<usize>,
    continuations: &mut HashMap<String, usize>,
) -> Highlighted {
    let top = continuation.unwrap_or(language.root);
    let mut highlighter = Highlighter {
        language,
        code,
        ignore_illegals,
        next_rule: 0,
        continuations: std::mem::take(continuations),
        emitter: Emitter::new(),
        entries: vec![Entry { mode: top, parent: top }],
        mode_buffer: JsString::default(),
        relevance: 0.0,
        index: 0,
        iterations: 0,
        resume_scan: false,
        last_empty_begin: None,
        end_overrides: HashMap::new(),
        begin_data: HashMap::new(),
    };
    highlighter.process_continuations();
    let result = highlighter.run();
    *continuations = std::mem::take(&mut highlighter.continuations);
    result
}

impl Highlighter<'_> {
    fn run(&mut self) -> Highlighted {
        while self.index <= self.code.len() {
            self.iterations += 1;
            let Some(found) = self.next_match() else {
                break;
            };
            let found_index = found.index;
            self.mode_buffer.push_str(self.code.slice(self.index, found_index));
            let advance = match self.process_lexeme(found) {
                Lexeme::Advance(advance) => advance,
                Lexeme::Illegal => return self.escaped_result(true),
            };
            self.index = found_index + advance;
            if self.iterations > 100_000 && self.iterations > (self.index as u64) * 3 {
                return self.escaped_result(false);
            }
        }
        self.mode_buffer.push_str(self.code.slice(self.index, self.code.len()));
        self.process_buffer();
        Highlighted {
            value: self.emitter.to_html(),
            relevance: self.relevance.floor(),
            illegal: false,
            language: String::new(),
            top: self.top_mode(),
            emitter: std::mem::take(&mut self.emitter),
        }
    }

    /// The whole input HTML-escaped with no highlighting: after an illegal lexeme, or in safe mode.
    fn escaped_result(&mut self, illegal: bool) -> Highlighted {
        Highlighted {
            value: escape_html(self.code),
            relevance: 0.0,
            illegal,
            language: String::new(),
            top: self.top_mode(),
            emitter: std::mem::take(&mut self.emitter),
        }
    }

    fn top_mode(&self) -> usize {
        self.entries.last().expect("entry stack is never empty").mode
    }

    fn next_match(&mut self) -> Option<MatchInfo> {
        let top = self.top_mode();
        if !std::mem::take(&mut self.resume_scan) {
            self.next_rule = 0;
        }
        exec_matcher(&self.language.modes[top], &mut self.next_rule, self.code, self.index)
    }

    fn process_lexeme(&mut self, matched: MatchInfo) -> Lexeme {
        let empty = matched.text.is_empty();
        if empty && matched.kind == RuleKind::End && self.last_empty_begin == Some(matched.index) {
            if let Some(&unit) = self.code.units().get(matched.index) {
                self.mode_buffer.push_unit(unit);
            }
            return Lexeme::Advance(1);
        }
        self.last_empty_begin = (empty && matched.kind == RuleKind::Begin).then_some(matched.index);
        match matched.kind {
            RuleKind::Begin => self.do_begin_match(matched),
            RuleKind::Illegal if !self.ignore_illegals => Lexeme::Illegal,
            RuleKind::End => self.do_end_match(matched),
            RuleKind::Illegal => {
                let advance = matched.text.len().max(1);
                self.mode_buffer.push_str(matched.text);
                Lexeme::Advance(advance)
            }
        }
    }

    fn do_begin_match(&mut self, mut matched: MatchInfo) -> Lexeme {
        let length = matched.text.len();
        let Some(new_mode) = matched.mode else {
            self.mode_buffer.push_str(matched.text);
            return Lexeme::Advance(length);
        };
        if self.begin_callback_ignores(new_mode, &mut matched) {
            return Lexeme::Advance(self.do_ignore(&matched.text));
        }
        let lexeme = matched.text;
        if self.language.modes[new_mode].end_same_as_begin {
            let escaped = escape_regex(&lexeme);
            let regex = compile_cached_regex(&escaped, self.language.case_insensitive);
            self.end_overrides.insert(new_mode, regex);
        }
        if self.language.modes[new_mode].skip {
            self.mode_buffer.push_str(lexeme);
        } else if self.language.modes[new_mode].exclude_begin {
            self.mode_buffer.push_str(lexeme);
            self.process_buffer();
        } else {
            self.process_buffer();
            if !self.language.modes[new_mode].return_begin {
                self.mode_buffer = lexeme;
            }
        }
        self.start_new_mode(new_mode);
        if self.language.modes[new_mode].return_begin {
            Lexeme::Advance(0)
        } else {
            Lexeme::Advance(length)
        }
    }

    fn begin_callback_ignores(&mut self, mode: usize, matched: &mut MatchInfo) -> bool {
        match self.language.modes[mode].on_begin.as_deref() {
            Some("shebang") => matched.index != 0,
            Some("end_same_begin") => {
                if let Some(group) = matched.first_group.take() {
                    self.begin_data.insert(mode, group);
                }
                false
            }
            Some("skip_if_preceding_dot") => {
                matched.index > 0 && self.code.units()[matched.index - 1] == u16::from(b'.')
            }
            Some("jsx_truly_opening_tag") => self.jsx_ignores(matched),
            _ => false,
        }
    }

    fn jsx_ignores(&self, matched: &MatchInfo) -> bool {
        let after = matched.index + matched.text.len();
        match self.code.units().get(after) {
            Some(60) => true,
            Some(62) => {
                let tag = JsString::from("</") + matched.text.slice(1, matched.text.len());
                self.code.find_from(tag, after).is_none()
            }
            _ => false,
        }
    }

    fn do_ignore(&mut self, lexeme: &JsString) -> usize {
        if self.next_rule == 0 {
            let length = 1;
            self.mode_buffer.push_str(lexeme.slice(0, length));
            length
        } else {
            self.resume_scan = true;
            0
        }
    }

    fn do_end_match(&mut self, matched: MatchInfo) -> Lexeme {
        let length = matched.text.len();
        let Some((end_entry, end_mode)) = self.end_of_mode(self.entries.len() - 1, &matched) else {
            self.mode_buffer.push_str(matched.text);
            return Lexeme::Advance(length);
        };
        let end_parent = self.entries[end_entry].parent;
        let origin = self.top_mode();
        self.buffer_end_lexeme(origin, matched.text);
        self.close_modes_through(end_parent);
        self.start_mode_after_end(end_mode);
        if self.language.modes[origin].return_end {
            Lexeme::Advance(0)
        } else {
            Lexeme::Advance(length)
        }
    }

    fn buffer_end_lexeme(&mut self, origin: usize, lexeme: JsString) {
        if self.language.modes[origin].skip {
            self.mode_buffer.push_str(lexeme);
            return;
        }
        if self.language.modes[origin].exclude_end {
            self.process_buffer();
            self.mode_buffer = lexeme;
            return;
        }
        if !self.language.modes[origin].return_end {
            self.mode_buffer.push_str(lexeme);
        }
        self.process_buffer();
    }

    fn close_modes_through(&mut self, end_parent: usize) {
        loop {
            let mode = self.top_mode();
            if self.language.modes[mode].class_name.is_some() {
                self.emitter.close_node();
            }
            if !self.language.modes[mode].skip && self.language.modes[mode].sub_language.is_none() {
                self.relevance += self.language.modes[mode].relevance;
            }
            if self.entries.len() > 1 {
                self.entries.pop();
            }
            if self.top_mode() == end_parent {
                break;
            }
        }
    }

    fn start_mode_after_end(&mut self, end_mode: usize) {
        let Some(starts) = self.language.modes[end_mode].starts else {
            return;
        };
        if self.language.modes[end_mode].end_same_as_begin
            && let Some(end) = self.end_overrides.get(&end_mode).cloned()
        {
            self.end_overrides.insert(starts, end);
        }
        self.start_new_mode(starts);
    }

    fn end_of_mode(&self, entry: usize, matched: &MatchInfo) -> Option<(usize, usize)> {
        let mode = self.entries[entry].mode;
        let remainder = &self.code.units()[matched.index..];
        let end = self.end_overrides.get(&mode).or(self.language.modes[mode].end.as_ref());
        let starts_with_end = end.is_some_and(|end| end.matches_prefix(remainder));
        if starts_with_end {
            if self.language.modes[mode].on_end.is_some() && self.callback_ignores_for(mode, matched) {
                return None;
            }
            let mut current = entry;
            while self.language.modes[self.entries[current].mode].ends_parent {
                if current == 0 {
                    break;
                }
                current -= 1;
            }
            return Some((current, self.entries[current].mode));
        }
        if self.language.modes[mode].ends_with_parent && entry > 0 {
            return self.end_of_mode(entry - 1, matched);
        }
        None
    }

    fn callback_ignores_for(&self, mode: usize, matched: &MatchInfo) -> bool {
        match self.language.modes[mode].on_end.as_deref() {
            Some("end_same_end") => {
                let Some(begin) = self.begin_data.get(&mode) else {
                    return true;
                };
                let Some(end) = &matched.first_group else { return true };
                let units = self.code.units();
                units[begin.clone()] != units[end.clone()]
            }
            _ => false,
        }
    }

    fn start_new_mode(&mut self, mode: usize) {
        if let Some(class_name) = &self.language.modes[mode].class_name {
            let kind = self.language.class_name_aliases.get(class_name).unwrap_or(class_name);
            self.emitter.open_node(kind);
        }
        let parent = self.top_mode();
        self.entries.push(Entry { mode, parent });
    }

    fn process_buffer(&mut self) {
        if self.language.modes[self.top_mode()].sub_language.is_some() {
            self.process_sub_language();
        } else {
            self.process_keywords();
        }
        self.mode_buffer = JsString::default();
    }

    fn process_keywords(&mut self) {
        let language = self.language;
        let mode = &language.modes[self.top_mode()];
        let buffer = std::mem::take(&mut self.mode_buffer);
        let Some(pattern) = mode.keyword_pattern.as_ref() else {
            self.emitter.add_text(buffer);
            return;
        };
        let mut plain_start = 0;
        pattern.for_each_match_range(buffer.units(), |range| {
            let keyword = if language.case_insensitive {
                let lowercase = buffer.slice(range.start, range.end).to_lowercase();
                mode.keywords.get(lowercase.units())
            } else {
                mode.keywords.get(&buffer.units()[range.clone()])
            };
            let Some((kind, score)) = keyword else { return };
            self.relevance += score;
            if kind.starts_with('_') {
                return;
            }
            self.emitter.add_text(buffer.slice(plain_start, range.start));
            let class_name = language.class_name_aliases.get(kind).unwrap_or(kind);
            self.emitter
                .add_keyword(buffer.slice(range.start, range.end), class_name);
            plain_start = range.end;
        });
        if plain_start == 0 {
            self.emitter.add_text(buffer);
        } else {
            self.emitter.add_text(buffer.slice(plain_start, buffer.len()));
        }
    }

    fn process_sub_language(&mut self) {
        if self.mode_buffer.is_empty() {
            return;
        }
        let buffer = std::mem::take(&mut self.mode_buffer);
        let sub_language = self.language.modes[self.top_mode()].sub_language.clone();
        let result = match sub_language {
            Some(SubLanguage::One(name)) => {
                let Some(result) = self.highlight_named_sub_language(name, buffer) else {
                    return;
                };
                result
            }
            Some(SubLanguage::Many(subset)) => {
                // An empty embedded list means all languages; an empty caller subset means none.
                let candidates =
                    (!subset.is_empty()).then(|| subset.into_iter().map(JsString::from).collect::<Vec<_>>());
                let (auto, emitter) = highlight_auto_internal(&Arc::new(buffer), candidates.as_deref());
                Highlighted {
                    value: auto.value,
                    relevance: auto.relevance,
                    illegal: auto.illegal,
                    language: auto.language,
                    top: self.language.root,
                    emitter,
                }
            }
            None => return,
        };
        if self.language.modes[self.top_mode()].relevance > 0.0 {
            self.relevance += result.relevance;
        }
        self.emitter.add_sublanguage(result.emitter, &result.language);
    }

    /// Highlights `buffer` as `name`, resuming its continuation; unknown languages emit plain text and return `None`.
    fn highlight_named_sub_language(&mut self, name: String, buffer: JsString) -> Option<Highlighted> {
        let Some(entry) = resolve_language(&JsString::from(&name)) else {
            self.emitter.add_text(buffer);
            return None;
        };
        let continuation = self.continuations.get(&entry.key).copied();
        let mut continuations = std::mem::take(&mut self.continuations);
        let result = highlight_compiled(
            entry.compiled(),
            &Arc::new(buffer),
            true,
            continuation,
            &mut continuations,
        );
        self.continuations = continuations;
        self.continuations.insert(entry.key.clone(), result.top);
        Some(Highlighted {
            language: name,
            ..result
        })
    }

    fn process_continuations(&mut self) {
        let language = self.language;
        let mut chain = Vec::new();
        let mut current = self.top_mode();
        while current != language.root {
            if let Some(class_name) = &language.modes[current].class_name {
                chain.push(class_name);
            }
            let Some(parent) = language.modes[current].first_parent else {
                break;
            };
            current = parent;
        }
        for class_name in chain.into_iter().rev() {
            let kind = language.class_name_aliases.get(class_name).unwrap_or(class_name);
            self.emitter.open_node(kind);
        }
    }
}
