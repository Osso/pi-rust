//! Block and inline grammar of the pinned `marked` rules.

use super::*;

const TAG_NAMES: &str = "address|article|aside|base|basefont|blockquote|body|caption|center|col|colgroup|dd|details|dialog|dir|div|dl|dt|fieldset|figcaption|figure|footer|form|frame|frameset|h[1-6]|head|header|hr|html|iframe|legend|li|link|main|menu|menuitem|meta|nav|noframes|ol|optgroup|option|p|param|search|section|summary|table|tbody|td|tfoot|th|thead|title|tr|track|ul";
pub(super) fn rx(pattern: &str) -> Regex {
    let mut flags = "";
    let pattern = if let Some(pattern) = pattern.strip_prefix("(?i)") {
        flags = "i";
        pattern
    } else if let Some(pattern) = pattern.strip_prefix("(?m)") {
        flags = "m";
        pattern
    } else {
        pattern
    };
    // marked's property escapes are Unicode rules; its other rules use legacy units.
    let flags = if pattern.contains("\\p{") {
        if flags == "i" { "iu" } else { "u" }
    } else {
        flags
    };
    Regex::with_flags(pattern, flags).unwrap_or_else(|error| panic!("marked rule {pattern}: {error}"))
}
pub(super) fn is_match(regex: &Regex, text: impl Into<JsString>) -> bool {
    regex.is_match(text)
}

pub(super) struct Rules {
    // Block grammar (GFM).
    pub(super) newline: Regex,
    pub(super) block_code: Regex,
    pub(super) fences: Regex,
    pub(super) heading: Regex,
    pub(super) hr: Regex,
    pub(super) html_block: Regex,
    pub(super) lheading: Regex,
    pub(super) list: Regex,
    pub(super) paragraph: Regex,
    pub(super) block_text: Regex,
    pub(super) def: Regex,
    pub(super) blockquote: Regex,
    pub(super) table: Regex,
    // Inline grammar (GFM).
    pub(super) any_punctuation: Regex,
    pub(super) autolink: Regex,
    pub(super) block_skip: Regex,
    pub(super) br: Regex,
    pub(super) inline_code: Regex,
    pub(super) strict_del: Regex,
    pub(super) em_strong_l_delim: Regex,
    pub(super) em_strong_r_delim_ast: Regex,
    pub(super) em_strong_r_delim_und: Regex,
    pub(super) escape: Regex,
    pub(super) link: Regex,
    pub(super) nolink: Regex,
    pub(super) punctuation: Regex,
    pub(super) reflink: Regex,
    pub(super) reflink_search: Regex,
    pub(super) tag: Regex,
    pub(super) inline_text: Regex,
    pub(super) url: Regex,
    pub(super) backpedal: Regex,
    // Other helpers.
    pub(super) code_remove_indent: Regex,
    pub(super) indent_code_compensation: Regex,
    pub(super) beginning_space: Regex,
    pub(super) ending_hash: Regex,
    pub(super) starting_space_char: Regex,
    pub(super) ending_space_char: Regex,
    pub(super) non_space_char: Regex,
    pub(super) new_line_char_global: Regex,
    pub(super) tab_char_global: Regex,
    pub(super) multiple_space_global: Regex,
    pub(super) blank_line: Regex,
    pub(super) double_blank_line: Regex,
    pub(super) blockquote_start: Regex,
    pub(super) blockquote_setext_replace: Regex,
    pub(super) blockquote_setext_replace2: Regex,
    pub(super) list_is_task: Regex,
    pub(super) list_replace_task: Regex,
    pub(super) list_task_checkbox: Regex,
    pub(super) any_line: Regex,
    pub(super) href_brackets: Regex,
    pub(super) table_delimiter: Regex,
    pub(super) table_align_chars: Regex,
    pub(super) table_row_blank_line: Regex,
    pub(super) table_align_right: Regex,
    pub(super) table_align_center: Regex,
    pub(super) table_align_left: Regex,
    pub(super) start_a_tag: Regex,
    pub(super) end_a_tag: Regex,
    pub(super) start_pre_script_tag: Regex,
    pub(super) end_pre_script_tag: Regex,
    pub(super) start_angle_bracket: Regex,
    pub(super) end_angle_bracket: Regex,
    pub(super) unicode_alpha_numeric: Regex,
    pub(super) slash_pipe: Regex,
    pub(super) carriage_return: Regex,
    pub(super) output_link_replace: Regex,
    // LaTeX extensions.
}

