//! Port of the highlight.js 10.7.3 core engine that the coding agent uses.
//!
//! Grammars are generated from the pinned package into `grammars.json` by
//! `scripts/hljs-grammar-gen.mjs`; this module compiles and interprets them.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

use pi_js_compat::js_json::JsString;
use pi_js_compat::js_regex::JsRegex;

type GrammarRegexCache = Mutex<BTreeMap<(JsString, bool), Arc<JsRegex>>>;
type CompiledKeywords = BTreeMap<Vec<u16>, (String, f64)>;

mod compile;
mod emitter;
mod highlighter;
use compile::{compile_cached_regex, compile_language, exec_matcher};
use emitter::{Emitter, escape_html};
use highlighter::highlight_compiled;

use serde::{Deserialize, Deserializer};
use serde_json::Value;

const CLASS_PREFIX: &str = "hljs-";
const COMMON_KEYWORDS: [&str; 11] = [
    "of", "and", "for", "in", "not", "or", "if", "then", "parent", "list", "value",
];
const DEFAULT_KEYWORD_CLASS: &str = "keyword";
const GRAMMARS: &str = include_str!("grammars.json");

/// Result of highlighting one snippet.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HighlightResult {
    pub value: JsString,
    pub relevance: f64,
    pub language: String,
    pub illegal: bool,
}

