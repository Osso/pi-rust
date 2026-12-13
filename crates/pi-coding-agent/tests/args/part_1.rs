use super::*;

#[test]
fn parses_thinking_levels() {
    for level in ["off", "minimal", "low", "medium", "high", "xhigh", "max", "ultra"] {
        assert_eq!(
            parse(&["--thinking", level]).thinking,
            Some(parse_thinking_level(level).unwrap())
        );
    }
}

#[test]
fn rejects_invalid_thinking_level_with_warning() {
    let result = parse(&["--thinking", "bogus"]);
    assert_eq!(result.thinking, None);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].kind, DiagnosticType::Warning);
    assert_eq!(
        result.diagnostics[0].message,
        "Invalid thinking level \"bogus\". Valid values: off, minimal, low, medium, high, xhigh, max, ultra"
    );
}

#[test]
fn parses_tools_and_extensions_as_metadata_commands() {
    let tools = parse(&["tools"]);
    assert_eq!(tools.list_tools, Some(true));
    assert!(tools.messages.is_empty());
    let extensions = parse(&["extensions"]);
    assert_eq!(extensions.list_extensions, Some(true));
    assert!(extensions.messages.is_empty());
}

#[test]
fn command_words_are_positional_after_messages_files_or_print() {
    let message = parse(&["hello", "tools"]);
    assert_eq!(message.list_tools, None);
    assert_eq!(message.messages, messages(&["hello", "tools"]));

    let file = parse(&["@README.md", "extensions"]);
    assert_eq!(file.list_extensions, None);
    assert_eq!(file.file_args, messages(&["@README.md"]));
    assert_eq!(file.messages, messages(&["extensions"]));

    let print = parse(&["--print", "tools"]);
    assert_eq!(print.list_tools, None);
    assert_eq!(print.messages, messages(&["tools"]));

    let login = parse(&["hello", "login", "provider"]);
    assert_eq!(login.login_args, None);
    assert_eq!(login.messages, messages(&["hello", "login", "provider"]));
}

#[test]
fn subcommands_other_than_metadata_commands_are_messages_after_options() {
    let archive = parse(&["--offline", "sessions", "archive"]);
    assert_eq!(archive.offline, Some(true));
    assert_eq!(archive.messages, messages(&["sessions", "archive"]));

    let tools = parse(&["--offline", "tools"]);
    assert_eq!(tools.list_tools, Some(true));
    assert!(tools.messages.is_empty());

    let help = print_help(&[]);
    assert!(help.contains("Other commands must come first: after an option, `sessions archive` is a message."));
    assert!(help.contains("tools, extensions and login also work after options."));
}

#[test]
fn login_in_command_position_takes_the_rest_of_the_arguments() {
    let login = parse(&["login", "openai-codex-gc"]);
    assert_eq!(login.login_args, Some(messages(&["login", "openai-codex-gc"])));
    assert!(login.messages.is_empty());

    let after_options = parse(&["--no-extensions", "login", "--help"]);
    assert_eq!(after_options.no_extensions, Some(true));
    assert_eq!(after_options.login_args, Some(messages(&["login", "--help"])));
    assert!(after_options.diagnostics.is_empty());
}

#[test]
fn parses_help_and_version_flags() {
    assert_eq!(parse(&["--help"]).help, Some(true));
    assert_eq!(parse(&["-h"]).help, Some(true));
    assert_eq!(parse(&["--version"]).version, Some(true));
    assert_eq!(parse(&["-v"]).version, Some(true));
}

#[test]
fn parses_print_flag_and_prompt_consumption() {
    assert_eq!(parse(&["--print"]).print, Some(true));
    assert_eq!(parse(&["-p"]).print, Some(true));

    let prompt = "---\ntitle: hello\n---\nSay hi.";
    let result = parse(&["-p", prompt]);
    assert_eq!(result.print, Some(true));
    assert_eq!(result.messages, vec![prompt.to_owned()]);
    assert!(result.unknown_flags.is_empty());

    let result = parse(&["-p", "--provider", "openai", "Say hi."]);
    assert_eq!(result.print, Some(true));
    assert_eq!(result.provider.as_deref(), Some("openai"));
    assert_eq!(result.messages, vec!["Say hi.".to_owned()]);

    let triple_dash = parse(&["-p", "---x"]);
    assert_eq!(triple_dash.messages, vec!["---x".to_owned()]);

    let file = parse(&["-p", "@prompt.md"]);
    assert!(file.messages.is_empty());
    assert_eq!(file.file_args, vec!["@prompt.md".to_owned()]);
}

