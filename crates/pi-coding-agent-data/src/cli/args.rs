//! CLI argument parsing and help display (`cli/args.ts`).

use indexmap::IndexMap;
use pi_agent_core::harness::ThinkingLevel;
use pi_js_compat::js_json::JsString;

pub use crate::core::permissions::presets::ApprovalPresetName;
use crate::core::permissions::presets::is_approval_preset_name;

mod help;
pub use help::print_help;

const VALID_THINKING_LEVELS: [ThinkingLevel; 8] = ThinkingLevel::ALL;
/// Rendering pads every line to the width, so larger values only exhaust memory.
const MAX_EXPORT_COLUMNS: u64 = 10_000;

pub fn is_valid_thinking_level(level: &str) -> bool {
    VALID_THINKING_LEVELS
        .iter()
        .any(|valid_level| valid_level.as_str() == level)
}

pub fn parse_thinking_level(level: &str) -> Option<ThinkingLevel> {
    ThinkingLevel::parse(level)
}

/// `Mode` output mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Text,
    Json,
    Rpc,
}

impl Mode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
            Self::Rpc => "rpc",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "text" => Some(Self::Text),
            "json" => Some(Self::Json),
            "rpc" => Some(Self::Rpc),
            _ => None,
        }
    }
}

/// `listModels?: string | true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListModels {
    All,
    Search(String),
}

/// Unknown long flag values captured for extension flag handling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnknownFlagValue {
    Boolean(bool),
    String(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticType {
    Warning,
    Error,
}

impl DiagnosticType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: DiagnosticType,
    pub message: String,
}

fn error(message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        kind: DiagnosticType::Error,
        message: message.into(),
    }
}

fn warning(message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        kind: DiagnosticType::Warning,
        message: message.into(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerRestart {
    Server,
    Crash,
}

impl ServerRestart {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Crash => "crash",
        }
    }
}

/// Parsed CLI arguments.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Args {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub api_key: Option<String>,
    pub system_prompt: Option<String>,
    pub append_system_prompt: Option<Vec<String>>,
    pub thinking: Option<ThinkingLevel>,
    pub continue_session: Option<bool>,
    pub resume: Option<bool>,
    pub help: Option<bool>,
    pub version: Option<bool>,
    pub mode: Option<Mode>,
    pub name: Option<String>,
    /// Parent reference for a new sub-agent session launched by `pi server`.
    pub subagent_of: Option<String>,
    pub no_session: Option<bool>,
    pub no_supervisor: Option<bool>,
    /// Hidden RPC worker started by `pi server` for remote tool calls; it never starts model turns on its own.
    pub tool_session: bool,
    /// Hidden signal from the daemon when it restarts a worker.
    pub server_restart: Option<ServerRestart>,
    /// Native because the self-restart handoff replaces it with a persisted session path.
    pub session: Option<JsString>,
    pub session_id: Option<String>,
    pub fork: Option<String>,
    pub session_dir: Option<String>,
    pub models: Option<Vec<String>>,
    pub tools: Option<Vec<String>>,
    pub exclude_tools: Option<Vec<String>>,
    pub permission_prompt_tool: Option<String>,
    pub approval_preset: Option<ApprovalPresetName>,
    pub no_tools: Option<bool>,
    pub no_builtin_tools: Option<bool>,
    pub extensions: Option<Vec<String>>,
    pub no_extensions: Option<bool>,
    pub print: Option<bool>,
    pub export: Option<String>,
    pub terminal_export: Option<bool>,
    pub export_terminal: Option<String>,
    pub export_columns: Option<u64>,
    pub no_skills: Option<bool>,
    pub skills: Option<Vec<String>>,
    pub prompt_templates: Option<Vec<String>>,
    pub no_prompt_templates: Option<bool>,
    pub themes: Option<Vec<String>>,
    pub no_themes: Option<bool>,
    pub no_context_files: Option<bool>,
    pub list_models: Option<ListModels>,
    pub refresh_models: Option<bool>,
    pub list_tools: Option<bool>,
    pub list_extensions: Option<bool>,
    /// `login` and every argument after it, when `login` is in command position.
    pub login_args: Option<Vec<String>>,
    pub offline: Option<bool>,
    pub verbose: Option<bool>,
    pub project_trust_override: Option<bool>,
    pub messages: Vec<String>,
    pub file_args: Vec<String>,
    /// Unknown flags in encounter order (`Map` insertion order in the source).
    pub unknown_flags: IndexMap<String, UnknownFlagValue>,
    pub diagnostics: Vec<Diagnostic>,
}

