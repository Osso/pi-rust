//! Compiles grammar modes into regex rules, keyword tables and variants, and runs the combined begin/end/illegal matcher.

use super::*;

pub(super) fn compile_language(entry: &LanguageEntry) -> CompiledLanguage {
    let mut language = CompiledLanguage {
        case_insensitive: entry.case_insensitive,
        class_name_aliases: entry.class_name_aliases.clone(),
        modes: Vec::new(),
        root: 0,
    };
    let root_def = entry
        .defs
        .get(&entry.root)
        .expect("generated grammar must have a root mode");
    let mut context = CompileContext::default();
    let root = compile_mode(&mut language, entry, root_def, None, &mut context);
    language.root = root;
    language
}

#[derive(Default)]
struct CompileContext {
    /// Compiled mode index by `(def id, parent)` for modes whose compilation
    /// depends on the parent (`endsWithParent`, including through `starts`).
    /// highlight.js clones exactly those modes per parent; other modes are shared.
    /// Entries stay for the whole language compilation, mirroring highlight.js's
    /// `isCompiled` memoization; an entry may point at a partially compiled mode
    /// while a contains cycle is being expanded.
    compiled: HashMap<(u32, Option<usize>), usize>,
    variant_ids: HashMap<(u32, u32), u32>,
}

fn depends_on_parent(entry: &LanguageEntry, def: &ModeDef) -> bool {
    if def.ends_with_parent {
        return true;
    }
    let Some(ContainsEntry::Mode(reference)) = &def.starts else {
        return false;
    };
    entry
        .defs
        .get(&reference.id)
        .is_some_and(|start| depends_on_parent(entry, start))
}

fn compile_mode(
    language: &mut CompiledLanguage,
    entry: &LanguageEntry,
    def: &ModeDef,
    parent: Option<usize>,
    context: &mut CompileContext,
) -> usize {
    let cache_key = (def.id, depends_on_parent(entry, def).then_some(parent).flatten());
    if let Some(existing) = context.compiled.get(&cache_key) {
        return *existing;
    }
    let index = language.modes.len();
    language.modes.push(CompiledMode::default());
    context.compiled.insert(cache_key, index);

    let mut mode = compiled_mode_metadata(def, parent);
    let begin_keywords = parent.and(def.begin_keywords.as_deref());
    if parent.is_some() {
        let parent_terminator = parent_terminator(def, parent, language);
        compile_mode_bounds(entry, def, begin_keywords, parent_terminator, &mut mode);
    }
    let illegal = illegal_source(def);
    compile_mode_keywords(def, begin_keywords, entry.case_insensitive, &mut mode);

    // Publish the partially compiled mode so cyclic children can read it.
    language.modes[index] = mode;
    let contains = compile_mode_contains(language, entry, def, index, context);
    language.modes[index].begin_rule_count = contains.len();
    language.modes[index].starts = compile_mode_starts(language, entry, def, parent, context);
    language.modes[index].rules = build_rules(language, &language.modes[index], &contains, illegal.as_ref());
    index
}

fn compiled_mode_metadata(def: &ModeDef, parent: Option<usize>) -> CompiledMode {
    CompiledMode {
        class_name: def.class_name.as_ref().filter(|name| !name.is_empty()).cloned(),
        first_parent: parent,
        relevance: def.relevance.unwrap_or(1.0),
        exclude_begin: def.exclude_begin,
        exclude_end: def.exclude_end,
        return_begin: def.return_begin,
        return_end: def.return_end,
        ends_with_parent: def.ends_with_parent,
        ends_parent: def.ends_parent,
        skip: def.skip,
        sub_language: def.sub_language.clone(),
        on_begin: def.on_begin.as_ref().map(|callback| callback.name.clone()),
        on_end: def.on_end.as_ref().map(|callback| callback.name.clone()),
        end_same_as_begin: def.end_same_as_begin,
        ..CompiledMode::default()
    }
}