#[test]
fn parses_continue_resume_flags() {
    assert_eq!(parse(&["--continue"]).continue_session, Some(true));
    assert_eq!(parse(&["-c"]).continue_session, Some(true));
    assert_eq!(parse(&["--resume"]).resume, Some(true));
    assert_eq!(parse(&["-r"]).resume, Some(true));
}

#[test]
fn removed_worktree_flag_uses_unknown_flag_contract() {
    let long = parse(&["--worktree", "feature-a"]);
    assert_eq!(
        long.unknown_flags.get("worktree"),
        Some(&UnknownFlagValue::String("feature-a".to_owned()))
    );
    assert!(long.diagnostics.is_empty(), "{:?}", long.diagnostics);
    assert!(long.messages.is_empty(), "{:?}", long.messages);

    let short = parse(&["-w", "feature-a"]);
    assert_eq!(
        short.diagnostics,
        vec![pi_coding_agent::cli::args::Diagnostic {
            kind: DiagnosticType::Error,
            message: "Unknown option: -w".to_owned(),
        }]
    );
    assert_eq!(short.messages, messages(&["feature-a"]));

    let help = print_help(&[]);
    assert!(!help.contains("--worktree"), "help must not document --worktree");
    assert!(!help.contains(", -w <name>"), "help must not document -w");
}

#[test]
fn parses_flags_with_values() {
    assert_eq!(parse(&["--provider", "openai"]).provider.as_deref(), Some("openai"));
    assert_eq!(parse(&["--model", "gpt-4o"]).model.as_deref(), Some("gpt-4o"));
    assert_eq!(
        parse(&["--api-key", "sk-test-key"]).api_key.as_deref(),
        Some("sk-test-key")
    );
    assert_eq!(
        parse(&["--system-prompt", "You are a helpful assistant"])
            .system_prompt
            .as_deref(),
        Some("You are a helpful assistant")
    );
    assert_eq!(
        parse(&["--append-system-prompt", "Additional context"]).append_system_prompt,
        Some(vec!["Additional context".to_owned()])
    );
    assert_eq!(
        parse(&[
            "--append-system-prompt",
            "Context A",
            "--append-system-prompt",
            "Context B"
        ])
        .append_system_prompt,
        Some(vec!["Context A".to_owned(), "Context B".to_owned()])
    );
    assert_eq!(parse(&["--mode", "json"]).mode, Some(Mode::Json));
    assert_eq!(parse(&["--mode", "rpc"]).mode, Some(Mode::Rpc));
    assert_eq!(parse(&["--mode", "text"]).mode, Some(Mode::Text));
    let invalid_mode = parse(&["--mode", "bogus"]);
    assert_eq!(invalid_mode.mode, None);
    assert_eq!(
        invalid_mode.diagnostics,
        vec![pi_coding_agent::cli::args::Diagnostic {
            kind: DiagnosticType::Error,
            message: "Invalid --mode value: bogus. Valid values: text, json, rpc".to_owned(),
        }]
    );
    assert_eq!(
        parse(&["--session", "/path/to/session.jsonl"]).session,
        Some("/path/to/session.jsonl".into())
    );
    assert_eq!(
        parse(&["--session-id", "orchestrated-session"]).session_id.as_deref(),
        Some("orchestrated-session")
    );
    let fork = parse(&["--fork", "1234abcd"]);
    assert_eq!(fork.fork.as_deref(), Some("1234abcd"));
    assert!(fork.messages.is_empty());
    assert_eq!(
        parse(&["--export", "session.jsonl"]).export.as_deref(),
        Some("session.jsonl")
    );
    assert_eq!(
        parse(&["--models", "gpt-4o,claude-sonnet,gemini-pro"]).models,
        Some(messages(&["gpt-4o", "claude-sonnet", "gemini-pro"]))
    );
    assert_eq!(
        parse(&["--models", " gpt-4o , claude-sonnet "]).models,
        Some(messages(&["gpt-4o", "claude-sonnet"]))
    );
    assert_eq!(
        parse(&["--models", " ,  claude-sonnet ,, "]).models,
        Some(messages(&["claude-sonnet"]))
    );
    assert_eq!(parse(&["--models", ", ,"]).models, Some(Vec::new()));
}

