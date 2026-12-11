use super::*;

#[test]
fn parses_approval_presets_and_policies() {
    assert_eq!(
        parse(&["--approval-preset", "llm-approved-deny"]).approval_preset,
        Some(ApprovalPresetName::LlmApprovedDeny)
    );
    assert_eq!(
        parse(&["--approval-preset", "llm-approved-ask"]).approval_preset,
        Some(ApprovalPresetName::LlmApprovedAsk)
    );
    assert_eq!(
        parse(&["--approval-preset", "never-ask-deny"]).approval_preset,
        Some(ApprovalPresetName::NeverAskDeny)
    );
    assert_eq!(
        parse(&["--approval-preset", "auto-approve"]).approval_preset,
        Some(ApprovalPresetName::AutoApprove)
    );
    assert!(
        !parse(&["--approval-preset", "auto-approve"])
            .unknown_flags
            .contains_key("approval-preset")
    );

    // The duplicate aliases were removed (user decision 2026-12-08); they are unknown flags now.
    for removed in [
        &["--approval-policy", "never"][..],
        &["--dangerously-bypass-approvals"][..],
    ] {
        let parsed = parse(removed);
        assert_eq!(parsed.approval_preset, None);
        assert!(parsed.unknown_flags.contains_key(&removed[0][2..]), "{removed:?}");
    }

    assert_eq!(
        parse(&["--approval-preset", "bogus"]).diagnostics,
        vec![pi_coding_agent::cli::args::Diagnostic {
            kind: DiagnosticType::Error,
            message: "Invalid --approval-preset value: bogus".to_owned(),
        }]
    );
    assert_eq!(
        parse(&["--approval-preset"]).diagnostics,
        vec![pi_coding_agent::cli::args::Diagnostic {
            kind: DiagnosticType::Error,
            message: "--approval-preset requires a value".to_owned(),
        }]
    );
    assert_eq!(
        parse(&["--approval-preset", "--print"]).diagnostics,
        vec![pi_coding_agent::cli::args::Diagnostic {
            kind: DiagnosticType::Error,
            message: "--approval-preset requires a value".to_owned(),
        }]
    );
}

#[test]
fn removed_tui_mode_uses_unknown_flag_contract() {
    let parsed = parse(&["--tui-mode", "fullscreen"]);
    assert_eq!(
        parsed.unknown_flags.get("tui-mode"),
        Some(&UnknownFlagValue::String("fullscreen".to_owned()))
    );
    assert!(parsed.diagnostics.is_empty());
}

#[test]
fn subagent_parent_flag_is_a_known_session_option() {
    let parsed = parse(&["--subagent-of", "pi-host://hub-id/parent-session/agent"]);
    assert_eq!(
        parsed.subagent_of.as_deref(),
        Some("pi-host://hub-id/parent-session/agent")
    );
    assert!(!parsed.unknown_flags.contains_key("subagent-of"));
    assert!(parsed.diagnostics.is_empty());
    assert!(pi_coding_agent::cli::args::print_help(&[]).contains(
        "--subagent-of <ref>            Start the new session as a sub-agent of <ref>, hidden from -r (used by pi server)"
    ));
}

#[test]
fn parses_tool_flags() {
    assert_eq!(parse(&["--no-tools"]).no_tools, Some(true));
    assert_eq!(parse(&["-nt"]).no_tools, Some(true));
    assert_eq!(parse(&["--no-builtin-tools"]).no_builtin_tools, Some(true));
    assert_eq!(parse(&["-nbt"]).no_builtin_tools, Some(true));
    assert_eq!(
        parse(&["--tools", "read,bash"]).tools,
        Some(messages(&["read", "bash"]))
    );
    assert_eq!(parse(&["-t", "read,bash"]).tools, Some(messages(&["read", "bash"])));
    assert_eq!(
        parse(&["--exclude-tools", "read,bash"]).exclude_tools,
        Some(messages(&["read", "bash"]))
    );
    assert_eq!(
        parse(&["-xt", "read,bash"]).exclude_tools,
        Some(messages(&["read", "bash"]))
    );
    assert_eq!(
        parse(&["--tools", " read , ,bash "]).tools,
        Some(messages(&["read", "bash"]))
    );
    let permission = parse(&["--permission-prompt-tool", "mcp__approval__prompt"]);
    assert_eq!(
        permission.permission_prompt_tool.as_deref(),
        Some("mcp__approval__prompt")
    );
    assert!(permission.messages.is_empty());
    assert!(permission.unknown_flags.is_empty());
    assert_eq!(
        parse(&["--permission-prompt-tool"]).diagnostics,
        vec![pi_coding_agent::cli::args::Diagnostic {
            kind: DiagnosticType::Error,
            message: "--permission-prompt-tool requires a value".to_owned(),
        }]
    );
    let combined = parse(&["--no-tools", "--tools", "read,bash"]);
    assert_eq!(combined.no_tools, Some(true));
    assert_eq!(combined.tools, Some(messages(&["read", "bash"])));
    let combined = parse(&["--no-builtin-tools", "--tools", "read,bash"]);
    assert_eq!(combined.no_builtin_tools, Some(true));
    assert_eq!(combined.tools, Some(messages(&["read", "bash"])));
}

