use super::frontmatter::parse_frontmatter;
use super::types::{ExecutionEnv, FileError, FileErrorCode, FileInfo, FileKind, PromptTemplate};
use crate::harness::types::{NodeRejection, separate_rejection};
use pi_js_compat::collator::locale_compare_utf16;
use pi_js_compat::js_json::JsString;
use pi_js_compat::string::js_trim;

/// Stable diagnostic codes emitted while loading prompt templates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptTemplateDiagnosticCode {
    FileInfoFailed,
    ListFailed,
    ReadFailed,
    ParseFailed,
}

impl PromptTemplateDiagnosticCode {
    /// Returns the exact source diagnostic code literal.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileInfoFailed => "file_info_failed",
            Self::ListFailed => "list_failed",
            Self::ReadFailed => "read_failed",
            Self::ParseFailed => "parse_failed",
        }
    }
}

/// Diagnostic severity emitted while loading prompt templates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptTemplateDiagnosticType {
    Warning,
}

impl PromptTemplateDiagnosticType {
    /// Returns the exact source diagnostic severity literal.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
        }
    }
}

/// Value-only diagnostic emitted while loading prompt templates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplateDiagnostic {
    pub r#type: PromptTemplateDiagnosticType,
    pub code: PromptTemplateDiagnosticCode,
    pub message: JsString,
    pub path: JsString,
}

/// Prompt templates and diagnostics produced by [`load_prompt_templates`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PromptTemplateLoadResult {
    pub prompt_templates: Vec<PromptTemplate>,
    pub diagnostics: Vec<PromptTemplateDiagnostic>,
}

/// A prompt template tagged with its application-defined source value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcedPromptTemplate<TSource> {
    pub prompt_template: PromptTemplate,
    pub source: TSource,
}

/// A diagnostic tagged with its application-defined source value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcedPromptTemplateDiagnostic<TSource> {
    pub diagnostic: PromptTemplateDiagnostic,
    pub source: TSource,
}

/// Sourced prompt templates and diagnostics produced by [`load_sourced_prompt_templates`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcedPromptTemplateLoadResult<TSource> {
    pub prompt_templates: Vec<SourcedPromptTemplate<TSource>>,
    pub diagnostics: Vec<SourcedPromptTemplateDiagnostic<TSource>>,
}

/// Application subtype mapping applied to each loaded prompt template.
pub type PromptTemplateMapper<'a, TSource> = dyn Fn(&PromptTemplate, &TSource) -> PromptTemplate + Sync + 'a;

/// Load prompt templates from one or more paths.
///
/// Directory inputs load direct `.md` children non-recursively; file inputs load explicit `.md`
/// files. Missing paths and non-markdown files are skipped; read and parse failures become
/// diagnostics.
pub async fn load_prompt_templates(
    env: &dyn ExecutionEnv,
    paths: &[&JsString],
) -> Result<PromptTemplateLoadResult, NodeRejection> {
    let mut result = PromptTemplateLoadResult::default();
    for path in paths {
        let info = match separate_rejection(env.file_info(path).await)? {
            Ok(info) => info,
            Err(error) => {
                push_file_info_diagnostic(&mut result.diagnostics, &error, path);
                continue;
            }
        };
        match resolve_kind(env, &info, &mut result.diagnostics).await? {
            Some(FileKind::Directory) => {
                let directory = load_templates_from_dir(env, &info.path).await?;
                result.prompt_templates.extend(directory.prompt_templates);
                result.diagnostics.extend(directory.diagnostics);
            }
            Some(FileKind::File) if info.name.ends_with(".md") => {
                let (prompt_template, diagnostics) = load_template_from_file(env, &info.path, &info.name).await?;
                result.prompt_templates.extend(prompt_template);
                result.diagnostics.extend(diagnostics);
            }
            _ => {}
        }
    }
    Ok(result)
}

/// Load prompt templates from source-tagged paths.
///
/// `map_prompt_template` maps each loaded template into an application subtype while preserving
/// its source.
pub async fn load_sourced_prompt_templates<TSource: Clone>(
    env: &dyn ExecutionEnv,
    inputs: &[(JsString, TSource)],
    map_prompt_template: Option<&PromptTemplateMapper<'_, TSource>>,
) -> Result<SourcedPromptTemplateLoadResult<TSource>, NodeRejection> {
    Ok({
        let mut prompt_templates = Vec::new();
        let mut diagnostics = Vec::new();
        for (path, source) in inputs {
            let result = load_prompt_templates(env, &[path]).await?;
            for prompt_template in result.prompt_templates {
                let mapped = match map_prompt_template {
                    Some(map) => map(&prompt_template, source),
                    None => prompt_template,
                };
                prompt_templates.push(SourcedPromptTemplate {
                    prompt_template: mapped,
                    source: source.clone(),
                });
            }
            for diagnostic in result.diagnostics {
                diagnostics.push(SourcedPromptTemplateDiagnostic {
                    diagnostic,
                    source: source.clone(),
                });
            }
        }
        SourcedPromptTemplateLoadResult {
            prompt_templates,
            diagnostics,
        }
    })
}