fn parent_terminator<'a>(def: &ModeDef, parent: Option<usize>, language: &'a CompiledLanguage) -> Option<&'a JsString> {
    if !def.ends_with_parent {
        return None;
    }
    parent
        .and_then(|parent| language.modes.get(parent))
        .map(|mode| &mode.terminator_end)
}

fn compile_mode_bounds(
    entry: &LanguageEntry,
    def: &ModeDef,
    begin_keywords: Option<&str>,
    parent_terminator: Option<&JsString>,
    mode: &mut CompiledMode,
) {
    const BOUNDARY: &str = r"\B|\b";
    mode.begin_source = if let Some(words) = begin_keywords {
        mode.on_begin = Some("skip_if_preceding_dot".to_owned());
        mode.relevance = def.relevance.unwrap_or(0.0);
        let alternation = words.replace(' ', "|");
        format!(r"\b({alternation})(?!\.)(?=\b|\s)").into()
    } else {
        def.begin
            .as_ref()
            .or(def.match_.as_ref())
            .map_or(BOUNDARY, Pattern::source)
            .into()
    };
    let end = if def.end_same_as_begin {
        Some(mode.begin_source.clone())
    } else if let Some(end) = &def.end {
        Some(end.source().into())
    } else {
        (!def.ends_with_parent).then(|| BOUNDARY.into())
    };
    if let Some(end) = end {
        mode.end = Some(compile_cached_regex(&end, entry.case_insensitive));
        mode.terminator_end = end;
    }
    if let Some(parent_terminator) = parent_terminator.filter(|terminator| !terminator.is_empty()) {
        if !mode.terminator_end.is_empty() {
            mode.terminator_end.push_unit(u16::from(b'|'));
        }
        mode.terminator_end.push_str(parent_terminator);
    }
}

fn illegal_source(def: &ModeDef) -> Option<JsString> {
    Some(match def.illegal.as_ref()? {
        Illegal::One(pattern) => pattern.source().into(),
        Illegal::Many(patterns) => format!(
            "({})",
            patterns.iter().map(Pattern::source).collect::<Vec<_>>().join("|")
        )
        .into(),
    })
}

fn compile_mode_keywords(def: &ModeDef, begin_keywords: Option<&str>, case_insensitive: bool, mode: &mut CompiledMode) {
    let mut pattern = def.lexemes.as_ref().map(Pattern::source);
    if let Some(raw) = &def.keywords {
        compile_keyword_value(
            raw,
            case_insensitive,
            DEFAULT_KEYWORD_CLASS,
            &mut mode.keywords,
            &mut pattern,
        );
    } else if let Some(words) = begin_keywords {
        compile_keyword_list(
            words.split(' '),
            case_insensitive,
            DEFAULT_KEYWORD_CLASS,
            &mut mode.keywords,
        );
    }
    if !mode.keywords.is_empty() {
        let source = pattern.unwrap_or(r"\w+");
        mode.keyword_pattern = Some(compile_cached_regex(&source.into(), case_insensitive));
    }
}

fn compile_mode_contains(
    language: &mut CompiledLanguage,
    entry: &LanguageEntry,
    def: &ModeDef,
    index: usize,
    context: &mut CompileContext,
) -> Vec<usize> {
    let mut contains = Vec::new();
    compile_child_list(
        language,
        entry,
        def.contains.as_deref().unwrap_or_default(),
        index,
        context,
        &mut contains,
    );
    contains
}

fn compile_mode_starts(
    language: &mut CompiledLanguage,
    entry: &LanguageEntry,
    def: &ModeDef,
    parent: Option<usize>,
    context: &mut CompileContext,
) -> Option<usize> {
    let Some(ContainsEntry::Mode(reference)) = &def.starts else {
        return None;
    };
    let start_def = entry.defs.get(&reference.id)?;
    Some(compile_mode(language, entry, start_def, parent, context))
}

