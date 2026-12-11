//! `printHelp` text rendering.

use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

use super::{ExtensionFlag, ExtensionFlagType, pad_end_utf16};
use crate::config;
use crate::utils::chalk::Chalk;

/// Width of the flag column in the extension flag list.
const EXTENSION_FLAG_COLUMN_WIDTH: usize = 30;
/// Width of the variable-name column for the configurable directory variables.
const ENV_NAME_COLUMN_WIDTH: usize = 32;

fn extension_flags_text(extension_flags: &[ExtensionFlag], chalk: &Chalk) -> JsString {
    if extension_flags.is_empty() {
        return JsString::default();
    }

    let rows = extension_flags.iter().map(|flag| {
        let value = match flag.kind {
            ExtensionFlagType::String => " <value>",
            ExtensionFlagType::Boolean => "",
        };
        let description = if let Some(description) = &flag.description {
            JsString::from(description.as_str())
        } else {
            js_format!("Registered by {}", flag.extension_path)
        };
        let flag_column = pad_end_utf16(&format!("  --{}{value}", flag.name), EXTENSION_FLAG_COLUMN_WIDTH);
        JsString::from(flag_column) + description
    });
    js_format!(
        "\n{}\n{}\n",
        chalk.bold("Extension CLI Flags:"),
        JsString::join(rows, "\n")
    )
}

/// `printHelp` output including the trailing newline from `console.log`. This is the stdout
/// boundary: each native piece is encoded separately, which equals encoding the whole text
/// because every piece is adjacent only to ASCII.
pub fn print_help(extension_flags: &[ExtensionFlag]) -> String {
    let chalk = Chalk::stdout();
    let mut output = render_help(extension_flags, &chalk);
    output.push('\n');
    output
}

pub(super) fn render_help(extension_flags: &[ExtensionFlag], chalk: &Chalk) -> String {
    let metadata = config::package_config();
    let app_name = encode_node_utf8(&metadata.app_name);
    let config_dir_name = encode_node_utf8(&metadata.config_dir_name);
    let prefix = metadata.app_name.to_uppercase();
    let env_name = |suffix: &str| encode_node_utf8(&js_format!("{}{}", prefix, suffix).pad_end(ENV_NAME_COLUMN_WIDTH));
    let env_agent_dir = env_name(config::ENV_AGENT_DIR_SUFFIX);
    let env_session_dir = env_name(config::ENV_SESSION_DIR_SUFFIX);
    let extension_flags_text = encode_node_utf8(&extension_flags_text(extension_flags, chalk));
    let bold = |text: &str| encode_node_utf8(&chalk.bold(text));
    fill_placeholders(
        HELP_TEMPLATE,
        &[
            ("title", &bold(&app_name)),
            ("app", &app_name),
            ("usage", &bold("Usage:")),
            ("commands", &bold("Commands:")),
            ("options", &bold("Options:")),
            ("examples", &bold("Examples:")),
            ("environment", &bold("Environment Variables:")),
            ("tools", &bold("Built-in Tool Names:")),
            ("config_dir_name", &config_dir_name),
            ("env_agent_dir", &env_agent_dir),
            ("env_session_dir", &env_session_dir),
            ("extension_flags_text", &extension_flags_text),
        ],
    )
}

/// Replaces each `{name}` in `template` with its value in one pass; inserted values are not rescanned.
/// The template contains no braces other than placeholders.
fn fill_placeholders(template: &str, values: &[(&str, &str)]) -> String {
    let mut output = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        output.push_str(&rest[..open]);
        let close = open + rest[open..].find('}').expect("help placeholder is closed");
        let name = &rest[open + 1..close];
        let (_, value) = values
            .iter()
            .find(|(key, _)| *key == name)
            .expect("help placeholder has a value");
        output.push_str(value);
        rest = &rest[close + 1..];
    }
    output.push_str(rest);
    output
}

/// Help text; `{name}` placeholders are filled by [`render_help`].
const HELP_TEMPLATE: &str = "{title} - AI coding assistant with file, command, and structural code tools

{usage}
  {app} [options] [@files...] [messages...]