#[test]
fn end_of_options_preserves_positional_tokens_and_file_prefixes() {
    let parsed = parse(&["--help", "--", "--version", "tools", "@README.md", "-x"]);
    assert_eq!(parsed.help, Some(true));
    assert_eq!(parsed.version, None);
    assert_eq!(parsed.list_tools, None);
    assert_eq!(parsed.messages, messages(&["--version", "tools", "-x"]));
    assert_eq!(parsed.file_args, messages(&["@README.md"]));

    let args = vec!["--no-supervisor".to_owned(), "--".to_owned(), "--architect".to_owned()];
    assert_eq!(option_args(&args), &["--no-supervisor"]);
    assert_eq!(option_args(&["--architect".to_owned()]), &["--architect"]);
}

#[test]
fn terminal_export_intent_comes_from_parsed_options() {
    let invoked = parse(&["--export-columns", "80"]);
    assert_eq!(invoked.terminal_export, Some(true));
    assert!(is_terminal_export_invocation(&[
        "--export-columns".to_owned(),
        "80".to_owned()
    ]));

    let consumed = parse(&["--provider", "--export-terminal"]);
    assert_eq!(consumed.provider.as_deref(), Some("--export-terminal"));
    assert_eq!(consumed.terminal_export, None);
    assert!(!is_terminal_export_invocation(&[
        "--provider".to_owned(),
        "--export-terminal".to_owned()
    ]));

    let equals = parse(&["--export-terminal=abc"]);
    assert_eq!(equals.terminal_export, None);
    assert!(!is_terminal_export_invocation(&["--export-terminal=abc".to_owned()]));
}

#[test]
fn mode_errors_leave_dash_prefixed_values_for_normal_parsing() {
    let parsed = parse(&["--mode", "--help"]);
    assert_eq!(parsed.mode, None);
    assert_eq!(parsed.help, Some(true));
    assert_eq!(
        parsed.diagnostics,
        vec![pi_coding_agent::cli::args::Diagnostic {
            kind: DiagnosticType::Error,
            message: "--mode requires text, json, or rpc".to_owned(),
        }]
    );

    let repeated = parse(&["--mode", "json", "--mode", "invalid"]);
    assert_eq!(repeated.mode, Some(Mode::Json));
    assert_eq!(repeated.diagnostics.len(), 1);
    assert_eq!(
        repeated.diagnostics[0].message,
        "Invalid --mode value: invalid. Valid values: text, json, rpc"
    );
}

#[test]
fn parses_messages_files_and_unknown_flags() {
    assert_eq!(parse(&["hello", "world"]).messages, messages(&["hello", "world"]));
    assert_eq!(
        parse(&["@README.md", "@src/main.ts"]).file_args,
        messages(&["@README.md", "@src/main.ts"])
    );
    let mixed = parse(&["@file.txt", "explain this", "@image.png"]);
    assert_eq!(mixed.file_args, messages(&["@file.txt", "@image.png"]));
    assert_eq!(mixed.messages, messages(&["explain this"]));

    let unknown = parse(&["--unknown-flag", "message"]);
    assert!(unknown.messages.is_empty());
    assert_eq!(
        unknown.unknown_flags.get("unknown-flag"),
        Some(&UnknownFlagValue::String("message".to_owned()))
    );

    let boolean = parse(&["--unknown-flag"]);
    assert_eq!(
        boolean.unknown_flags.get("unknown-flag"),
        Some(&UnknownFlagValue::Boolean(true))
    );

    let equals = parse(&["--unknown-flag=value"]);
    assert_eq!(
        equals.unknown_flags.get("unknown-flag"),
        Some(&UnknownFlagValue::String("value".to_owned()))
    );

    let at_value = parse(&["--unknown-flag", "@file"]);
    assert_eq!(
        at_value.unknown_flags.get("unknown-flag"),
        Some(&UnknownFlagValue::Boolean(true))
    );
    assert_eq!(at_value.file_args, messages(&["@file"]));

    assert_eq!(
        parse(&["-z"]).diagnostics,
        vec![pi_coding_agent::cli::args::Diagnostic {
            kind: DiagnosticType::Error,
            message: "Unknown option: -z".to_owned(),
        }]
    );
}