/// Flatten groups in grammar order and write compiled indices directly to the parent's `contains` list.
fn compile_child_list(
    language: &mut CompiledLanguage,
    entry: &LanguageEntry,
    children: &[ContainsEntry],
    parent: usize,
    context: &mut CompileContext,
    compiled: &mut Vec<usize>,
) {
    for child in children {
        match child {
            ContainsEntry::SelfRef(name) if name == "self" => compiled.push(parent),
            ContainsEntry::SelfRef(_) => {}
            ContainsEntry::Group(group) => compile_child_list(language, entry, group, parent, context, compiled),
            ContainsEntry::Mode(reference) => {
                let Some(def) = entry.defs.get(&reference.id) else {
                    continue;
                };
                if def.variants.is_empty() {
                    compiled.push(compile_mode(language, entry, def, Some(parent), context));
                } else {
                    compile_variants(language, entry, def, parent, context, compiled);
                }
            }
        }
    }
}

fn compile_variants(
    language: &mut CompiledLanguage,
    entry: &LanguageEntry,
    base: &ModeDef,
    parent: usize,
    context: &mut CompileContext,
    compiled: &mut Vec<usize>,
) {
    for variant in &base.variants {
        let ContainsEntry::Mode(reference) = variant else {
            continue;
        };
        let Some(def) = entry.defs.get(&reference.id) else {
            continue;
        };
        let id = *context
            .variant_ids
            .entry((base.id, def.id))
            .or_insert_with(synthetic_id);
        let merged = merge_variant(base, def, id);
        compiled.push(compile_mode(language, entry, &merged, Some(parent), context));
    }
}

/// Builds the synthetic mode `inherit(mode, {variants: null}, variant)`.
fn merge_variant(base: &ModeDef, variant: &ModeDef, id: u32) -> ModeDef {
    let mut merged = base.clone();
    merged.id = id;
    merged.variants = Vec::new();
    merged.class_name = variant.class_name.clone().or(merged.class_name);
    merged.begin = variant.begin.clone().or(merged.begin);
    merged.match_ = variant.match_.clone().or(merged.match_);
    merged.end = variant.end.clone().or(merged.end);
    merged.end_same_as_begin |= variant.end_same_as_begin;
    merged.begin_keywords = variant.begin_keywords.clone().or(merged.begin_keywords);
    merged.lexemes = variant.lexemes.clone().or(merged.lexemes);
    merged.illegal = variant.illegal.clone().or(merged.illegal);
    merged.keywords = variant.keywords.clone().or(merged.keywords);
    merged.contains = variant.contains.clone().or(merged.contains);
    merged.relevance = variant.relevance.or(merged.relevance);
    merged.exclude_begin |= variant.exclude_begin;
    merged.exclude_end |= variant.exclude_end;
    merged.return_begin |= variant.return_begin;
    merged.return_end |= variant.return_end;
    merged.ends_with_parent |= variant.ends_with_parent;
    merged.ends_parent |= variant.ends_parent;
    merged.skip |= variant.skip;
    merged.sub_language = variant.sub_language.clone().or(merged.sub_language);
    merged.starts = variant.starts.clone().or(merged.starts);
    merged.on_begin = variant.on_begin.clone().or(merged.on_begin);
    merged.on_end = variant.on_end.clone().or(merged.on_end);
    merged
}

/// Synthetic mode ids for expanded variants, unique within one compilation.
fn synthetic_id() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(1_000_000);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn compile_cached_regex(source: &JsString, case_insensitive: bool) -> Arc<JsRegex> {
    static CACHE: LazyLock<GrammarRegexCache> = LazyLock::new(|| Mutex::new(BTreeMap::new()));
    let key = (source.clone(), case_insensitive);
    let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache
        .entry(key)
        .or_insert_with(|| {
            let flags = if case_insensitive { "mi" } else { "m" };
            Arc::new(JsRegex::with_flags(source, flags).expect("frozen highlight grammar regex must compile"))
        })
        .clone()
}

