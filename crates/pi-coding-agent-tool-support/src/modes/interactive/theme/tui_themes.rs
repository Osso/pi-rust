//! Syntax highlighting and component themes (markdown, select list, editor, settings list) derived from the current theme.

use super::*;

fn syntax_formatter(color: ThemeColor) -> HighlightFormatter {
    std::sync::Arc::new(move |text: &JsString| with_theme(|theme| theme.fg(color, text)))
}

fn style_formatter(style: Style) -> HighlightFormatter {
    let chalk = Chalk::stdout();
    std::sync::Arc::new(move |text: &JsString| chalk.paint(&[style], text))
}

fn build_cli_highlight_theme() -> HighlightTheme {
    let mut highlight_theme = HashMap::new();
    let mut insert = |name: &str, formatter: HighlightFormatter| {
        highlight_theme.insert(name.to_owned(), formatter);
    };
    insert("default", syntax_formatter(ThemeColor::Text));
    insert("keyword", syntax_formatter(ThemeColor::SyntaxKeyword));
    insert("built_in", syntax_formatter(ThemeColor::SyntaxType));
    insert("literal", syntax_formatter(ThemeColor::SyntaxNumber));
    insert("number", syntax_formatter(ThemeColor::SyntaxNumber));
    insert("regexp", syntax_formatter(ThemeColor::SyntaxString));
    insert("string", syntax_formatter(ThemeColor::SyntaxString));
    insert("comment", syntax_formatter(ThemeColor::SyntaxComment));
    insert("doctag", syntax_formatter(ThemeColor::SyntaxComment));
    insert("meta", syntax_formatter(ThemeColor::Muted));
    insert("function", syntax_formatter(ThemeColor::SyntaxFunction));
    insert("title", syntax_formatter(ThemeColor::SyntaxFunction));
    insert("class", syntax_formatter(ThemeColor::SyntaxType));
    insert("type", syntax_formatter(ThemeColor::SyntaxType));
    insert("tag", syntax_formatter(ThemeColor::SyntaxPunctuation));
    insert("name", syntax_formatter(ThemeColor::SyntaxKeyword));
    insert("attr", syntax_formatter(ThemeColor::SyntaxVariable));
    insert("variable", syntax_formatter(ThemeColor::SyntaxVariable));
    insert("params", syntax_formatter(ThemeColor::SyntaxVariable));
    insert("operator", syntax_formatter(ThemeColor::SyntaxOperator));
    insert("punctuation", syntax_formatter(ThemeColor::SyntaxPunctuation));
    insert("emphasis", style_formatter(Style::Italic));
    insert("strong", style_formatter(Style::Bold));
    insert("link", style_formatter(Style::Underline));
    insert("addition", syntax_formatter(ThemeColor::ToolDiffAdded));
    insert("deletion", syntax_formatter(ThemeColor::ToolDiffRemoved));
    highlight_theme
}

fn styled_lines(code: &JsString) -> Vec<JsString> {
    let theme = current_theme();
    code.split('\n')
        .map(|line| theme.fg(ThemeColor::MdCodeBlock, line))
        .collect()
}

/// Named language from the explicit extension table; prototype leaks are excluded.
pub type HighlightLanguage = JsString;

/// Highlight a named language, preserving the source's grammar catch.
pub fn highlight_code(
    code: &JsString,
    lang: Option<&HighlightLanguage>,
) -> Result<Vec<JsString>, Box<pi_js_compat::node_error::NativeNodeError>> {
    let valid_lang = lang.filter(|language| supports_language(language));
    let Some(valid_lang) = valid_lang else {
        return Ok(styled_lines(code));
    };
    Ok(try_highlight_code(code, valid_lang).unwrap_or_else(|| code.split('\n').collect()))
}

fn try_highlight_code(code: &JsString, language: &JsString) -> Option<Vec<JsString>> {
    let options = HighlightOptions {
        language: Some(language.clone()),
        ignore_illegals: Some(true),
        language_subset: None,
        theme: build_cli_highlight_theme(),
    };
    // Source catches both grammar errors and throws from theme formatters.
    let highlighted = crate::utils::uncaught::catch_panics(|| highlight(code, &options))
        .ok()?
        .ok()?;
    Some(highlighted.split('\n').collect())
}