fn split_comma_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|part| pi_js_compat::string::js_trim(part).to_owned())
        .collect()
}

fn split_non_empty_list(value: &str) -> Vec<String> {
    split_comma_list(value)
        .into_iter()
        .filter(|name| !name.is_empty())
        .collect()
}

fn set_unknown_flag(unknown_flags: &mut IndexMap<String, UnknownFlagValue>, name: String, value: UnknownFlagValue) {
    unknown_flags.insert(name, value);
}

/// Arguments before `--`, which end option parsing.
pub fn option_args(args: &[String]) -> &[String] {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    &args[..end]
}

/// `parseArgs`.
pub fn parse_args(args: &[String]) -> Args {
    let mut result = Args::default();
    let mut index = 0;

    while let Some(arg) = args.get(index) {
        let arg = arg.as_str();
        let next = args.get(index + 1).map(String::as_str);
        index += 1;
        if arg == "--" {
            append_positional_tail(&args[index..], &mut result);
            break;
        }
        if arg == "login" && is_command_position(&result) {
            result.login_args = Some(args[index - 1..].to_vec());
            break;
        }
        if !parse_known_flags(args, arg, next, &mut index, &mut result) {
            parse_remaining_argument(args, arg, next, &mut index, &mut result);
        }
    }

    result
        .diagnostics
        .extend(collect_standalone_worker_diagnostics(&result));
    if result.terminal_export == Some(true) {
        result.diagnostics.extend(collect_terminal_export_diagnostics(&result));
    }
    result
}

fn is_command_position(result: &Args) -> bool {
    result.print != Some(true) && result.messages.is_empty() && result.file_args.is_empty()
}

fn parse_known_flags(args: &[String], arg: &str, next: Option<&str>, index: &mut usize, result: &mut Args) -> bool {
    parse_required_value(arg, next, index, result)
        || parse_session_flags(arg, next, index, result)
        || parse_tool_and_approval_flags(args, arg, next, index, result)
        || parse_output_and_resource_flags(arg, next, index, result)
}

fn parse_remaining_argument(args: &[String], arg: &str, next: Option<&str>, index: &mut usize, result: &mut Args) {
    match arg {
        "--list-models" => parse_list_models(next, index, result),
        "--refresh-models" => result.refresh_models = Some(true),
        "tools" if is_command_position(result) => result.list_tools = Some(true),
        "extensions" if is_command_position(result) => result.list_extensions = Some(true),
        "--verbose" => result.verbose = Some(true),
        "--approve" | "-a" => result.project_trust_override = Some(true),
        "--no-approve" | "-na" => result.project_trust_override = Some(false),
        "--offline" => result.offline = Some(true),
        _ if arg.starts_with('@') => result.file_args.push(arg.to_owned()),
        _ if arg.starts_with("--") => parse_unknown_long_flag(args, index, result, arg),
        _ if arg.starts_with('-') => result.diagnostics.push(error(format!("Unknown option: {arg}"))),
        _ => result.messages.push(arg.to_owned()),
    }
}

fn parse_list_models(next: Option<&str>, index: &mut usize, result: &mut Args) {
    let search = next.filter(|value| !value.starts_with('-') && !value.starts_with('@'));
    result.list_models = Some(match search {
        Some(value) => {
            *index += 1;
            ListModels::Search(value.to_owned())
        }
        None => ListModels::All,
    });
}

fn append_positional_tail(args: &[String], result: &mut Args) {
    for positional in args {
        if positional.starts_with('@') {
            result.file_args.push(positional.clone());
        } else {
            result.messages.push(positional.clone());
        }
    }
}

/// Stores the value that follows a flag.
type StoreFlagValue = fn(&mut Args, &str);