#[test]
fn parses_name_flag() {
    assert_eq!(parse(&["--name", "my-session"]).name.as_deref(), Some("my-session"));
    assert_eq!(parse(&["-n", "quick-session"]).name.as_deref(), Some("quick-session"));
    assert_eq!(parse(&["--name", ""]).name.as_deref(), Some(""));
    assert_eq!(
        parse(&["--name"]).diagnostics,
        vec![pi_coding_agent::cli::args::Diagnostic {
            kind: DiagnosticType::Error,
            message: "--name requires a value".to_owned(),
        }]
    );
    let combined = parse(&["--name", "named-run", "--print", "--model", "gpt-4o", "hello"]);
    assert_eq!(combined.name.as_deref(), Some("named-run"));
    assert_eq!(combined.print, Some(true));
    assert_eq!(combined.model.as_deref(), Some("gpt-4o"));
    assert_eq!(combined.messages, messages(&["hello"]));
}

#[test]
fn parses_session_and_extension_flags() {
    assert_eq!(parse(&["--no-session"]).no_session, Some(true));
    assert_eq!(
        parse(&["--extension", "./my-extension.ts"]).extensions,
        Some(messages(&["./my-extension.ts"]))
    );
    assert_eq!(
        parse(&["-e", "./my-extension.ts"]).extensions,
        Some(messages(&["./my-extension.ts"]))
    );
    assert_eq!(
        parse(&["--extension", "./ext1.ts", "-e", "./ext2.ts"]).extensions,
        Some(messages(&["./ext1.ts", "./ext2.ts"]))
    );
    assert_eq!(parse(&["--no-extensions"]).no_extensions, Some(true));
    let combined = parse(&["--no-extensions", "-e", "foo.ts", "-e", "bar.ts"]);
    assert_eq!(combined.no_extensions, Some(true));
    assert_eq!(combined.extensions, Some(messages(&["foo.ts", "bar.ts"])));
}

#[test]
fn parses_resource_flags() {
    assert_eq!(
        parse(&["--skill", "./skill-dir"]).skills,
        Some(messages(&["./skill-dir"]))
    );
    assert_eq!(
        parse(&["--skill", "./skill-a", "--skill", "./skill-b"]).skills,
        Some(messages(&["./skill-a", "./skill-b"]))
    );
    assert_eq!(
        parse(&["--prompt-template", "./prompts"]).prompt_templates,
        Some(messages(&["./prompts"]))
    );
    assert_eq!(
        parse(&["--prompt-template", "./one", "--prompt-template", "./two"]).prompt_templates,
        Some(messages(&["./one", "./two"]))
    );
    assert_eq!(
        parse(&["--theme", "./theme.json"]).themes,
        Some(messages(&["./theme.json"]))
    );
    assert_eq!(
        parse(&["--theme", "./dark.json", "--theme", "./light.json"]).themes,
        Some(messages(&["./dark.json", "./light.json"]))
    );
    assert_eq!(parse(&["--no-skills"]).no_skills, Some(true));
    assert_eq!(parse(&["--no-prompt-templates"]).no_prompt_templates, Some(true));
    assert_eq!(parse(&["--no-themes"]).no_themes, Some(true));
    assert_eq!(parse(&["--no-context-files"]).no_context_files, Some(true));
    assert_eq!(parse(&["-nc"]).no_context_files, Some(true));
}