async fn load_templates_from_dir(
    env: &dyn ExecutionEnv,
    dir: &JsString,
) -> Result<PromptTemplateLoadResult, NodeRejection> {
    Ok({
        let mut result = PromptTemplateLoadResult::default();
        let entries = match separate_rejection(env.list_dir(dir, None).await)? {
            Ok(entries) => entries,
            Err(error) => {
                result.diagnostics.push(PromptTemplateDiagnostic {
                    r#type: PromptTemplateDiagnosticType::Warning,
                    code: PromptTemplateDiagnosticCode::ListFailed,
                    message: error.message,
                    path: dir.to_owned(),
                });
                return Ok(result);
            }
        };

        let mut sorted = entries;
        sorted.sort_by(|left, right| locale_compare_utf16(left.name.units(), right.name.units()));
        for entry in sorted {
            if resolve_kind(env, &entry, &mut result.diagnostics).await? != Some(FileKind::File)
                || !entry.name.ends_with(".md")
            {
                continue;
            }
            let (prompt_template, diagnostics) = load_template_from_file(env, &entry.path, &entry.name).await?;
            if let Some(prompt_template) = prompt_template {
                result.prompt_templates.push(prompt_template);
            }
            result.diagnostics.extend(diagnostics);
        }
        result
    })
}

async fn load_template_from_file(
    env: &dyn ExecutionEnv,
    file_path: &JsString,
    file_name: &JsString,
) -> Result<(Option<PromptTemplate>, Vec<PromptTemplateDiagnostic>), NodeRejection> {
    let content = match separate_rejection(env.read_text_file(file_path, None).await)? {
        Ok(content) => content,
        Err(error) => {
            let diagnostic = template_warning(PromptTemplateDiagnosticCode::ReadFailed, error.message, file_path);
            return Ok((None, vec![diagnostic]));
        }
    };
    let parsed = match parse_frontmatter(&content) {
        Ok(parsed) => parsed,
        Err(error) => {
            let message = error.message().into();
            let diagnostic = template_warning(PromptTemplateDiagnosticCode::ParseFailed, message, file_path);
            return Ok((None, vec![diagnostic]));
        }
    };
    let description = template_description(&parsed.frontmatter, &parsed.body);
    let template = PromptTemplate {
        name: strip_markdown_extension(file_name),
        description: Some(description),
        content: parsed.body.into(),
    };
    Ok((Some(template), Vec::new()))
}

fn template_warning(
    code: PromptTemplateDiagnosticCode,
    message: JsString,
    path: &JsString,
) -> PromptTemplateDiagnostic {
    PromptTemplateDiagnostic {
        r#type: PromptTemplateDiagnosticType::Warning,
        code,
        message,
        path: path.to_owned(),
    }
}

/// The frontmatter description, else the first non-blank body line cut to 60 UTF-16 units
/// with `...` appended when longer.
fn template_description(frontmatter: &serde_json::Value, body: &str) -> JsString {
    let description = frontmatter
        .get("description")
        .and_then(|value| value.as_str())
        .map(JsString::from)
        .unwrap_or_default();
    if !description.is_empty() {
        return description;
    }
    let Some(first_line) = body.split('\n').find(|line| !js_trim(line).is_empty()) else {
        return description;
    };
    let mut description = JsString::from(first_line).slice(0, 60);
    if first_line.encode_utf16().count() > 60 {
        description.push_str("...");
    }
    description
}

fn strip_markdown_extension(file_name: &JsString) -> JsString {
    let suffix_start = file_name.len().saturating_sub(3);
    if file_name.len() >= 3 && file_name.slice(suffix_start, file_name.len()).to_lowercase() == ".md" {
        return file_name.slice(0, suffix_start);
    }
    file_name.clone()
}