/// Flags that always take the next argument as their value.
const REQUIRED_VALUE_FLAGS: &[(&str, StoreFlagValue)] = &[
    ("--provider", |args, value| args.provider = Some(value.to_owned())),
    ("--model", |args, value| args.model = Some(value.to_owned())),
    ("--api-key", |args, value| args.api_key = Some(value.to_owned())),
    ("--system-prompt", |args, value| {
        args.system_prompt = Some(value.to_owned())
    }),
    ("--append-system-prompt", |args, value| {
        args.append_system_prompt.get_or_insert_default().push(value.to_owned())
    }),
    ("--subagent-of", |args, value| args.subagent_of = Some(value.to_owned())),
    ("--server-restart", |args, value| match value {
        "server" => args.server_restart = Some(ServerRestart::Server),
        "crash" => args.server_restart = Some(ServerRestart::Crash),
        _ => args
            .diagnostics
            .push(error("--server-restart requires server or crash")),
    }),
    ("--session", |args, value| args.session = Some(JsString::from(value))),
    ("--session-id", |args, value| args.session_id = Some(value.to_owned())),
    ("--fork", |args, value| args.fork = Some(value.to_owned())),
    ("--session-dir", |args, value| args.session_dir = Some(value.to_owned())),
    ("--models", |args, value| {
        args.models = Some(split_non_empty_list(value))
    }),
    ("--tools", store_tools),
    ("-t", store_tools),
    ("--exclude-tools", store_exclude_tools),
    ("-xt", store_exclude_tools),
    ("--thinking", store_thinking_level),
    ("--export", |args, value| args.export = Some(value.to_owned())),
];

fn store_tools(args: &mut Args, value: &str) {
    args.tools = Some(split_non_empty_list(value));
}

fn store_exclude_tools(args: &mut Args, value: &str) {
    args.exclude_tools = Some(split_non_empty_list(value));
}

fn parse_required_value(arg: &str, next: Option<&str>, index: &mut usize, result: &mut Args) -> bool {
    let Some((_, store)) = REQUIRED_VALUE_FLAGS.iter().find(|(flag, _)| *flag == arg) else {
        return false;
    };
    if let Some(value) = next {
        store(result, value);
        *index += 1;
    } else {
        result.diagnostics.push(error(format!("{arg} requires a value")));
    }
    true
}