#[test]
fn terminal_resource_flag_keeps_earlier_paths_and_reports_its_own_spelling() {
    for flag in ["--theme", "--skill", "--prompt-template", "--extension", "-e"] {
        let parsed = parse(&[flag, "-local", flag, "./second", flag]);
        let paths = match flag {
            "--theme" => parsed.themes,
            "--skill" => parsed.skills,
            "--prompt-template" => parsed.prompt_templates,
            _ => parsed.extensions,
        };
        assert_eq!(paths, Some(messages(&["-local", "./second"])), "{flag}");
        assert!(parsed.unknown_flags.is_empty(), "{flag}");
        assert_eq!(parsed.diagnostics.len(), 1, "{flag}");
        assert_eq!(parsed.diagnostics[0].kind, DiagnosticType::Error);
        assert_eq!(parsed.diagnostics[0].message, format!("{flag} requires a path"));
    }
}

#[test]
fn required_value_flags_fail_before_version_dispatch() {
    for flag in REQUIRED_VALUE_FLAGS {
        let error = format!("Error: {flag} requires a value\n");
        assert_cli_output(&["--version", flag], 1, "", &error);
    }
}

#[test]
fn required_value_flags_consume_a_dash_prefixed_token() {
    for flag in REQUIRED_VALUE_FLAGS {
        let stderr = if *flag == "--thinking" {
            "Warning: Invalid thinking level \"-bad\". Valid values: off, minimal, low, medium, high, xhigh, max, ultra\n"
        } else {
            ""
        };
        assert_cli_output(&["--version", flag, "-bad"], 0, "1.0.0\n", stderr);
    }
}

#[test]
fn required_value_diagnostics_keep_parse_then_validation_order() {
    assert_cli_output(
        &["--version", "--no-supervisor", "--thinking", "--help", "-xt"],
        1,
        "",
        concat!(
            "Warning: Invalid thinking level \"--help\". Valid values: off, minimal, low, medium, high, xhigh, max, ultra\n",
            "Error: -xt requires a value\n",
            "Error: --no-supervisor requires --no-session\n",
        ),
    );
}

#[test]
fn required_value_flags_keep_supplied_values_on_trailing_repeat() {
    for &flag in REQUIRED_VALUE_FLAGS {
        let mut prior = parse(&[flag, "high", flag, "--help"]);
        let repeated = parse(&[flag, "high", flag, "--help", flag]);
        assert!(prior.help.is_none(), "{flag}");
        assert!(prior.unknown_flags.is_empty(), "{flag}");
        prior.diagnostics.push(Diagnostic {
            kind: DiagnosticType::Error,
            message: format!("{flag} requires a value"),
        });
        assert_eq!(repeated, prior, "{flag}");
    }
}

#[test]
fn required_value_and_optional_flags_treat_the_terminator_differently() {
    let required = parse(&["--system-prompt", "--", "--help"]);
    assert_eq!(required.system_prompt.as_deref(), Some("--"));
    assert_eq!(required.help, Some(true));
    for optional in ["--list-models", "-p"] {
        let parsed = parse(&[optional, "--", "@context.md", "--provider"]);
        assert_eq!(parsed.file_args, ["@context.md"]);
        assert_eq!(parsed.messages, ["--provider"]);
        assert!(parsed.diagnostics.is_empty());
        assert_cli_output(
            &["--version", optional, "--", "@context.md", "--provider"],
            0,
            "1.0.0\n",
            "",
        );
    }
}

#[test]
fn terminal_resource_flag_fails_before_version_dispatch() {
    for flag in ["--theme", "--skill", "--prompt-template", "--extension", "-e"] {
        assert_cli_output(&["--version", flag], 1, "", &format!("Error: {flag} requires a path\n"));
    }
}

#[test]
fn parses_project_approval_and_offline_flags() {
    assert_eq!(parse(&["--approve"]).project_trust_override, Some(true));
    assert_eq!(parse(&["-a"]).project_trust_override, Some(true));
    assert_eq!(parse(&["--no-approve"]).project_trust_override, Some(false));
    assert_eq!(parse(&["-na"]).project_trust_override, Some(false));
    assert_eq!(parse(&["--verbose"]).verbose, Some(true));
    assert_eq!(parse(&["--offline"]).offline, Some(true));
}
