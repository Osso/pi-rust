//! Port of the parts of `diff@8.0.4` used by the agent and coding-agent tools:
//! `diffLines`, `diffWordsWithSpace`, `structuredPatch`, and `createTwoFilesPatch` with
//! `FILE_HEADERS_ONLY`.

use pi_js_compat::js_json::JsString;
use std::collections::HashMap;
use std::rc::Rc;

/// One diff part with source-compatible flags and joined token value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub added: bool,
    pub removed: bool,
    pub value: JsString,
}

#[derive(Debug, Clone)]
struct Component {
    count: usize,
    added: bool,
    removed: bool,
    previous: Option<Rc<Component>>,
}

#[derive(Debug, Clone)]
struct Path {
    old_pos: i64,
    last: Option<Rc<Component>>,
}

/// `diffLines(old_str, new_str)` with default options.
pub fn diff_lines(old_text: impl Into<JsString>, new_text: impl Into<JsString>) -> Vec<Part> {
    let old_text = old_text.into();
    let old_text = &old_text;
    let new_text = new_text.into();
    let new_text = &new_text;

    let old_tokens = remove_empty(tokenize(old_text));
    let new_tokens = remove_empty(tokenize(new_text));
    let components = Search::new(&old_tokens, &new_tokens).run();
    build_values(&components, &old_tokens, &new_tokens)
}

/// `diffWordsWithSpace(old_str, new_str)` with whitespace-sensitive token comparison.
pub fn diff_words_with_space(old_text: impl Into<JsString>, new_text: impl Into<JsString>) -> Vec<Part> {
    let old_text = old_text.into();
    let new_text = new_text.into();
    let old_tokens = remove_empty(tokenize_word_parts(&old_text));
    let new_tokens = remove_empty(tokenize_word_parts(&new_text));
    let components = Search::new(&old_tokens, &new_tokens).run();
    build_values(&components, &old_tokens, &new_tokens)
}

/// `tokenize(value, {})`: split into lines with their terminators.
pub fn tokenize(value: impl Into<JsString>) -> Vec<JsString> {
    let value = value.into();
    let units = value.units();
    let mut tokens = Vec::new();
    let mut start = 0;
    for (index, unit) in units.iter().enumerate() {
        if *unit == 0x0a {
            tokens.push(value.slice(start, index + 1));
            start = index + 1;
        }
    }
    if start < value.len() {
        tokens.push(value.slice(start, value.len()));
    }
    tokens
}

fn remove_empty(tokens: Vec<JsString>) -> Vec<JsString> {
    tokens.into_iter().filter(|token| !token.is_empty()).collect()
}

struct Search<'a> {
    old_tokens: &'a [JsString],
    new_tokens: &'a [JsString],
    best_path: HashMap<i64, Path>,
    min_diagonal: i64,
    max_diagonal: i64,
}

impl<'a> Search<'a> {
    fn new(old_tokens: &'a [JsString], new_tokens: &'a [JsString]) -> Self {
        Self {
            old_tokens,
            new_tokens,
            best_path: HashMap::new(),
            min_diagonal: i64::MIN,
            max_diagonal: i64::MAX,
        }
    }

    fn run(mut self) -> Vec<Component> {
        let old_len = self.old_tokens.len() as i64;
        let new_len = self.new_tokens.len() as i64;
        let mut start = Path {
            old_pos: -1,
            last: None,
        };
        let new_pos = extract_common(&mut start, self.new_tokens, self.old_tokens, 0);
        if start.old_pos + 1 >= old_len && new_pos + 1 >= new_len {
            return flatten(start.last);
        }
        self.best_path.insert(0, start);

        let max_edit_length = new_len + old_len;
        let mut edit_length = 1;
        while edit_length <= max_edit_length {
            let mut diagonal = (-edit_length).max(self.min_diagonal);
            let upper = edit_length.min(self.max_diagonal);
            while diagonal <= upper {
                if let Some(component) = self.extend_diagonal(diagonal) {
                    return component;
                }
                diagonal += 2;
            }
            edit_length += 1;
        }
        Vec::new()
    }

