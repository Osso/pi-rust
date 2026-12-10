use pi_agent_core::harness::ThinkingLevel;
use pi_coding_agent::cli::args::{
    ApprovalPresetName, Diagnostic, DiagnosticType, ExtensionFlag, ListModels, Mode, UnknownFlagValue,
    is_terminal_export_invocation, option_args, parse_args, parse_thinking_level, print_help,
};

fn parse(values: &[&str]) -> pi_coding_agent::cli::args::Args {
    parse_args(&values.iter().map(|value| (*value).to_owned()).collect::<Vec<_>>())
}

fn messages(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

const REQUIRED_VALUE_FLAGS: &[&str] = &[
    "--provider",
    "--model",
    "--api-key",
    "--system-prompt",
    "--append-system-prompt",
    "--subagent-of",
    "--session",
    "--session-id",
    "--fork",
    "--session-dir",
    "--models",
    "--tools",
    "-t",
    "--exclude-tools",
    "-xt",
    "--thinking",
    "--export",
];

fn assert_cli_output(argv: &[&str], code: i32, stdout: &str, stderr: &str) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_pi"))
        .args(argv)
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{argv:?}: {output:?}");
    assert_eq!(output.stdout, stdout.as_bytes(), "{argv:?}");
    assert_eq!(output.stderr, stderr.as_bytes(), "{argv:?}");
}

#[test]
#[ignore = "child process probe"]
fn colored_help_title_probe() {
    if !crate::shared_env_probe::in_probe() {
        return;
    }
    let help = print_help(&[]);
    assert!(help.starts_with("\x1b[1mpi\x1b[22m - AI coding assistant"), "{help:?}");
    assert!(help.contains("\n  pi [options] [@files...] [messages...]\n"));
}

#[path = "args/part_1.rs"]
mod part_1;

#[path = "args/part_2.rs"]
mod part_2;
