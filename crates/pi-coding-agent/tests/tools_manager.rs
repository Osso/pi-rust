use crate::shared_executable_script::write_executable_script;
use pi_coding_agent::utils::tools_manager::{Tool, ensure_tool, get_tool_path};
use std::{path::Path, process::Command};

#[tokio::test]
async fn path_lookup_probes_suppress_output_and_ignore_managed_binaries() {
    if let Ok(tool) = std::env::var("TEST_TOOLS_MANAGER_TOOL") {
        let tool = if tool == "fd" { Tool::Fd } else { Tool::Rg };
        println!("PROBE START");
        let found = get_tool_path(tool);
        let ensured = ensure_tool(tool, std::env::var("TEST_TOOLS_MANAGER_SILENT").unwrap() == "1").await;
        println!(
            "PROBE RESULT:{}|{}",
            found
                .as_ref()
                .map_or_else(|| "NONE".into(), pi_js_compat::js_json::encode_node_utf8),
            ensured
                .as_ref()
                .map_or_else(|| "NONE".into(), pi_js_compat::js_json::encode_node_utf8)
        );
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("path");
    let managed = root.path().join("agent/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&managed).unwrap();
    let probe = root.path().join("probes");
    write_probe(&managed, "rg", &probe, 0);
    write_probe(&bin, "fd", &probe, 3);
    write_probe(&bin, "fdfind", &probe, 0);
    write_probe(&bin, "rg", &probe, 0);
    for (tool, expected) in [("fd", "fd"), ("rg", "rg")] {
        check_child(
            root.path(),
            tool,
            false,
            Some(expected),
            "",
            &format!("{expected}:--version\n{expected}:--version\n"),
        );
    }
    std::fs::remove_file(bin.join("fd")).unwrap();
    check_child(
        root.path(),
        "fd",
        false,
        Some("fdfind"),
        "",
        "fdfind:--version\nfdfind:--version\n",
    );
    std::fs::remove_file(bin.join("fdfind")).unwrap();
    std::fs::remove_file(bin.join("rg")).unwrap();
    for (tool, hint) in [
        ("fd", "fd not found. Install it with your system package manager."),
        ("rg", "ripgrep not found. Install it with your system package manager."),
    ] {
        check_child(root.path(), tool, true, None, "", "");
        check_child(root.path(), tool, false, None, &format!("{hint}\n"), "");
    }
    assert!(managed.join("rg").is_file());
    std::fs::remove_dir_all(root.path().join("agent")).unwrap();
    check_child(root.path(), "fd", true, None, "", "");
    assert!(!root.path().join("agent").exists());
}

fn write_probe(bin: &Path, name: &str, probe: &Path, code: u8) {
    write_executable_script(
        &bin.join(name),
        &format!(
            "#!/bin/sh\nprintf '%s:%s\\n' '{name}' \"$*\" >> '{}'\nprintf 'suppressed stdout\\n'\nprintf 'suppressed stderr\\n' >&2\nexit {code}\n",
            probe.display()
        ),
    );
}

fn check_child(root: &Path, tool: &str, silent: bool, expected: Option<&str>, messages: &str, probes: &str) {
    let probe = root.join("probes");
    std::fs::write(&probe, "").unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tools_manager::path_lookup_probes_suppress_output_and_ignore_managed_binaries",
            "--nocapture",
        ])
        .env("TEST_TOOLS_MANAGER_TOOL", tool)
        .env("TEST_TOOLS_MANAGER_SILENT", if silent { "1" } else { "0" })
        .env("PATH", root.join("path"))
        .env("PI_CODING_AGENT_DIR", root.join("agent"))
        .env("PI_OFFLINE", "1")
        .env("FORCE_COLOR", "0")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    let text = String::from_utf8(output.stdout).unwrap();
    let transcript = text
        .split_once("PROBE START\n")
        .unwrap()
        .1
        .split_once("PROBE RESULT:")
        .unwrap();
    assert_eq!(transcript.0, messages);
    let result = transcript.1.lines().next().unwrap();
    let expected = expected.unwrap_or("NONE");
    assert_eq!(result, format!("{expected}|{expected}"));
    assert_eq!(std::fs::read_to_string(probe).unwrap(), probes);
}