fn gfm_paragraph_pattern() -> String {
    r"^([^\n]+(?:\n(?! {0,3}((?:-[\t ]*){3,}|(?:_[ \t]*){3,}|(?:\*[ \t]*){3,})(?:\n+|$)| {0,3}#{1,6}(?:\s|$)| {0,3}>| {0,3}(?:`{3,}(?=[^`\n]*\n)|~{3,})[^\n]*\n| {0,3}(?:[*+-]|1[.)])[ \t]+[^ \t\n]|<\/?({tags})(?: +|\n|\/?>)|<(?:script|pre|style|textarea|!--)| *([^\n ].*)\n {0,3}((?:\| *)?:?-+:? *(?:\| *:?-+:? *)*(?:\| *)?)(?:\n((?:(?! *\n| {0,3}((?:-[\t ]*){3,}|(?:_[ \t]*){3,}|(?:\*[ \t]*){3,})(?:\n+|$)| {0,3}#{1,6}(?:\s|$)| {0,3}>|(?: {4}| {0,3}\t)[^\n]| {0,3}(?:`{3,}(?=[^`\n]*\n)|~{3,})[^\n]*\n| {0,3}(?:[*+-]|1[.)])[ \t]|<\/?({tags})(?: +|\n|\/?>)|<(?:script|pre|style|textarea|!--)).*(?:\n|$))*)\n*|$)| +\n)[^\n]+)*)"
        .replace("{tags}", TAG_NAMES)
}

fn gfm_table_pattern() -> String {
    r"^ *([^\n ].*)\n {0,3}((?:\| *)?:?-+:? *(?:\| *:?-+:? *)*(?:\| *)?)(?:\n((?:(?! *\n| {0,3}((?:-[\t ]*){3,}|(?:_[ \t]*){3,}|(?:\*[ \t]*){3,})(?:\n+|$)| {0,3}#{1,6}(?:\s|$)| {0,3}>|(?: {4}| {0,3}\t)[^\n]| {0,3}(?:`{3,}(?=[^`\n]*\n)|~{3,})[^\n]*\n| {0,3}(?:[*+-]|1[.)])[ \t]|<\/?({tags})(?: +|\n|\/?>)|<(?:script|pre|style|textarea|!--)).*(?:\n|$))*)\n*|$)"
        .replace("{tags}", TAG_NAMES)
}

fn lheading_pattern(gfm: bool) -> String {
    let table = if gfm {
        r"| {0,3}\|?(?:[:\- ]*\|)+[\:\- ]*\n".to_string()
    } else {
        String::new()
    };
    r"^(?! {0,3}(?:[*+-]|\d{1,9}[.)]) |(?: {4}| {0,3}\t)| {0,3}(?:`{3,}|~{3,})| {0,3}>| {0,3}#{1,6}| {0,3}<[^\n>]+>\n{table})((?:.|\n(?!\s*?\n| {0,3}(?:[*+-]|\d{1,9}[.)]) |(?: {4}| {0,3}\t)| {0,3}(?:`{3,}|~{3,})| {0,3}>| {0,3}#{1,6}| {0,3}<[^\n>]+>\n{table}))+?)\n {0,3}(=+|-+) *(?:\n+|$)"
        .replace("{table}", &table)
}