#[test]
fn parses_list_models_with_optional_search() {
    assert_eq!(parse(&["--list-models"]).list_models, Some(ListModels::All));
    assert_eq!(
        parse(&["--list-models", "sonnet"]).list_models,
        Some(ListModels::Search("sonnet".to_owned()))
    );
    assert_eq!(parse(&["--list-models", "--print"]).list_models, Some(ListModels::All));
    assert_eq!(parse(&["--list-models", "@file"]).list_models, Some(ListModels::All));
}

#[test]
fn parses_complex_combinations() {
    let result = parse(&[
        "--provider",
        "anthropic",
        "--model",
        "claude-sonnet",
        "--print",
        "--thinking",
        "high",
        "@prompt.md",
        "Do the task",
    ]);
    assert_eq!(result.provider.as_deref(), Some("anthropic"));
    assert_eq!(result.model.as_deref(), Some("claude-sonnet"));
    assert_eq!(result.print, Some(true));
    assert_eq!(result.thinking, Some(ThinkingLevel::High));
    assert_eq!(result.file_args, messages(&["@prompt.md"]));
    assert_eq!(result.messages, messages(&["Do the task"]));
}

#[test]
fn prints_help_with_and_without_extension_flags() {
    let help = print_help(&[]);
    assert!(help.starts_with("pi - AI coding assistant with file, command, and structural code tools\n"));
    assert!(help.contains("\nUsage:\n  pi [options] [@files...] [messages...]\n"));
    assert!(help.contains("  --help, -h                     Show this help\n"));
    assert!(help.contains(
        "  --no-tools, -nt                Disable all tools except end_turn by default (built-in and extension)\n"
    ));
    assert!(!help.contains("Extension CLI Flags:"));
    assert!(help.contains("  --no-approve, -na              Skip project .pi resources and skills (not AGENTS.md)\n"));
    assert!(help.contains("\n  pi --exclude-tools ask_questions\n"));
    // QA r143 EDY-2: the default agent directory is the XDG one, not the legacy `~/.pi/agent`.
    assert!(help.contains("\n  pi --export ~/.config/pi/agent/sessions/--path--/session.jsonl\n"));
    assert!(help.contains(
        "  PI_CODING_AGENT_DIR              - Config directory (default: $XDG_CONFIG_HOME/pi/agent, else ~/.config/pi/agent)\n"
    ));
    assert!(!help.contains("~/.pi/agent"), "{help}");
    assert!(help.ends_with(concat!(
        "  grep   - Search file contents (read-only, on by default)\n",
        "  find   - Find files by glob pattern (read-only, on by default)\n",
        "  ls     - List directory contents (read-only, on by default)\n\n",
    )));

    let with_flags = print_help(&[
        ExtensionFlag {
            name: "plan".to_owned(),
            description: Some("Enable plan mode".to_owned()),
            kind: pi_coding_agent::cli::args::ExtensionFlagType::Boolean,
            default: None,
            extension_path: "/ext/plan.ts".into(),
        },
        ExtensionFlag {
            name: "model-extra".to_owned(),
            description: None,
            kind: pi_coding_agent::cli::args::ExtensionFlagType::String,
            default: None,
            extension_path: "/ext/extra.ts".into(),
        },
    ]);
    assert!(with_flags.contains(
        "\nExtension CLI Flags:\n  --plan                      Enable plan mode\n  --model-extra <value>       Registered by /ext/extra.ts\n\n"
    ));
}

#[test]
fn help_keeps_extension_path_native_until_the_stdout_boundary() {
    let mut path = pi_js_compat::js_json::JsString::from("/ext/");
    path.push_str(pi_js_compat::js_json::JsString::from_utf16(vec![0xDC00]));
    path.push_str(".ts");
    let help = print_help(&[ExtensionFlag {
        name: "raw".to_owned(),
        description: None,
        kind: pi_coding_agent::cli::args::ExtensionFlagType::Boolean,
        default: None,
        extension_path: path,
    }]);
    assert!(help.contains("  --raw                       Registered by /ext/\u{FFFD}.ts\n"));
}

/// Frozen help title is `chalk.bold(APP_NAME)`; usage examples keep the plain name.
#[test]
fn colored_help_bolds_only_the_title_app_name() {
    crate::shared_env_probe::run_probe(
        "args::colored_help_title_probe",
        &[("FORCE_COLOR", std::ffi::OsString::from("1"))],
    );
}
