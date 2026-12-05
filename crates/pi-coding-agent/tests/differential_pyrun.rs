//! Differential coverage for the Pyrun runner against the real `pyrun-jsonl`
//! binary: the pinned TypeScript `PyrunRunnerClient` and the Rust client run
//! identical inputs and must return identical result JSON.

use crate::shared_executable_script as executable_script;

#[test]
fn missing_broken_and_nonexecutable_runners_fail_instead_of_skipping() {
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let runner = directory.path().join("pyrun-jsonl");
    for mode in ["missing", "broken", "nonexecutable"] {
        if mode != "missing" {
            executable_script::write_executable_script(
                &runner,
                "#!/usr/bin/python3\nimport sys\nsys.stderr.write('entropy probe failure')\nsys.exit(42)\n",
            );
            let permissions = if mode == "broken" { 0o755 } else { 0o644 };
            std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(permissions)).unwrap();
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "matches_typescript_runner_results_against_real_pyrun_jsonl",
                "--nocapture",
            ])
            .env("PATH", directory.path())
            .output()
            .unwrap();
        assert!(!output.status.success(), "{mode} runner silently passed: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("pyrun-jsonl"), "missing runner context: {stderr}");
        if mode == "broken" {
            assert!(stderr.contains("entropy probe failure"), "missing diagnostic: {stderr}");
        }
    }
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