fn html_block_pattern() -> String {
    r#"(?i)^ {0,3}(?:<(script|pre|style|textarea)[\s>][\s\S]*?(?:</\1>[^\n]*\n+|$)|<!--(?:-?>|[\s\S]*?(?:-->|$))[^\n]*(\n+|$)|<\?[\s\S]*?(?:\?>\n*|$)|<![A-Z][\s\S]*?(?:>\n*|$)|<!\[CDATA\[[\s\S]*?(?:\]\]>\n*|$)|</?({tags})(?: +|\n|/?>)[\s\S]*?(?:(?:\n[ \t]*)+\n|$)|<(?!script|pre|style|textarea)([a-z][\w-]*)(?: +[a-zA-Z:_][\w.:-]*(?: *= *"[^"\n]*"| *= *'[^'\n]*'| *= *[^\s"'=<>`]+)?)*? *\/?>(?=[ \t]*(?:\n|$))[\s\S]*?(?:(?:\n[ \t]*)+\n|$)|</(?!script|pre|style|textarea)[a-z][\w-]*\s*>(?=[ \t]*(?:\n|$))[\s\S]*?(?:(?:\n[ \t]*)+\n|$))"#
        .replace("{tags}", TAG_NAMES)
}

fn strip_carets(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut previous: Option<char> = None;
    for ch in pattern.chars() {
        if ch == '^' && previous != Some('[') {
            continue;
        }
        out.push(ch);
        previous = Some(ch);
    }
    out
}

fn blockquote_pattern() -> String {
    let paragraph = strip_carets(&gfm_paragraph_pattern());
    format!("^( {{0,3}}> ?({paragraph}|[^\\n]*)(?:\\n|$))+")
}

pub(super) fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(build_rules)
}