fn store_thinking_level(result: &mut Args, level: &str) {
    match parse_thinking_level(level) {
        Some(thinking) => result.thinking = Some(thinking),
        None => result.diagnostics.push(warning(format!(
            "Invalid thinking level \"{level}\". Valid values: {}",
            VALID_THINKING_LEVELS
                .iter()
                .map(|valid_level| valid_level.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

fn parse_session_flags(arg: &str, next: Option<&str>, index: &mut usize, result: &mut Args) -> bool {
    match arg {
        "--help" | "-h" => result.help = Some(true),
        "--version" | "-v" => result.version = Some(true),
        "--mode" => parse_mode(next, index, result),
        "--continue" | "-c" => result.continue_session = Some(true),
        "--resume" | "-r" => result.resume = Some(true),
        "--no-session" => result.no_session = Some(true),
        "--no-supervisor" => result.no_supervisor = Some(true),
        "--tool-session" => result.tool_session = true,
        "--name" | "-n" => match next {
            Some(value) => {
                result.name = Some(value.to_owned());
                *index += 1;
            }
            None => result.diagnostics.push(error("--name requires a value")),
        },
        _ => return false,
    }
    true
}

fn parse_mode(next: Option<&str>, index: &mut usize, result: &mut Args) {
    let Some(mode) = next.filter(|value| !value.starts_with('-')) else {
        result.diagnostics.push(error("--mode requires text, json, or rpc"));
        return;
    };
    *index += 1;
    match Mode::parse(mode) {
        Some(mode) => result.mode = Some(mode),
        None => result.diagnostics.push(error(format!(
            "Invalid --mode value: {mode}. Valid values: text, json, rpc"
        ))),
    }
}

fn parse_tool_and_approval_flags(
    args: &[String],
    arg: &str,
    next: Option<&str>,
    index: &mut usize,
    result: &mut Args,
) -> bool {
    match arg {
        "--no-tools" | "-nt" => result.no_tools = Some(true),
        "--no-builtin-tools" | "-nbt" => result.no_builtin_tools = Some(true),
        "--permission-prompt-tool" => match next {
            Some(value) => {
                result.permission_prompt_tool = Some(value.to_owned());
                *index += 1;
            }
            None => result
                .diagnostics
                .push(error("--permission-prompt-tool requires a value")),
        },
        "--approval-preset" => {
            parse_approval_preset(args, index, result);
        }
        _ => return false,
    }
    true
}

fn parse_output_and_resource_flags(arg: &str, next: Option<&str>, index: &mut usize, result: &mut Args) -> bool {
    match arg {
        "--print" | "-p" => parse_print_message(next, index, result),
        "--export-terminal" => parse_export_terminal(next, index, result),
        "--export-columns" => parse_export_columns(next, index, result),
        "--no-extensions" | "-ne" => result.no_extensions = Some(true),
        "--no-skills" | "-ns" => result.no_skills = Some(true),
        "--no-prompt-templates" | "-np" => result.no_prompt_templates = Some(true),
        "--no-themes" => result.no_themes = Some(true),
        "--no-context-files" | "-nc" => result.no_context_files = Some(true),
        _ => return parse_resource_path(arg, next, index, result),
    }
    true
}

fn parse_print_message(next: Option<&str>, index: &mut usize, result: &mut Args) {
    result.print = Some(true);
    let message = next.filter(|value| {
        let is_file_arg = value.starts_with('@');
        let is_option = value.starts_with('-') && !value.starts_with("---");
        !(is_file_arg || is_option)
    });
    if let Some(message) = message {
        result.messages.push(message.to_owned());
        *index += 1;
    }
}

fn parse_export_terminal(next: Option<&str>, index: &mut usize, result: &mut Args) {
    result.terminal_export = Some(true);
    if let Some(value) = next.filter(|value| !value.is_empty() && !value.starts_with('-')) {
        result.export_terminal = Some(value.to_owned());
        *index += 1;
    } else {
        result
            .diagnostics
            .push(error("--export-terminal requires a session file or ID"));
    }
}

const EXPORT_COLUMNS_RANGE_ERROR: &str = "--export-columns must be between 1 and 10000";

fn parse_export_columns(next: Option<&str>, index: &mut usize, result: &mut Args) {
    result.terminal_export = Some(true);
    if next.is_some_and(|value| !value.starts_with("--")) {
        *index += 1;
    }
    let columns = next
        .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.trim_start_matches('0').parse::<u64>().ok())
        .filter(|columns| (1..=MAX_EXPORT_COLUMNS).contains(columns));
    if let Some(columns) = columns {
        result.export_columns = Some(columns);
    } else {
        result.diagnostics.push(error(EXPORT_COLUMNS_RANGE_ERROR));
    }
}

fn parse_resource_path(arg: &str, next: Option<&str>, index: &mut usize, result: &mut Args) -> bool {
    let paths = match arg {
        "--extension" | "-e" => &mut result.extensions,
        "--skill" => &mut result.skills,
        "--prompt-template" => &mut result.prompt_templates,
        "--theme" => &mut result.themes,
        _ => return false,
    };
    if let Some(path) = next {
        paths.get_or_insert_default().push(path.to_owned());
        *index += 1;
    } else {
        result.diagnostics.push(error(format!("{arg} requires a path")));
    }
    true
}

/// Returns whether terminal-export options were parsed, rather than consumed as another option's value.
pub fn is_terminal_export_invocation(args: &[String]) -> bool {
    parse_args(args).terminal_export == Some(true)
}

fn collect_terminal_export_diagnostics(parsed: &Args) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    if parsed.export_terminal.is_none() {
        diagnostics.push(error(
            "--export-columns requires --export-terminal <session-file-or-id>",
        ));
    }
    // A given but invalid width already reported its range error; only a missing flag is reported here.
    let invalid_width_given = parsed
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.message == EXPORT_COLUMNS_RANGE_ERROR);
    if parsed.export_columns.is_none() && !invalid_width_given {
        diagnostics.push(error("--export-terminal requires --export-columns <positive integer>"));
    }
    let mut incompatible = parsed.clone();
    incompatible.terminal_export = None;
    incompatible.export_terminal = None;
    incompatible.export_columns = None;
    incompatible.session_dir = None;
    incompatible.offline = None;
    incompatible.diagnostics.clear();
    if incompatible != Args::default() {
        diagnostics.push(error(
            "--export-terminal accepts only --export-columns, --session-dir, and --offline",
        ));
    }
    diagnostics
}

fn collect_standalone_worker_diagnostics(parsed: &Args) -> Vec<Diagnostic> {
    if parsed.no_supervisor != Some(true) {
        return Vec::new();
    }
    let mut diagnostics = Vec::new();
    if parsed.no_session != Some(true) {
        diagnostics.push(error("--no-supervisor requires --no-session"));
    }
    let incompatible: Vec<&str> = [
        (parsed.session.is_some(), "--session"),
        (parsed.session_id.is_some(), "--session-id"),
        (parsed.session_dir.is_some(), "--session-dir"),
        (parsed.fork.is_some(), "--fork"),
        (parsed.resume == Some(true), "--resume"),
        (parsed.continue_session == Some(true), "--continue"),
        (parsed.name.is_some(), "--name"),
        (parsed.export.is_some(), "--export"),
    ]
    .into_iter()
    .filter_map(|(present, flag)| present.then_some(flag))
    .collect();
    if !incompatible.is_empty() {
        diagnostics.push(error(format!(
            "--no-supervisor cannot be combined with {}",
            incompatible.join(", ")
        )));
    }
    diagnostics
}

fn parse_approval_preset(args: &[String], index: &mut usize, result: &mut Args) {
    let next = args.get(*index).map(String::as_str);
    if let Some(value) = next.filter(|value| !value.starts_with('-')) {
        if is_approval_preset_name(&value.into()) {
            result.approval_preset = ApprovalPresetName::parse(value);
        } else {
            result
                .diagnostics
                .push(error(format!("Invalid --approval-preset value: {value}")));
        }
        *index += 1;
    } else {
        result.diagnostics.push(error("--approval-preset requires a value"));
    }
}

fn parse_unknown_long_flag(args: &[String], index: &mut usize, result: &mut Args, arg: &str) {
    if let Some(equals) = arg.find('=') {
        set_unknown_flag(
            &mut result.unknown_flags,
            arg[2..equals].to_owned(),
            UnknownFlagValue::String(arg[equals + 1..].to_owned()),
        );
        return;
    }

    let flag_name = arg[2..].to_owned();
    match args
        .get(*index)
        .filter(|value| !value.starts_with('-') && !value.starts_with('@'))
    {
        Some(value) => {
            set_unknown_flag(
                &mut result.unknown_flags,
                flag_name,
                UnknownFlagValue::String(value.clone()),
            );
            *index += 1;
        }
        None => set_unknown_flag(&mut result.unknown_flags, flag_name, UnknownFlagValue::Boolean(true)),
    }
}

/// `ExtensionFlag` as consumed by `printHelp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionFlag {
    pub name: String,
    pub description: Option<String>,
    pub kind: ExtensionFlagType,
    pub default: Option<ExtensionFlagDefault>,
    pub extension_path: JsString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionFlagType {
    Boolean,
    String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionFlagDefault {
    Boolean(bool),
    String(String),
}

pub fn pad_end_utf16(value: &str, width: usize) -> String {
    let length = pi_js_compat::string::utf16_len(value);
    let mut padded = value.to_owned();
    for _ in length..width {
        padded.push(' ');
    }
    padded
}

#[cfg(test)]
mod tests {
    use super::parse_args;

    #[test]
    fn appends_end_of_options_tail_to_existing_positionals() {
        let args = ["first", "@before", "--", "@after", "--help", "--", "last"].map(str::to_owned);
        let parsed = parse_args(&args);
        assert_eq!(parsed.messages, ["first", "--help", "--", "last"]);
        assert_eq!(parsed.file_args, ["@before", "@after"]);
        assert_eq!(parsed.help, None);
        assert!(parsed.diagnostics.is_empty());

        let parsed = parse_args(&["--".to_owned()]);
        assert!(parsed.messages.is_empty());
        assert!(parsed.file_args.is_empty());
        assert!(parsed.diagnostics.is_empty());
    }
}