    fn extend_diagonal(&mut self, diagonal: i64) -> Option<Vec<Component>> {
        let old_len = self.old_tokens.len() as i64;
        let new_len = self.new_tokens.len() as i64;
        let remove_path = self.best_path.remove(&(diagonal - 1));
        let add_path = self.best_path.get(&(diagonal + 1)).cloned();

        let can_add = add_path.as_ref().is_some_and(|path| {
            let new_pos = path.old_pos - diagonal;
            (0..new_len).contains(&new_pos)
        });
        let can_remove = remove_path.as_ref().is_some_and(|path| path.old_pos + 1 < old_len);
        if !can_add && !can_remove {
            self.best_path.remove(&diagonal);
            return None;
        }

        let mut base_path = extend_best_path(remove_path.as_ref(), add_path.as_ref(), can_add, can_remove);
        let new_pos = extract_common(&mut base_path, self.new_tokens, self.old_tokens, diagonal);
        let old_done = base_path.old_pos + 1 >= old_len;
        let new_done = new_pos + 1 >= new_len;
        if old_done && new_done {
            return Some(flatten(base_path.last));
        }
        self.best_path.insert(diagonal, base_path);
        if old_done {
            self.max_diagonal = self.max_diagonal.min(diagonal - 1);
        }
        if new_done {
            self.min_diagonal = self.min_diagonal.max(diagonal + 1);
        }
        None
    }
}

/// Extends the further-reaching neighbour: an insertion from `add`, or a removal from `remove`.
fn extend_best_path(remove_path: Option<&Path>, add_path: Option<&Path>, can_add: bool, can_remove: bool) -> Path {
    let use_add = match (remove_path, add_path) {
        (None, _) => true,
        (Some(remove), Some(add)) => !can_remove || (can_add && remove.old_pos < add.old_pos),
        (Some(_), None) => !can_remove,
    };
    if use_add {
        add_to_path(add_path.expect("add path"), true, false, 0)
    } else {
        add_to_path(remove_path.expect("remove path"), false, true, 1)
    }
}

fn add_to_path(path: &Path, added: bool, removed: bool, old_pos_increment: i64) -> Path {
    let last = match &path.last {
        Some(last) if last.added == added && last.removed == removed => Component {
            count: last.count + 1,
            added,
            removed,
            previous: last.previous.clone(),
        },
        last => Component {
            count: 1,
            added,
            removed,
            previous: last.clone(),
        },
    };
    Path {
        old_pos: path.old_pos + old_pos_increment,
        last: Some(Rc::new(last)),
    }
}

fn extract_common(path: &mut Path, new_tokens: &[JsString], old_tokens: &[JsString], diagonal: i64) -> i64 {
    let new_len = new_tokens.len() as i64;
    let old_len = old_tokens.len() as i64;
    let mut old_pos = path.old_pos;
    let mut new_pos = old_pos - diagonal;
    let mut common = 0;
    while new_pos + 1 < new_len
        && old_pos + 1 < old_len
        && old_tokens[(old_pos + 1) as usize] == new_tokens[(new_pos + 1) as usize]
    {
        new_pos += 1;
        old_pos += 1;
        common += 1;
    }
    if common > 0 {
        path.last = Some(Rc::new(Component {
            count: common as usize,
            added: false,
            removed: false,
            previous: path.last.clone(),
        }));
    }
    path.old_pos = old_pos;
    new_pos
}

fn flatten(last: Option<Rc<Component>>) -> Vec<Component> {
    let mut components = Vec::new();
    let mut current = last;
    while let Some(component) = current {
        components.push((*component).clone());
        current = component.previous.clone();
    }
    components.reverse();
    components
}

fn build_values(components: &[Component], old_tokens: &[JsString], new_tokens: &[JsString]) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut old_pos = 0;
    let mut new_pos = 0;
    for component in components {
        if component.removed {
            parts.push(Part {
                added: false,
                removed: true,
                value: JsString::join(&old_tokens[old_pos..old_pos + component.count], ""),
            });
            old_pos += component.count;
        } else {
            parts.push(Part {
                added: component.added,
                removed: false,
                value: JsString::join(&new_tokens[new_pos..new_pos + component.count], ""),
            });
            new_pos += component.count;
            if !component.added {
                old_pos += component.count;
            }
        }
    }
    parts
}

