//! System prompt construction (`core/system-prompt.ts`).

use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use std::collections::HashMap;

use crate::core::skills::{Skill, format_skills_for_prompt};
use crate::core::tool_detach_registry::DEFAULT_AUTO_DETACH_AFTER_MS;
use crate::core::tools::DEFAULT_ACTIVE_TOOL_NAMES;

const MILLISECONDS_PER_MINUTE: u64 = 60_000;

pub const MAIN_SESSION_EXPLORE_PREFERENCE: &str =
    "For read-only codebase research or exploration, prefer spawn_agent with agentType \"explore\".";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContextFile {
    pub path: JsString,
    pub content: JsString,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BuildSystemPromptOptions {
    /// Custom system prompt (replaces default).
    pub custom_prompt: Option<JsString>,
    /// Tools to include in prompt. Default: `DEFAULT_ACTIVE_TOOL_NAMES`.
    pub selected_tools: Option<Vec<String>>,
    /// Optional one-line tool snippets keyed by tool name.
    pub tool_snippets: Option<HashMap<String, JsString>>,
    /// Additional guideline bullets appended to the default system prompt guidelines.
    pub prompt_guidelines: Option<Vec<JsString>>,
    /// Text to append to system prompt.
    pub append_system_prompt: Option<JsString>,
    /// Working directory.
    pub cwd: JsString,
    /// Pre-loaded context files.
    pub context_files: Option<Vec<ContextFile>>,
    /// Pre-loaded user rules.
    pub rules_content: Option<JsString>,
    /// Pre-loaded skills.
    pub skills: Option<Vec<Skill>>,
    /// Omit main-session delegation guidance for child runtimes.
    pub child_agent: bool,
    /// `Current date` line value (`YYYY-MM-DD`). Default: today in the local time zone.
    pub date: Option<JsString>,
}

fn append_user_rules_section(prompt: &JsString, rules_content: Option<&JsString>) -> JsString {
    let Some(rules_content) = rules_content.filter(|content| !content.is_empty()) else {
        return prompt.to_owned();
    };

    let separator = if prompt.ends_with('\n') { "\n" } else { "\n\n" };
    js_format!("{}{}<user_rules>\n{}\n</user_rules>", prompt, separator, rules_content)
}

fn append_date_and_cwd(prompt: &JsString, date: &JsString, cwd: &JsString) -> JsString {
    js_format!("{}\nCurrent date: {}\nCurrent working directory: {}", prompt, date, cwd)
}

/// The Pyrun bridge refuses a method while its tool is not active, so only usable methods are named.
const PYRUN_AGENT_METHODS: [(&str, &str); 8] = [
    ("spawn_agent", "pi.agents.spawn(...)"),
    ("list_agents", "pi.agents.list(...)"),
    ("wait_agent", "pi.agents.wait()"),
    ("agent_viewer", "pi.agents.current()"),
    (
        "agent_viewer",
        "pi.agents.select(agent_id) (non-interactive modes only; the user owns the TUI view)",
    ),
    ("pyrun_eval", "pi.messages.last()"),
    ("pyrun_eval", "pi.messages.enqueue(...)"),
    ("send_agent_message", "pi.messages.send(...)"),
];

fn build_pyrun_agent_guidelines(tools: &[&str]) -> Vec<JsString> {
    if !tools.contains(&"spawn_agent") || !tools.contains(&"pyrun_eval") {
        return Vec::new();
    }
    let mut methods: Vec<&str> = PYRUN_AGENT_METHODS
        .iter()
        .filter(|(tool, _)| tools.contains(tool))
        .map(|(_, method)| *method)
        .collect();
    let last = methods.pop().expect("the message methods are always listed");
    let wait_note = if tools.contains(&"wait_agent") {
        "; pi.agents.wait() waits for any active agent and returns no agent output"
    } else {
        ""
    };
    vec![js_format!(
        "Use {}, and {} for the supported Pi runtime bridge{}.",
        methods.join(", "),
        last,
        wait_note
    )]
}

fn append_context_files(prompt: &mut JsString, context_files: &[ContextFile]) {
    if context_files.is_empty() {
        return;
    }
    prompt.push_str("\n\n<project_context>\n\n");
    prompt.push_str("Project-specific instructions and guidelines:\n\n");
    prompt.push_str(format_project_instructions(context_files));
    prompt.push_str("</project_context>\n");
}

/// One `<project_instructions>` block per context file, each followed by a blank line.
pub fn format_project_instructions(context_files: &[ContextFile]) -> JsString {
    let blocks = context_files.iter().map(|file| {
        js_format!(
            "<project_instructions path=\"{}\">\n{}\n</project_instructions>\n\n",
            file.path,
            file.content
        )
    });
    JsString::join(blocks, "")
}

fn build_tool_guidelines(tools: &[&str], options: &BuildSystemPromptOptions) -> JsString {
    let mut candidates = delegation_guidelines(tools, options);
    candidates.extend(command_tool_guidelines(tools));
    candidates.extend(
        build_pyrun_agent_guidelines(tools)
            .iter()
            .chain(options.prompt_guidelines.as_deref().unwrap_or(&[]))
            .map(|guideline| guideline.trim())
            .filter(|guideline| !guideline.is_empty())
            .filter(|guideline| !options.child_agent || guideline != MAIN_SESSION_EXPLORE_PREFERENCE),
    );
    candidates.push("Be concise in your responses".into());
    candidates.push("Show file paths clearly when working with files".into());

    // First occurrence wins, keeping declaration order.
    let guidelines: indexmap::IndexSet<JsString> = candidates.into_iter().collect();
    JsString::join(guidelines.iter().map(|guideline| js_format!("- {}", guideline)), "\n")
}

fn delegation_guidelines(tools: &[&str], options: &BuildSystemPromptOptions) -> Vec<JsString> {
    if options.child_agent || !tools.contains(&"spawn_agent") {
        return Vec::new();
    }
    vec![
        "For codebase research, exploration, or file-reading investigation, you must use spawn_agent with agentType \"explore\" before direct file search, unless the user explicitly asks you not to delegate.".into(),
        "For scoped code changes, use spawn_agent with agentType \"implement\" unless the change is trivial or the user explicitly asks you not to delegate.".into(),
        "For a larger assignment, use spawn_agent with agentType \"foreman\". State the goal, scope, completion criteria, and verification in the prompt. Review its report and use close_agent to finish the assignment.".into(),
        "Before claiming work is fixed, tested, passing, or complete, you must use spawn_agent with agentType \"verifier\", unless the user explicitly asks you not to delegate. State each claim and tell the verifier to try to disprove it: other callers, inputs and paths that the change missed. Do not ask it to repeat tests that already passed.".into(),
        "For code changes that affect user-facing behavior, public APIs, CLI output, configuration, specs, or changelog-worthy behavior, use spawn_agent with agentType \"documentation-update\" to audit and update relevant docs, specs, or changelogs before final completion.".into(),
        "Documentation updates do not replace verification; still use a verifier before claiming work is fixed, tested, passing, or complete.".into(),
        "For final code review or second opinions on non-trivial changes, use spawn_agent with agentType \"reviewer\".".into(),
    ]
}

fn command_tool_guidelines(tools: &[&str]) -> Vec<JsString> {
    let mut guidelines = Vec::new();
    let has_bash = tools.contains(&"bash");
    let has_backgroundable_command_tool = has_bash || tools.contains(&"pyrun_eval");
    let has_file_tools = tools.contains(&"grep") || tools.contains(&"find") || tools.contains(&"ls");

    if has_backgroundable_command_tool && tools.contains(&"wait_agent") {
        let auto_background_after_minutes = DEFAULT_AUTO_DETACH_AFTER_MS / MILLISECONDS_PER_MINUTE;
        guidelines.push(js_format!(
            "Bash and Pyrun can move to the background after {} minutes by default, or earlier for mail, steering or restart. A job ID is not a result. Use wait_agent for completion notices. Check the result or log before retrying.",
            auto_background_after_minutes
        ));
    }

    if has_bash && !has_file_tools {
        guidelines.push("Use bash for file operations like ls, rg, find".into());
    }

    if tools.len() > 1 {
        guidelines.push("Before making tool calls, identify all calls whose inputs are already known and independent. Emit those calls together in the same assistant response; do not serialize independent exploration calls. Only wait when a later call requires an earlier result.".into());
    }

    guidelines
}

/// Builds the prompt using the current local date.
pub fn build_system_prompt(options: &BuildSystemPromptOptions) -> Result<JsString, crate::config::ConfigError> {
    build_system_prompt_with_clock(options, pi_js_compat::date::js_now_millis)
}

/// `YYYY-MM-DD` in the local time zone.
pub fn local_date_string(now_millis: f64) -> String {
    let millis =
        pi_js_compat::date::time_clip_millis(now_millis).expect("system clock must be a valid JavaScript date");
    let fields = pi_js_compat::date::local_date_fields(millis).expect("local system date must be representable");
    format!("{}-{:02}-{:02}", fields.year, fields.month + 1, fields.day)
}

/// `- name: snippet` for each selected tool with a non-empty prompt snippet, or `(none)`.
fn format_tools_list(tools: &[&str], tool_snippets: Option<&HashMap<String, JsString>>) -> JsString {
    let snippet_of = |name: &str| {
        tool_snippets
            .and_then(|snippets| snippets.get(name))
            .filter(|snippet| !snippet.is_empty())
    };
    let lines: Vec<JsString> = tools
        .iter()
        .filter_map(|name| snippet_of(name).map(|snippet| js_format!("- {}: {}", name, snippet)))
        .collect();
    if lines.is_empty() {
        JsString::from("(none)")
    } else {
        JsString::join(lines, "\n")
    }
}

/// Tool list and guidelines of the default prompt.
fn default_prompt_body(tools_list: &JsString, guidelines: &JsString) -> JsString {
    js_format!(
        "You are an expert coding assistant operating inside pi, a coding agent harness. You help users by reading files, executing commands, editing code, and writing new files.

Available tools:
{}

In addition to the tools above, you may have access to other custom tools depending on the project.

Guidelines:
{}", tools_list, guidelines
    )
}

/// Rust-only clock injection for deterministic module/consumer proofs; production uses the wrapper above.
pub fn build_system_prompt_with_clock(
    options: &BuildSystemPromptOptions,
    now: impl FnOnce() -> f64,
) -> Result<JsString, crate::config::ConfigError> {
    let date = options.date.clone().unwrap_or_else(|| local_date_string(now()).into());
    let prompt_cwd = options.cwd.replace('\\', "/");
    let append_section = options
        .append_system_prompt
        .as_ref()
        .filter(|text| !text.is_empty())
        .map_or_else(JsString::default, |text| js_format!("\n\n{}", text));

    let context_files = options.context_files.as_deref().unwrap_or(&[]);
    let skills = options.skills.as_deref().unwrap_or(&[]);

    if let Some(custom_prompt) = options.custom_prompt.as_ref().filter(|prompt| !prompt.is_empty()) {
        let prompt = build_custom_system_prompt(custom_prompt, &append_section, options);
        return Ok(append_date_and_cwd(&prompt, &date, &prompt_cwd));
    }

    let tools: Vec<&str> = match &options.selected_tools {
        Some(tools) => tools.iter().map(String::as_str).collect(),
        None => DEFAULT_ACTIVE_TOOL_NAMES.iter().map(|name| name.as_str()).collect(),
    };
    let tools_list = format_tools_list(&tools, options.tool_snippets.as_ref());

    let guidelines = build_tool_guidelines(&tools, options);

    let mut prompt = default_prompt_body(&tools_list, &guidelines);

    prompt.push_str(&append_section);
    append_context_files(&mut prompt, context_files);
    prompt = append_user_rules_section(&prompt, options.rules_content.as_ref());

    if tools.contains(&"read") && !skills.is_empty() {
        prompt.push_str(format_skills_for_prompt(skills));
    }

    Ok(append_date_and_cwd(&prompt, &date, &prompt_cwd))
}

fn build_custom_system_prompt(
    custom_prompt: &JsString,
    append_section: &JsString,
    options: &BuildSystemPromptOptions,
) -> JsString {
    let context_files = options.context_files.as_deref().unwrap_or(&[]);
    let skills = options.skills.as_deref().unwrap_or(&[]);
    let mut prompt = custom_prompt.clone();
    prompt.push_str(append_section);
    append_context_files(&mut prompt, context_files);
    prompt = append_user_rules_section(&prompt, options.rules_content.as_ref());

    let custom_prompt_has_read = options
        .selected_tools
        .as_ref()
        .is_none_or(|tools| tools.iter().any(|tool| tool == "read"));
    if custom_prompt_has_read && !skills.is_empty() {
        prompt.push_str(format_skills_for_prompt(skills));
    }

    prompt
}