{commands}
  {app} install <source> [-l]     Install extension source and add to settings
  {app} remove <source> [-l]      Remove extension source from settings
  {app} uninstall <source> [-l]   Alias for remove
  {app} update [source|self|pi]   Update pi (use --all for pi and extensions)
  {app} list                      List installed extensions from settings
  {app} login <provider>          Log in to an OAuth provider (use --browser-cli to open auth URLs)
  {app} debug attach <session-id> Attach to an enabled live-process debug REPL
  {app} sessions archive           Archive sessions older than five days
  {app} sessions truncate-tool-output  Truncate oversized persisted tool results
  {app} questions                 Answer, revise, and ask stored questions (Supervisor host)
  {app} control questions ...     Same operations without a terminal UI
  {app} tools                     List tools available to the current session
  {app} extensions                List extensions loaded for the current session
  {app} config                    Open TUI to enable/disable package resources
  {app} <command> --help          Show help for install/remove/uninstall/update/list
  Other commands must come first: after an option, `sessions archive` is a message.
  tools, extensions and login also work after options.

{options}
  --provider <name>              Provider to search for --model (requires --model)
  --model <pattern>              Model pattern or ID (supports \"provider/id\" and optional \":<thinking>\")
  --api-key <key>                API key (defaults to env vars)
  --system-prompt <text>         System prompt (default: coding assistant prompt)
  --append-system-prompt <text>  Append text or file contents to the system prompt (can be used multiple times)
  --mode <mode>                  Output mode: text (default), json, or rpc
  --print, -p                    Non-interactive mode: process prompt and exit
  --continue, -c                 Continue previous session
  --resume, -r                   Select a session to resume
  --session <path|id>            Use specific session file or partial UUID
  --session-id <id>              Use exact project session ID, creating it if missing
  --fork <path|id>               Fork specific session file or partial UUID into a new session
  --session-dir <dir>            Directory for session storage and lookup
  --worktree, -w <name>          Create or reuse a sibling git worktree before startup
  --no-session                   Don't save session (ephemeral)
  --no-supervisor                Standalone worker; requires --no-session; no orchestration or Supervisor
  --name, -n <name>              Set session display name
  --subagent-of <ref>            Start the new session as a sub-agent of <ref>, hidden from -r (used by pi server)
  --tool-session                 Remote tool worker; ignores mailbox and channel wakes (used by pi server)
  --models <patterns>            Comma-separated model patterns for Ctrl+P cycling
                                 Supports globs (anthropic/*, *sonnet*) and fuzzy matching
  --no-tools, -nt                Disable all tools except end_turn by default (built-in and extension)
  --no-builtin-tools, -nbt       Disable built-in tools by default but keep extension/custom tools enabled
  --tools, -t <tools>            Comma-separated allowlist of tool names to enable
                                 Applies to built-in, extension, and custom tools; unknown names are an error
  --exclude-tools, -xt <tools>   Comma-separated denylist of tool names to disable
                                 Applies to built-in, extension, and custom tools; unknown names are an error
  --permission-prompt-tool <mcp__server__tool>
                                 Delegate tool approval decisions to an MCP tool
  --approval-preset <name>       Approval preset for this run only: ask-me, llm-approved-deny,
                                 llm-approved-ask, never-ask-deny, auto-approve
  --thinking <level>             Set thinking level: off, minimal, low, medium, high, xhigh, max, ultra
  --extension, -e <path>         Load an extension file (can be used multiple times)
  --no-extensions, -ne           Disable extension discovery (explicit -e paths still work)
  --skill <path>                 Load a skill file or directory (can be used multiple times)
  --no-skills, -ns               Disable skills discovery (explicit --skill paths still work)
  --prompt-template <path>       Load a prompt template file or directory (can be used multiple times)
  --no-prompt-templates, -np     Disable prompt template discovery (explicit --prompt-template paths still work)
  --theme <path>                 Load a theme file or directory (can be used multiple times)
  --no-themes                    Disable theme discovery and loading
  --no-context-files, -nc        Disable AGENTS.md, AGENTS.local.md, CLAUDE.md, and CLAUDE.local.md discovery/loading
  --export <file>                Export session file to HTML and exit
  --export-terminal <file|id>    Read-only ANSI history to stdout (exit 4: session ID not found)
  --export-columns <columns>     Width from 1 to 10000, required with --export-terminal
  --list-models [search]         List available models (with optional fuzzy search)
  --refresh-models               Refresh the cached OpenRouter model catalog and exit
  --verbose                      Force verbose startup (overrides quietStartup setting)
  --approve, -a                  Trust project {config_dir_name} resources and skills for this run
  --no-approve, -na              Skip project {config_dir_name} resources and skills (not AGENTS.md)
  --offline                      Disable startup network operations (same as PI_OFFLINE=1)
  --help, -h                     Show this help
  --version, -v                  Show version number

Extensions can register additional flags (e.g., --plan from plan-mode extension).{extension_flags_text}

{examples}
  # Interactive mode
  {app}

  # Interactive mode with initial prompt
  {app} \"List all .ts files in src/\"

  # Include files in initial message
  {app} @prompt.md @image.png \"What color is the sky?\"

  # Non-interactive mode (process and exit)
  {app} -p \"List all .ts files in src/\"

  # Multiple messages (interactive)
  {app} \"Read package.json\" \"What dependencies do we have?\"

  # Continue previous session
  {app} --continue \"What did we discuss?\"

  # Start a named session
  {app} --name \"Refactor auth module\"

  # Use different model
  {app} --provider openai --model gpt-4o-mini \"Help me refactor this code\"

  # Use model with provider prefix (no --provider needed)
  {app} --model openai/gpt-4o \"Help me refactor this code\"

  # Use model with thinking level shorthand
  {app} --model sonnet:high \"Solve this complex problem\"

  # Limit model cycling to specific models
  {app} --models claude-sonnet,claude-haiku,gpt-4o

  # Limit to a specific provider with glob pattern
  {app} --models \"openai/*\"

  # Cycle models with fixed thinking levels
  {app} --models sonnet:high,haiku:low

  # Start with a specific thinking level
  {app} --thinking high \"Solve this complex problem\"

  # Read-only mode (no file modifications possible)
  {app} --tools read,grep,find,ls -p \"Review the code in src/\"

  # Disable one tool while keeping the rest available
  {app} --exclude-tools ask_questions

  # Export a session file to HTML
  {app} --export ~/.config/{app}/agent/sessions/--path--/session.jsonl
  {app} --export session.jsonl output.html

{environment}
  ANTHROPIC_API_KEY                - Anthropic Claude API key
  ANTHROPIC_OAUTH_TOKEN            - Anthropic OAuth token (alternative to API key)
  ANT_LING_API_KEY                 - Ant Ling API key
  OPENAI_API_KEY                   - OpenAI GPT API key
  DEEPSEEK_API_KEY                 - DeepSeek API key
  NVIDIA_API_KEY                   - NVIDIA NIM API key
  GEMINI_API_KEY                   - Google Gemini API key
  GROQ_API_KEY                     - Groq API key
  CEREBRAS_API_KEY                 - Cerebras API key
  XAI_API_KEY                      - xAI Grok API key
  FIREWORKS_API_KEY                - Fireworks API key
  TOGETHER_API_KEY                 - Together AI API key
  OPENROUTER_API_KEY               - OpenRouter API key
  AI_GATEWAY_API_KEY               - Vercel AI Gateway API key
  ZAI_API_KEY                      - ZAI Coding Plan API key (Global)
  ZAI_CODING_CN_API_KEY            - ZAI Coding Plan API key (China)
  MINIMAX_API_KEY                  - MiniMax API key
  MOONSHOT_API_KEY                 - Moonshot AI API key
  OPENCODE_API_KEY                 - OpenCode Zen/OpenCode Go API key
  KIMI_API_KEY                     - Kimi For Coding API key
  CLOUDFLARE_API_KEY               - Cloudflare API token (Workers AI and AI Gateway)
  CLOUDFLARE_ACCOUNT_ID            - Cloudflare account id (required for both)
  CLOUDFLARE_GATEWAY_ID            - Cloudflare AI Gateway slug (required for AI Gateway)
  XIAOMI_API_KEY                   - Xiaomi MiMo API key (api.xiaomimimo.com billing)
  XIAOMI_TOKEN_PLAN_CN_API_KEY     - Xiaomi MiMo Token Plan API key (China region)
  XIAOMI_TOKEN_PLAN_AMS_API_KEY    - Xiaomi MiMo Token Plan API key (Amsterdam region)
  XIAOMI_TOKEN_PLAN_SGP_API_KEY    - Xiaomi MiMo Token Plan API key (Singapore region)
  {env_agent_dir} - Config directory (default: $XDG_CONFIG_HOME/{app}/agent, else ~/.config/{app}/agent)
  {env_session_dir} - Session storage directory (overridden by --session-dir)
  PI_PACKAGE_DIR                   - Override package directory (for Nix/Guix store paths)
  PI_OFFLINE                       - Disable startup network operations when set to 1/true/yes
  PI_TELEMETRY                     - Override install telemetry when set to 1/true/yes or 0/false/no
  PI_SHARE_VIEWER_URL              - Base URL for /share command (default: https://pi.dev/session/)

{tools}
  read   - Read file contents
  bash   - Execute bash commands
  edit   - Edit files with find/replace
  write  - Write files (creates/overwrites)
  grep   - Search file contents (read-only, on by default)
  find   - Find files by glob pattern (read-only, on by default)
  ls     - List directory contents (read-only, on by default)
";