fn build_rules() -> Rules {
    Rules {
        newline: rx(r"^(?:[ \t]*(?:\n|$))+"),
        block_code: rx(r"^((?: {4}| {0,3}\t)[^\n]+(?:\n(?:[ \t]*(?:\n|$))*)?)+"),
        fences: rx(
            r"^ {0,3}(`{3,}(?=[^`\n]*(?:\n|$))|~{3,})([^\n]*)(?:\n|$)(?:|([\s\S]*?)(?:\n|$))(?: {0,3}\1[~`]* *(?=\n|$)|$)",
        ),
        heading: rx(r"^ {0,3}(#{1,6})(?=\s|$)(.*)(?:\n+|$)"),
        hr: rx(r"^ {0,3}((?:-[\t ]*){3,}|(?:_[ \t]*){3,}|(?:\*[ \t]*){3,})(?:\n+|$)"),
        html_block: rx(&html_block_pattern()),
        lheading: rx(&lheading_pattern(true)),
        list: rx(r"^( {0,3}(?:[*+-]|\d{1,9}[.)]))([ \t][^\n]*?)?(?:\n|$)"),
        paragraph: rx(&gfm_paragraph_pattern()),
        block_text: rx(r"^[^\n]+"),
        def: rx(
            r#"^ {0,3}\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\]: *(?:\n[ \t]*)?([^<\s][^\s]*|<.*?>)(?:(?: +(?:\n[ \t]*)?| *\n[ \t]*)((?:"(?:\\"?|[^"\\])*"|'[^'\n]*(?:\n[^'\n]+)*\n?'|\([^()]*\))))? *(?:\n+|$)"#,
        ),
        blockquote: rx(&blockquote_pattern()),
        table: rx(&gfm_table_pattern()),
        any_punctuation: rx(r"\\([\p{P}\p{S}])"),
        autolink: rx(
            r"^<([a-zA-Z][a-zA-Z0-9+.-]{1,31}:[^\s\x00-\x1f<>]*|[a-zA-Z0-9.!#$%&'*+/=?^_`{|}~-]+(@)[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)+(?![-_]))>",
        ),
        block_skip: rx(
            r"\[(?:[^\[\]`]|(?<a>`+)[^`]+\k<a>(?!`))*?\]\((?:\\[\s\S]|[^\\\(\)]|\((?:\\[\s\S]|[^\\\(\)])*\))*\)|(?<!`)()(?<b>`+)[^`]+\k<b>(?!`)|<(?! )[^<>]*?>",
        ),
        br: rx(r"^( {2,}|\\)\n(?!\s*$)"),
        inline_code: rx(r"^(`+)([^`]|[^`][\s\S]*?[^`])\1(?!`)"),
        strict_del: rx(r"^(~~)(?=[^\s~])((?:\\.|[^\\])*?(?:\\.|[^\s~\\]))\1(?=[^~]|$)"),
        em_strong_l_delim: rx(
            r"^(?:\*+(?:((?!\*)(?!~)[\p{P}\p{S}])|([^\s*]))?)|^_+(?:((?!_)(?!~)[\p{P}\p{S}])|([^\s_]))?",
        ),
        em_strong_r_delim_ast: rx(
            r"^[^_*]*?__[^_*]*?\*[^_*]*?(?=__)|[^*]+(?=[^*])|(?!\*)(?!~)[\p{P}\p{S}](\*+)(?=[\s]|$)|(?:[^\s\p{P}\p{S}]|~)(\*+)(?!\*)(?=(?!~)[\s\p{P}\p{S}]|$)|(?!\*)(?!~)[\s\p{P}\p{S}](\*+)(?=(?:[^\s\p{P}\p{S}]|~))|[\s](\*+)(?!\*)(?=(?!~)[\p{P}\p{S}])|(?!\*)(?!~)[\p{P}\p{S}](\*+)(?!\*)(?=(?!~)[\p{P}\p{S}])|(?:[^\s\p{P}\p{S}]|~)(\*+)(?=(?:[^\s\p{P}\p{S}]|~))",
        ),
        em_strong_r_delim_und: rx(
            r"^[^_*]*?\*\*[^_*]*?_[^_*]*?(?=\*\*)|[^_]+(?=[^_])|(?!_)[\p{P}\p{S}](_+)(?=[\s]|$)|[^\s\p{P}\p{S}](_+)(?!_)(?=[\s\p{P}\p{S}]|$)|(?!_)[\s\p{P}\p{S}](_+)(?=[^\s\p{P}\p{S}])|[\s](_+)(?!_)(?=[\p{P}\p{S}])|(?!_)[\p{P}\p{S}](_+)(?!_)(?=[\p{P}\p{S}])",
        ),
        escape: rx(r##"^\\([!"#$%&'()*+,\-./:;<=>?@\[\]\\^_`{|}~])"##),
        link: rx(
            r#"^!?\[((?:\[(?:\\[\s\S]|[^\[\]\\])*\]|\\[\s\S]|`+(?!`)[^`]*?`+(?!`)|``+(?=\])|[^\[\]\\`])*?)\]\(\s*(<(?:\\.|[^\n<>\\])+>|[^ \t\n\x00-\x1f]*)(?:(?:[ \t]+(?:\n[ \t]*)?|\n[ \t]*)("(?:\\"?|[^"\\])*"|'(?:\\'?|[^'\\])*'|\((?:\\\)?|[^)\\])*\)))?\s*\)"#,
        ),
        nolink: rx(r"^!?\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\](?:\[\])?"),
        punctuation: rx(r"^((?![*_])[\s\p{P}\p{S}])"),
        reflink: rx(
            r"^!?\[((?:\[(?:\\[\s\S]|[^\[\]\\])*\]|\\[\s\S]|`+(?!`)[^`]*?`+(?!`)|``+(?=\])|[^\[\]\\`])*?)\]\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\]",
        ),
        reflink_search: rx(
            r"!?\[((?:\[(?:\\[\s\S]|[^\[\]\\])*\]|\\[\s\S]|`+(?!`)[^`]*?`+(?!`)|``+(?=\])|[^\[\]\\`])*?)\]\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\]|!?\[((?!\s*\])(?:\\[\s\S]|[^\[\]\\])+)\](?:\[\])?(?!\()",
        ),
        tag: rx(
            r#"^<!--(?:-?>|[\s\S]*?-->)|^</[a-zA-Z][\w:-]*\s*>|^<[a-zA-Z][\w-]*(?:\s+[a-zA-Z:_][\w.:-]*(?:\s*=\s*"[^"]*"|\s*=\s*'[^']*'|\s*=\s*[^\s"'=<>`]+)?)*?\s*\/?>|^<\?[\s\S]*?\?>|^<![a-zA-Z]+\s[\s\S]*?>|^<!\[CDATA\[[\s\S]*?\]\]>"#,
        ),
        inline_text: rx(
            r"^([`~]+|[^`~])(?:(?= {2,}\n)|(?=[a-zA-Z0-9.!#$%&'*+\/=?_`{\|}~-]+@)|[\s\S]*?(?:(?=[\\<!\[`*~_]|\b_|[hH][tT][tT][pP][sS]?|[fF][tT][pP]:\/\/|www\.|$)|[^ ](?= {2,}\n)|[^a-zA-Z0-9.!#$%&'*+\/=?_`{\|}~-](?=[a-zA-Z0-9.!#$%&'*+\/=?_`{\|}~-]+@)))",
        ),
        url: rx(
            r"^((?:[hH][tT][tT][pP][sS]?|[fF][tT][pP]):\/\/|www\.)(?:[a-zA-Z0-9\-]+\.?)+[^\s<]*|^[A-Za-z0-9._+-]+(@)[a-zA-Z0-9-_]+(?:\.[a-zA-Z0-9-_]*[a-zA-Z0-9])+(?![-_])",
        ),
        backpedal: rx(r#"(?:[^?!.,:;*_'"~()&]+|\([^)]*\)|&(?![a-zA-Z0-9]+;$)|[?!.,:;*_'"~)]+(?!$))+"#),
        code_remove_indent: rx(r"(?m)^(?: {1,4}| {0,3}\t)"),
        indent_code_compensation: rx(r"^(\s+)(?:```)"),
        beginning_space: rx(r"^\s+"),
        ending_hash: rx(r"#$"),
        starting_space_char: rx(r"^ "),
        ending_space_char: rx(r" $"),
        non_space_char: rx(r"[^ ]"),
        new_line_char_global: rx(r"\n"),
        tab_char_global: rx(r"\t"),
        multiple_space_global: rx(r"\s+"),
        blank_line: rx(r"^[ \t]*$"),
        double_blank_line: rx(r"\n[ \t]*\n[ \t]*$"),
        blockquote_start: rx(r"^ {0,3}>"),
        blockquote_setext_replace: rx(r"\n {0,3}((?:=+|-+) *)(?=\n|$)"),
        blockquote_setext_replace2: rx(r"(?m)^ {0,3}>[ \t]?"),
        list_is_task: rx(r"^\[[ xX]\] +\S"),
        list_replace_task: rx(r"^\[[ xX]\] +"),
        list_task_checkbox: rx(r"\[[ xX]\]"),
        any_line: rx(r"\n.*\n"),
        href_brackets: rx(r"^<(.*)>$"),
        table_delimiter: rx(r"[:|]"),
        table_align_chars: rx(r"^\||\| *$"),
        table_row_blank_line: rx(r"\n[ \t]*$"),
        table_align_right: rx(r"^ *-+: *$"),
        table_align_center: rx(r"^ *:-+: *$"),
        table_align_left: rx(r"^ *:-+ *$"),
        start_a_tag: rx(r"(?i)^<a "),
        end_a_tag: rx(r"(?i)^</a>"),
        start_pre_script_tag: rx(r"(?i)^<(pre|code|kbd|script)(\s|>)"),
        end_pre_script_tag: rx(r"(?i)^</(pre|code|kbd|script)(\s|>)"),
        start_angle_bracket: rx(r"^<"),
        end_angle_bracket: rx(r">$"),
        unicode_alpha_numeric: rx(r"[\p{L}\p{N}]"),
        slash_pipe: rx(r"\\\|"),
        carriage_return: rx(r"\r\n|\r"),
        output_link_replace: rx(r"\\([\[\]])"),
    }
}