fn compile_keyword_value<'a>(
    raw: &'a Value,
    case_insensitive: bool,
    class_name: &str,
    compiled: &mut CompiledKeywords,
    pattern: &mut Option<&'a str>,
) {
    match raw {
        Value::String(list) => {
            compile_keyword_list(list.split(' '), case_insensitive, class_name, compiled);
        }
        Value::Array(list) => {
            compile_keyword_list(
                list.iter().filter_map(Value::as_str),
                case_insensitive,
                class_name,
                compiled,
            );
        }
        Value::Object(map) => {
            for (key, value) in map {
                if key == "$pattern" {
                    if let Some(source) = keyword_pattern_source(value) {
                        *pattern = Some(source);
                    }
                    continue;
                }
                compile_keyword_value(value, case_insensitive, key, compiled, pattern);
            }
        }
        _ => {}
    }
}

fn keyword_pattern_source(value: &Value) -> Option<&str> {
    value.as_str().or_else(|| value.get("$regex").and_then(Value::as_str))
}

fn compile_keyword_list<'a>(
    words: impl Iterator<Item = &'a str>,
    case_insensitive: bool,
    class_name: &str,
    compiled: &mut CompiledKeywords,
) {
    for word in words {
        let lowercase = case_insensitive.then(|| word.to_lowercase());
        let mut parts = lowercase.as_deref().unwrap_or(word).split('|');
        let keyword = parts.next().unwrap_or_default();
        let score = match parts.next().filter(|score| !score.is_empty()) {
            Some(provided) => pi_js_compat::number::parse_number(provided),
            None if case_insensitive => f64::from(!COMMON_KEYWORDS.contains(&keyword)),
            None => f64::from(!COMMON_KEYWORDS.contains(&keyword.to_lowercase().as_str())),
        };
        compiled.insert(keyword.encode_utf16().collect(), (class_name.to_owned(), score));
    }
}

fn build_rules(
    language: &CompiledLanguage,
    mode: &CompiledMode,
    children: &[usize],
    illegal: Option<&JsString>,
) -> Vec<Rule> {
    let mut rules = Vec::new();
    for &child in children {
        let child_mode = &language.modes[child];
        rules.push(Rule {
            kind: RuleKind::Begin,
            mode: Some(child),
            regex: compile_cached_regex(&child_mode.begin_source, language.case_insensitive),
        });
    }
    if !mode.terminator_end.is_empty() {
        rules.push(Rule {
            kind: RuleKind::End,
            mode: None,
            regex: compile_cached_regex(&mode.terminator_end, language.case_insensitive),
        });
    }
    if let Some(pattern) = illegal {
        rules.push(Rule {
            kind: RuleKind::Illegal,
            mode: None,
            regex: compile_cached_regex(pattern, language.case_insensitive),
        });
    }
    rules
}

pub(super) fn exec_matcher(
    mode: &CompiledMode,
    next_rule: &mut usize,
    code: &Arc<JsString>,
    last_index: usize,
) -> Option<MatchInfo> {
    let mut regex_index = *next_rule;
    let mut result = exec_from(mode, code, last_index, regex_index);
    if regex_index != 0 && result.as_ref().is_none_or(|found| found.index != last_index) {
        regex_index = 0;
        result = exec_from(mode, code, last_index + 1, regex_index);
    }
    let found = result?;
    let mut next = regex_index + found.position + 1;
    if next == mode.begin_rule_count {
        next = 0;
    }
    *next_rule = next;
    Some(found)
}

fn exec_from(mode: &CompiledMode, code: &Arc<JsString>, last_index: usize, regex_index: usize) -> Option<MatchInfo> {
    let mut earliest = usize::MAX;
    let mut best = None;
    for (offset, rule) in mode.rules.iter().skip(regex_index).enumerate() {
        let Some(found) = rule.regex.captures_from_shared(code, last_index) else {
            continue;
        };
        let whole = found.get(0).expect("whole regex match");
        let start = whole.start();
        if start >= earliest {
            continue;
        }
        earliest = start;
        best = Some((offset, rule, whole, found));
        // No later rule can start earlier; the first rule wins an equal-position match.
        if start == last_index {
            break;
        }
    }
    let (position, rule, whole, captures) = best?;
    Some(MatchInfo {
        index: whole.start(),
        text: whole.text(),
        first_group: captures.get(1).map(|group| group.range()),
        kind: rule.kind,
        mode: rule.mode,
        position,
    })
}