/// JavaScript `\s`.
fn js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | ' ' | '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordTokenClass {
    Word,
    Whitespace,
    Punctuation,
}

struct WordCharacter {
    start: usize,
    end: usize,
    class: WordTokenClass,
}

fn decode_word_characters(value: &JsString) -> Vec<WordCharacter> {
    let mut offset = 0;
    char::decode_utf16(value.units().iter().copied())
        .map(|decoded| {
            // Regex `u` treats a valid pair as one character and a lone unit as punctuation.
            let character = decoded.ok();
            let class = if character.is_some_and(is_word_character) {
                WordTokenClass::Word
            } else if character.is_some_and(js_whitespace) {
                WordTokenClass::Whitespace
            } else {
                WordTokenClass::Punctuation
            };
            let start = offset;
            offset += character.map_or(1, char::len_utf16);
            WordCharacter {
                start,
                end: offset,
                class,
            }
        })
        .collect()
}

fn tokenize_word_parts(value: &JsString) -> Vec<JsString> {
    let characters = decode_word_characters(value);
    let mut parts = Vec::new();
    let mut index = 0;
    while index < characters.len() {
        let start = index;
        let class = characters[index].class;
        index += 1;
        if class != WordTokenClass::Punctuation {
            while index < characters.len() && characters[index].class == class {
                index += 1;
            }
        }
        parts.push(value.slice(characters[start].start, characters[index - 1].end));
    }
    parts
}

fn is_word_character(character: char) -> bool {
    matches!(
        character,
        'a'..='z'
            | 'A'..='Z'
            | '0'..='9'
            | '_'
            | '\u{00AD}'
            | '\u{00C0}'..='\u{00D6}'
            | '\u{00D8}'..='\u{00F6}'
            | '\u{00F8}'..='\u{02C6}'
            | '\u{02C8}'..='\u{02D7}'
            | '\u{02DE}'..='\u{02FF}'
            | '\u{1E00}'..='\u{1EFF}'
    )
}

/// One `structuredPatch` hunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: i64,
    pub old_lines: i64,
    pub new_start: i64,
    pub new_lines: i64,
    pub lines: Vec<JsString>,
}

/// `createTwoFilesPatch(name, name, old, new, undefined, undefined, { context, headerOptions: FILE_HEADERS_ONLY })`.
pub fn create_two_files_patch(
    name: impl Into<JsString>,
    old_text: impl Into<JsString>,
    new_text: impl Into<JsString>,
    context: usize,
) -> JsString {
    let name = name.into();
    let name = &name;
    let old_text = old_text.into();
    let old_text = &old_text;
    let new_text = new_text.into();
    let new_text = &new_text;

    let patch = structured_patch(old_text, new_text, context);
    let mut lines = vec![JsString::from("--- ") + name, JsString::from("+++ ") + name];
    for hunk in patch {
        let old_start = if hunk.old_lines == 0 {
            hunk.old_start - 1
        } else {
            hunk.old_start
        };
        let new_start = if hunk.new_lines == 0 {
            hunk.new_start - 1
        } else {
            hunk.new_start
        };
        lines.push(
            format!(
                "@@ -{},{} +{},{} @@",
                old_start, hunk.old_lines, new_start, hunk.new_lines
            )
            .into(),
        );
        lines.extend(hunk.lines);
    }
    let mut output = JsString::join(lines, "\n");
    output.push_str("\n");
    output
}

struct Segment {
    added: bool,
    removed: bool,
    lines: Vec<JsString>,
}