#[derive(Deserialize)]
struct GrammarFile {
    languages: Vec<LanguageEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LanguageEntry {
    #[serde(skip)]
    compiled: OnceLock<CompiledLanguage>,
    key: String,
    root: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    aliases: Vec<String>,
    #[serde(default)]
    superset_of: Option<String>,
    #[serde(default)]
    disable_autodetect: bool,
    #[serde(default)]
    case_insensitive: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    class_name_aliases: HashMap<String, String>,
    defs: HashMap<u32, ModeDef>,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ModeDef {
    #[serde(default)]
    id: u32,
    #[serde(default, deserialize_with = "present_or_empty")]
    class_name: Option<String>,
    #[serde(default)]
    begin: Option<Pattern>,
    #[serde(default)]
    end: Option<Pattern>,
    #[serde(default)]
    illegal: Option<Illegal>,
    #[serde(default)]
    keywords: Option<Value>,
    #[serde(default, deserialize_with = "present_or_empty")]
    contains: Option<Vec<ContainsEntry>>,
    #[serde(default)]
    relevance: Option<f64>,
    #[serde(default)]
    exclude_begin: bool,
    #[serde(default)]
    exclude_end: bool,
    #[serde(default)]
    return_begin: bool,
    #[serde(default)]
    return_end: bool,
    #[serde(default)]
    ends_with_parent: bool,
    #[serde(default)]
    ends_parent: bool,
    #[serde(default)]
    starts: Option<ContainsEntry>,
    #[serde(default, deserialize_with = "null_as_default")]
    variants: Vec<ContainsEntry>,
    #[serde(default)]
    lexemes: Option<Pattern>,
    #[serde(default)]
    sub_language: Option<SubLanguage>,
    #[serde(default)]
    skip: bool,
    #[serde(default)]
    begin_keywords: Option<String>,
    #[serde(default)]
    end_same_as_begin: bool,
    #[serde(default, rename = "match")]
    match_: Option<Pattern>,
    #[serde(default, rename = "on:begin")]
    on_begin: Option<Callback>,
    #[serde(default, rename = "on:end")]
    on_end: Option<Callback>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Pattern {
    Literal(String),
    Regex(RegexSource),
}

#[derive(Debug, Clone, Deserialize)]
struct RegexSource {
    #[serde(rename = "$regex")]
    source: String,
}

impl Pattern {
    fn source(&self) -> &str {
        match self {
            Self::Literal(source) => source,
            Self::Regex(regex) => &regex.source,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum Illegal {
    One(Pattern),
    Many(Vec<Pattern>),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum ContainsEntry {
    SelfRef(String),
    Mode(ModeRef),
    Group(Vec<ContainsEntry>),
}

#[derive(Debug, Clone, Deserialize)]
struct ModeRef {
    #[serde(rename = "$ref")]
    id: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum SubLanguage {
    One(String),
    Many(Vec<String>),
}

#[derive(Debug, Clone, Deserialize)]
struct Callback {
    #[serde(rename = "$fn")]
    name: String,
}

struct CompiledLanguage {
    case_insensitive: bool,
    class_name_aliases: HashMap<String, String>,
    modes: Vec<CompiledMode>,
    root: usize,
}

#[derive(Default)]
struct CompiledMode {
    class_name: Option<String>,
    first_parent: Option<usize>,
    begin_source: JsString,
    end: Option<Arc<JsRegex>>,
    terminator_end: JsString,
    keywords: CompiledKeywords,
    keyword_pattern: Option<Arc<JsRegex>>,
    begin_rule_count: usize,
    relevance: f64,
    exclude_begin: bool,
    exclude_end: bool,
    return_begin: bool,
    return_end: bool,
    ends_with_parent: bool,
    ends_parent: bool,
    skip: bool,
    sub_language: Option<SubLanguage>,
    on_begin: Option<String>,
    on_end: Option<String>,
    end_same_as_begin: bool,
    starts: Option<usize>,
    rules: Vec<Rule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuleKind {
    Begin,
    End,
    Illegal,
}

#[derive(Clone)]
struct Rule {
    kind: RuleKind,
    mode: Option<usize>,
    regex: Arc<JsRegex>,
}

struct MatchInfo {
    index: usize,
    text: JsString,
    first_group: Option<Range<usize>>,
    kind: RuleKind,
    mode: Option<usize>,
    position: usize,
}

/// Treats JSON `null` as the default value, matching falsy JavaScript fields.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A present but null class name or child list clears the inherited value; only omission inherits.
fn present_or_empty<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    null_as_default(deserializer).map(Some)
}

fn grammar_file() -> &'static GrammarFile {
    static FILE: LazyLock<GrammarFile> =
        LazyLock::new(|| serde_json::from_str(GRAMMARS).expect("generated grammars must parse"));
    &FILE
}

impl LanguageEntry {
    fn compiled(&self) -> &CompiledLanguage {
        self.compiled.get_or_init(|| compile_language(self))
    }
}

fn language_index() -> &'static HashMap<&'static str, &'static LanguageEntry> {
    static INDEX: LazyLock<HashMap<&str, &LanguageEntry>> = LazyLock::new(|| {
        let languages = &grammar_file().languages;
        let mut index = HashMap::new();
        // Later registrations win alias collisions; canonical names always win over aliases.
        for entry in languages {
            for alias in &entry.aliases {
                index.insert(alias.as_str(), entry);
            }
        }
        index.extend(languages.iter().map(|entry| (entry.key.as_str(), entry)));
        index
    });
    &INDEX
}

fn resolve_language(name: &JsString) -> Option<&'static LanguageEntry> {
    // Registered names are scalars, so a name with an unpaired surrogate cannot match.
    let lower = name.to_utf8().ok()?.to_lowercase();
    language_index().get(lower.as_str()).copied()
}

/// True when highlight.js would find the language.
pub(crate) fn supports_language(name: &JsString) -> bool {
    resolve_language(name).is_some()
}

/// Highlights `code` as `language`, mirroring `hljs.highlight(code, {language, ignoreIllegals})`.
pub(crate) fn highlight(language: &JsString, code: &JsString, ignore_illegals: bool) -> Option<HighlightResult> {
    let entry = resolve_language(language)?;
    let mut continuations = HashMap::new();
    let result = highlight_compiled(
        entry.compiled(),
        &Arc::new(code.clone()),
        ignore_illegals,
        None,
        &mut continuations,
    );
    Some(HighlightResult {
        value: result.value,
        relevance: result.relevance,
        language: entry.key.clone(),
        illegal: result.illegal,
    })
}

/// Mirrors `hljs.highlightAuto(code, languageSubset)`.
pub(crate) fn highlight_auto(code: &JsString, subset: Option<&[JsString]>) -> HighlightResult {
    highlight_auto_internal(&Arc::new(code.clone()), subset).0
}

fn highlight_auto_internal(code: &Arc<JsString>, subset: Option<&[JsString]>) -> (HighlightResult, Emitter) {
    let mut plaintext_emitter = Emitter::new();
    plaintext_emitter.add_text(code.as_ref().clone());
    let mut results = vec![(
        HighlightResult {
            value: escape_html(code),
            relevance: 0.0,
            language: String::new(),
            illegal: false,
        },
        plaintext_emitter,
    )];
    let highlight_entry = |entry| highlight_auto_candidate(code, entry);
    if let Some(subset) = subset {
        results.extend(subset.iter().filter_map(resolve_language).filter_map(highlight_entry));
    } else {
        results.extend(grammar_file().languages.iter().filter_map(highlight_entry));
    }
    results.sort_by(|(left, _), (right, _)| {
        if left.relevance != right.relevance {
            // Array.sort treats a NaN comparison result as equal.
            return right
                .relevance
                .partial_cmp(&left.relevance)
                .unwrap_or(std::cmp::Ordering::Equal);
        }
        let left_superset = superset_of(&left.language);
        let right_superset = superset_of(&right.language);
        if left_superset == Some(right.language.as_str()) {
            return std::cmp::Ordering::Greater;
        }
        if right_superset == Some(left.language.as_str()) {
            return std::cmp::Ordering::Less;
        }
        std::cmp::Ordering::Equal
    });
    results.remove(0)
}

fn highlight_auto_candidate(code: &Arc<JsString>, entry: &LanguageEntry) -> Option<(HighlightResult, Emitter)> {
    if entry.disable_autodetect {
        return None;
    }
    let result = highlight_compiled(entry.compiled(), code, false, None, &mut HashMap::new());
    Some((
        HighlightResult {
            value: result.value,
            relevance: result.relevance,
            language: entry.key.clone(),
            illegal: result.illegal,
        },
        result.emitter,
    ))
}

fn superset_of(language: &str) -> Option<&'static str> {
    language_index().get(language)?.superset_of.as_deref()
}

fn escape_regex(value: &JsString) -> JsString {
    static SPECIAL: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new(r"[-/\\^$*+?.()|\[\]{}]").expect("escape regex"));
    SPECIAL.replace_all(value, r"\$&")
}
