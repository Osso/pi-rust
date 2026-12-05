//! Whole pinned program oracle plus the exact shipped Rust example on the real SDK.
#[path = "../examples/sdk/01_minimal.rs"]
pub mod minimal;

use pi_js_compat::js_json::JsString;

#[test]
fn entrypoint_error_keeps_name_message_and_failure_status_without_debug_quotes() {
    use std::process::{ExitCode, Termination};

    let message = "prompt failed: \"quoted\"\nnext line";
    if let Ok(case) = std::env::var("PI_SDK_MINIMAL_DIAGNOSTIC_FIXTURE") {
        let result = if case == "failure" {
            Err(minimal::ExampleError::new(JsString::from(message)))
        } else {
            Ok(())
        };
        let status = result.report();
        std::process::exit(if status == ExitCode::SUCCESS { 0 } else { 1 });
    }
    for (case, status, stderr) in [
        ("failure", 1, format!("Error: {message}\n")),
        ("success", 0, String::new()),
    ] {
        // Exercise Rust termination in an isolated test process, never default main.
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "entrypoint_error_keeps_name_message_and_failure_status_without_debug_quotes",
                "--nocapture",
            ])
            .env("PI_SDK_MINIMAL_DIAGNOSTIC_FIXTURE", case)
            .output()
            .unwrap();
        assert_eq!(child.status.code(), Some(status));
        assert_eq!(String::from_utf8(child.stderr).unwrap(), stderr);
    }
}

#[path = "support/scripted_registry.rs"]
pub mod shared_scripted_registry;
