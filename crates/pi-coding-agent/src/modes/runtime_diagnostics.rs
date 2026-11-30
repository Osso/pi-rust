//! Runtime diagnostic reporting shared by CLI startup and non-interactive modes.

use crate::core::agent_session_runtime::{AgentSessionRuntime, AgentSessionRuntimeDiagnostic};
use crate::utils::chalk::Chalk;
use pi_coding_agent_base::console::console_error;
use pi_js_compat::js_format;

/// Returns diagnostics that this runtime has not reported before.
pub fn take_unreported_diagnostics(runtime: &AgentSessionRuntime) -> Vec<AgentSessionRuntimeDiagnostic> {
    runtime.take_unreported_diagnostics()
}

/// Prints each diagnostic to stderr with the source error, warning, or dim-info style.
pub fn write_diagnostics_to_stderr(diagnostics: &[AgentSessionRuntimeDiagnostic]) {
    let chalk = Chalk::stdout();
    for diagnostic in diagnostics {
        let message = match diagnostic.diagnostic_type.as_str() {
            "error" => chalk.red(js_format!("Error: {}", diagnostic.message)),
            "warning" => chalk.yellow(js_format!("Warning: {}", diagnostic.message)),
            _ => chalk.dim(diagnostic.message.clone()),
        };
        console_error(&message);
    }
}

/// `writeDiagnosticsToStderr(parsed.diagnostics)` for CLI argument diagnostics.
pub fn write_argument_diagnostics_to_stderr(diagnostics: &[crate::cli::args::Diagnostic]) {
    let diagnostics: Vec<_> = diagnostics
        .iter()
        .map(|diagnostic| AgentSessionRuntimeDiagnostic {
            diagnostic_type: diagnostic.kind.as_str().to_owned(),
            message: diagnostic.message.as_str().into(),
        })
        .collect();
    write_diagnostics_to_stderr(&diagnostics);
}