/// Get a language identifier from a file path extension.
pub fn get_language_from_path(file_path: &JsString) -> Option<HighlightLanguage> {
    let file_name = file_path.split('/').filter(|part| !part.is_empty()).last()?;
    let extension = file_name.split('.').last()?.to_lowercase();
    if extension.is_empty() {
        return None;
    }
    // Extensions with unmatched surrogates name no language.
    let extension = extension.to_utf8().ok()?;
    const LANGUAGES: &[(&str, &str)] = &[
        ("ts", "typescript"),
        ("tsx", "typescript"),
        ("js", "javascript"),
        ("jsx", "javascript"),
        ("mjs", "javascript"),
        ("cjs", "javascript"),
        ("py", "python"),
        ("rb", "ruby"),
        ("rs", "rust"),
        ("go", "go"),
        ("java", "java"),
        ("kt", "kotlin"),
        ("swift", "swift"),
        ("c", "c"),
        ("h", "c"),
        ("cpp", "cpp"),
        ("cc", "cpp"),
        ("cxx", "cpp"),
        ("hpp", "cpp"),
        ("cs", "csharp"),
        ("php", "php"),
        ("sh", "bash"),
        ("bash", "bash"),
        ("zsh", "bash"),
        ("fish", "fish"),
        ("ps1", "powershell"),
        ("sql", "sql"),
        ("html", "html"),
        ("htm", "html"),
        ("css", "css"),
        ("scss", "scss"),
        ("sass", "sass"),
        ("less", "less"),
        ("json", "json"),
        ("yaml", "yaml"),
        ("yml", "yaml"),
        ("toml", "toml"),
        ("xml", "xml"),
        ("md", "markdown"),
        ("markdown", "markdown"),
        ("dockerfile", "dockerfile"),
        ("makefile", "makefile"),
        ("cmake", "cmake"),
        ("lua", "lua"),
        ("perl", "perl"),
        ("r", "r"),
        ("scala", "scala"),
        ("clj", "clojure"),
        ("ex", "elixir"),
        ("exs", "elixir"),
        ("erl", "erlang"),
        ("hs", "haskell"),
        ("ml", "ocaml"),
        ("vim", "vim"),
        ("graphql", "graphql"),
        ("proto", "protobuf"),
        ("tf", "hcl"),
        ("hcl", "hcl"),
    ];
    LANGUAGES
        .iter()
        .find_map(|(key, language)| (*key == extension).then(|| (*language).into()))
}

struct PiMarkdownTheme;

impl MarkdownTheme for PiMarkdownTheme {
    fn heading(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdHeading, text))
    }

    fn link(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdLink, text))
    }

    fn link_url(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdLinkUrl, text))
    }

    fn code(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdCode, text))
    }

    fn code_block(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdCodeBlock, text))
    }

    fn code_block_border(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdCodeBlockBorder, text))
    }

    fn quote(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdQuote, text))
    }

    fn quote_border(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdQuoteBorder, text))
    }

    fn hr(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdHr, text))
    }

    fn list_bullet(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::MdListBullet, text))
    }

    fn bold(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.bold(text))
    }

    fn italic(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.italic(text))
    }

    fn strikethrough(&self, text: &JsString) -> JsString {
        Chalk::stdout().strikethrough(text)
    }

    fn underline(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.underline(text))
    }

    fn mermaid_border(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::BorderMuted, text))
    }

    fn mermaid_text(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::Text, text))
    }

    fn mermaid_edge(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::Accent, text))
    }

    fn mermaid_edge_label(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::Muted, text))
    }

    fn mermaid_warning(&self, text: &JsString) -> JsString {
        with_theme(|theme| theme.fg(ThemeColor::Warning, text))
    }

    fn highlight_code(&self, code: &JsString, lang: Option<&JsString>) -> Option<Vec<JsString>> {
        let valid_lang = lang.filter(|language| supports_language(language));
        Some(match valid_lang {
            Some(language) => try_highlight_code(code, language).unwrap_or_else(|| styled_lines(code)),
            None => styled_lines(code),
        })
    }
}

pub fn get_markdown_theme() -> Box<dyn MarkdownTheme> {
    Box::new(PiMarkdownTheme)
}

pub fn get_select_list_theme() -> SelectListTheme {
    SelectListTheme {
        selected_prefix: Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Accent, text))),
        selected_text: Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Accent, text))),
        description: Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
        scroll_info: Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
        no_match: Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Muted, text))),
    }
}

pub fn get_editor_theme() -> EditorTheme {
    EditorTheme {
        border_color: Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::BorderMuted, text))),
        prompt_prefix: Some(Rc::new(|text: &JsString| {
            with_theme(|theme| theme.fg(ThemeColor::Accent, text))
        })),
        select_list: get_select_list_theme(),
    }
}

pub fn get_settings_list_theme() -> SettingsListTheme {
    SettingsListTheme {
        label: Rc::new(|text: &JsString, selected: bool| {
            if selected {
                with_theme(|theme| theme.fg(ThemeColor::Accent, text))
            } else {
                text.clone()
            }
        }),
        value: Rc::new(|text: &JsString, selected: bool| {
            if selected {
                with_theme(|theme| theme.fg(ThemeColor::Accent, text))
            } else {
                with_theme(|theme| theme.fg(ThemeColor::Muted, text))
            }
        }),
        description: Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Dim, text))),
        cursor: with_theme(|theme| theme.fg(ThemeColor::Accent, "→ ")),
        hint: Rc::new(|text: &JsString| with_theme(|theme| theme.fg(ThemeColor::Dim, text))),
    }
}