/// `structuredPatch(old, new, undefined, undefined, undefined, { context })`.
pub fn structured_patch(old_text: impl Into<JsString>, new_text: impl Into<JsString>, context: usize) -> Vec<Hunk> {
    let old_text = old_text.into();
    let old_text = &old_text;
    let new_text = new_text.into();
    let new_text = &new_text;

    let mut segments: Vec<Segment> = diff_lines(old_text, new_text)
        .into_iter()
        .map(|part| Segment {
            added: part.added,
            removed: part.removed,
            lines: split_lines(&part.value),
        })
        .collect();
    segments.push(Segment {
        added: false,
        removed: false,
        lines: Vec::new(),
    });

    let mut patch = PatchBuilder::new(context);
    for (index, segment) in segments.iter().enumerate() {
        if segment.added || segment.removed {
            let previous = index.checked_sub(1).map(|previous| &segments[previous]);
            patch.append_change(segment, previous);
        } else {
            patch.append_context(segment, index < segments.len().saturating_sub(2));
        }
    }
    for hunk in &mut patch.hunks {
        normalize_hunk_lines(&mut hunk.lines);
    }
    patch.hunks
}

struct PatchBuilder {
    context: usize,
    hunks: Vec<Hunk>,
    old_range_start: i64,
    new_range_start: i64,
    current: Vec<JsString>,
    old_line: i64,
    new_line: i64,
}

impl PatchBuilder {
    fn new(context: usize) -> Self {
        Self {
            context,
            hunks: Vec::new(),
            old_range_start: 0,
            new_range_start: 0,
            current: Vec::new(),
            old_line: 1,
            new_line: 1,
        }
    }

    fn start_hunk(&mut self, previous: Option<&Segment>) {
        self.old_range_start = self.old_line;
        self.new_range_start = self.new_line;
        if let Some(previous) = previous {
            let start = previous.lines.len().saturating_sub(self.context);
            self.current = previous.lines[start..]
                .iter()
                .map(|line| JsString::from(" ") + line)
                .collect();
            let count = self.current.len() as i64;
            self.old_range_start -= count;
            self.new_range_start -= count;
        }
    }

    fn append_change(&mut self, segment: &Segment, previous: Option<&Segment>) {
        if self.old_range_start == 0 {
            self.start_hunk(previous);
        }
        let prefix = if segment.added { '+' } else { '-' };
        self.current
            .extend(segment.lines.iter().map(|line| JsString::from(prefix) + line));
        if segment.added {
            self.new_line += segment.lines.len() as i64;
        } else {
            self.old_line += segment.lines.len() as i64;
        }
    }

    fn append_context(&mut self, segment: &Segment, more_changes: bool) {
        if self.old_range_start != 0 {
            if segment.lines.len() <= self.context * 2 && more_changes {
                self.current
                    .extend(segment.lines.iter().map(|line| JsString::from(" ") + line));
            } else {
                self.finish_hunk(segment);
            }
        }
        self.old_line += segment.lines.len() as i64;
        self.new_line += segment.lines.len() as i64;
    }

    fn finish_hunk(&mut self, segment: &Segment) {
        let context_size = segment.lines.len().min(self.context);
        self.current.extend(
            segment.lines[..context_size]
                .iter()
                .map(|line| JsString::from(" ") + line),
        );
        self.hunks.push(Hunk {
            old_start: self.old_range_start,
            old_lines: self.old_line - self.old_range_start + context_size as i64,
            new_start: self.new_range_start,
            new_lines: self.new_line - self.new_range_start + context_size as i64,
            lines: std::mem::take(&mut self.current),
        });
        self.old_range_start = 0;
        self.new_range_start = 0;
    }
}

fn normalize_hunk_lines(lines: &mut Vec<JsString>) {
    let mut index = 0;
    while index < lines.len() {
        if lines[index].ends_with('\n') {
            lines[index] = lines[index].slice(0, lines[index].len() - 1);
            index += 1;
        } else {
            lines.insert(index + 1, "\\ No newline at end of file".into());
            index += 2;
        }
    }
}

fn split_lines(text: &JsString) -> Vec<JsString> {
    let has_trailing_newline = text.ends_with('\n');
    let mut lines: Vec<JsString> = text.split('\n').map(|line| line + "\n").collect();
    if has_trailing_newline {
        lines.pop();
    } else if let Some(last) = lines.last_mut() {
        *last = last.slice(0, last.len() - 1);
    }
    lines
}