async fn resolve_kind(
    env: &dyn ExecutionEnv,
    info: &FileInfo,
    diagnostics: &mut Vec<PromptTemplateDiagnostic>,
) -> Result<Option<FileKind>, NodeRejection> {
    Ok(super::skills::resolve_file_kind(env, info)
        .await?
        .unwrap_or_else(|error| {
            push_file_info_diagnostic(diagnostics, &error, &info.path);
            None
        }))
}

fn push_file_info_diagnostic(diagnostics: &mut Vec<PromptTemplateDiagnostic>, error: &FileError, path: &JsString) {
    if error.code == FileErrorCode::NotFound {
        return;
    }
    diagnostics.push(PromptTemplateDiagnostic {
        r#type: PromptTemplateDiagnosticType::Warning,
        code: PromptTemplateDiagnosticCode::FileInfoFailed,
        message: error.message.clone(),
        path: path.to_owned(),
    });
}

/// Parses ASCII-space/tab-delimited arguments, removing quotes and preserving empty tokens.
pub fn parse_command_args(input: impl Into<JsString>) -> Vec<JsString> {
    let input = input.into();
    let units = input.units();
    let mut scanner = ArgScanner::default();
    let mut index = 0;
    while index < units.len() {
        index = scanner.consume(units, index);
        // An unterminated quote is literal: restart after it with just the quote character.
        if scanner.quote.is_some() && index == units.len() - 1 {
            scanner.quote = None;
            scanner.current = JsString::from_utf16(vec![units[scanner.quote_start]]);
            index = scanner.quote_start;
        }
        index += 1;
    }
    if scanner.in_arg {
        scanner.args.push(scanner.current);
    }
    scanner.args
}

#[derive(Default)]
struct ArgScanner {
    args: Vec<JsString>,
    current: JsString,
    in_arg: bool,
    quote: Option<u16>,
    quote_start: usize,
}

impl ArgScanner {
    /// Consumes the unit at `index`; returns the index of the last unit consumed.
    fn consume(&mut self, units: &[u16], index: usize) -> usize {
        const BACKSLASH: u16 = 0x5c;
        const DOUBLE_QUOTE: u16 = 0x22;
        const SINGLE_QUOTE: u16 = 0x27;
        const SPACE: u16 = 0x20;
        const TAB: u16 = 0x09;
        let unit = units[index];
        match self.quote {
            Some(active) if unit == BACKSLASH && units.get(index + 1) == Some(&active) => {
                self.current.push_unit(active);
                return index + 1;
            }
            Some(active) if unit == active => self.quote = None,
            Some(_) => self.current.push_unit(unit),
            None if !self.in_arg && matches!(unit, DOUBLE_QUOTE | SINGLE_QUOTE) => {
                self.quote = Some(unit);
                self.quote_start = index;
                self.in_arg = true;
            }
            None if matches!(unit, SPACE | TAB) => {
                if self.in_arg {
                    self.args.push(std::mem::take(&mut self.current));
                    self.in_arg = false;
                }
            }
            None => {
                self.current.push_unit(unit);
                self.in_arg = true;
            }
        }
        index
    }
}

/// Substitutes all placeholders in one pass; placeholder text inside arguments stays literal.
pub fn substitute_args(content: impl Into<JsString>, args: &[JsString]) -> JsString {
    use pi_js_compat::js_regex::JsRegex;
    let placeholders =
        JsRegex::new(r"\$\{@:(\d+)(?::(\d+))?\}|\$(ARGUMENTS|@|\d+)").expect("valid prompt-template placeholder regex");
    placeholders.replace_all_with(content, |captures| {
        if let Some(start_capture) = captures.get(1) {
            let start = parse_position(&start_capture.text()).saturating_sub(1).min(args.len());
            let end = captures.get(2).map_or(args.len(), |length| {
                start.saturating_add(parse_position(&length.text())).min(args.len())
            });
            return JsString::join(&args[start..end], " ");
        }

        let Some(placeholder) = captures.get(3).map(|capture| capture.text()) else {
            return JsString::default();
        };
        if placeholder == "ARGUMENTS" || placeholder == "@" {
            return JsString::join(args, " ");
        }
        parse_position(&placeholder)
            .checked_sub(1)
            .and_then(|index| args.get(index))
            .cloned()
            .unwrap_or_default()
    })
}

fn parse_position(text: &JsString) -> usize {
    text.units().iter().fold(0usize, |value, digit| {
        value
            .saturating_mul(10)
            .saturating_add(usize::from(*digit - u16::from(b'0')))
    })
}

/// Formats only the template content with positional arguments.
pub fn format_prompt_template_invocation(template: &PromptTemplate, args: &[JsString]) -> JsString {
    substitute_args(&template.content, args)
}
