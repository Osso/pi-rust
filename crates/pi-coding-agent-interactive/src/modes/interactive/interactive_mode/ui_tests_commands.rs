use super::*;
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output};

#[test]
fn import_export_path_arguments() {
    for command in ["/import", "/export"] {
        for (suffix, expected) in [
            ("", None),
            (" ", None),
            ("\tfile.jsonl", None),
            ("file.jsonl", None),
            (" file.jsonl trailing", Some("file.jsonl")),
            (" \"dir name/file.jsonl\" trailing", Some("dir name/file.jsonl")),
            (" 'dír name/日本.jsonl' rest", Some("dír name/日本.jsonl")),
            (" \"unfinished", None),
            (" \"\"", Some("")),
            (" \u{a0}file.jsonl\tignored", Some("file.jsonl")),
            (" '\\quoted' ", Some("\\quoted")),
            (" \"one\"two", Some("one")),
        ] {
            let text = js_format!("{}{}", command, suffix);
            assert_eq!(
                InteractiveMode::path_command_argument(&text, &command.into()),
                expected.map(JsString::from),
                "{text:?}"
            );
        }
        let raw = JsString::from_utf16(vec![0xd800, 0x20, 0xdc00]);
        let text = js_format!("{} '{}' suffix", command, raw);
        assert_eq!(
            InteractiveMode::path_command_argument(&text, &command.into()),
            Some(raw)
        );
    }
}

fn child(test: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([
        "--ignored",
        "--exact",
        &format!("modes::interactive::interactive_mode::ui_tests::{test}"),
        "--nocapture",
    ]);
    command
}

fn result(output: &Output, prefix: &str) -> Value {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find_map(|line| line.strip_prefix(prefix))
        .unwrap_or_else(|| {
            panic!(
                "missing {prefix}: status={}\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
        });
    serde_json::from_str(line).unwrap()
}

fn raw_frame(value: &Value) -> JsString {
    let lines = value.as_array().unwrap().iter().map(|line| {
        let units = line
            .as_array()
            .unwrap()
            .iter()
            .map(|unit| u16::try_from(unit.as_u64().unwrap()).unwrap())
            .collect::<Vec<_>>();
        JsString::from_utf16(units)
    });
    JsString::join(lines, "\n")
}

fn frame(value: &Value) -> JsString {
    pi_tui::utils::strip_terminal_sequences(raw_frame(value))
}

fn assert_frame_contains(value: &Value, expected: &str) {
    let actual = frame(value);
    assert!(actual.contains(expected), "expected {expected:?}: {actual:?}");
}

fn display_case(case: &str) -> Vec<Value> {
    let root = tempfile::tempdir().unwrap();
    let mut command = child("display_commands_child");
    command.env("PI_DISPLAY_CASE", case).env("PI_DISPLAY_ROOT", root.path());
    if case.ends_with("inventories") {
        // Exclude host-installed optional tools from this inventory fixture.
        command.env("PATH", root.path());
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    result(&output, "DISPLAY_RESULT ")["snapshots"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn name_commands_persist_and_append_messages() {
    let snapshots = display_case("names");
    let names = [
        None,
        Some("First 日本"),
        Some("First 日本"),
        Some("one  two"),
        Some("two\0parts"),
        None,
        None,
        None,
    ];
    let events = [
        json!([]),
        json!(["First 日本"]),
        json!(["First 日本"]),
        json!(["First 日本", "one  two"]),
        json!(["First 日本", "one  two", "two\0parts"]),
        json!(["First 日本", "one  two", "two\0parts", null]),
        json!(["First 日本", "one  two", "two\0parts", null]),
        json!(["First 日本", "one  two", "two\0parts", null, null]),
    ];
    assert_eq!(snapshots.len(), names.len());
    for ((snapshot, name), events) in snapshots.iter().zip(names).zip(events) {
        assert_eq!(snapshot["events"], events);
        assert_eq!(snapshot["name"], json!(name));
        assert_eq!(snapshot["persistedName"], json!(name));
        assert_eq!(snapshot["titles"], snapshots[0]["titles"]);
    }
    for (index, expected) in [
        (0, "Usage: /name <name>"),
        (1, "Session name set: First 日本"),
        (2, "Session name: First 日本"),
        (3, "Session name was normalized from \"one\\n two\" to \"one  two\""),
        (4, "Session name set: two parts"),
        (5, "Session name removed"),
    ] {
        assert_frame_contains(&snapshots[index]["frames"][1], expected);
    }
    let final_snapshot = &snapshots[7];
    assert_eq!(final_snapshot["name"], Value::Null);
    assert_eq!(final_snapshot["persistedName"], Value::Null);
    let final_frame = frame(&final_snapshot["frames"][1]).to_utf8().unwrap();
    assert_eq!(final_frame.matches("Session name removed").count(), 2);
    assert_eq!(final_frame.matches("Usage: /name <name>").count(), 2);
}

#[test]
fn name_commands_propagate_metadata_write_errors() {
    let snapshots = display_case("name-failure");
    assert_eq!(snapshots.len(), 2);
    for snapshot in snapshots {
        assert_eq!(snapshot["error"], "unable to open database file");
        assert_eq!(snapshot["name"], "Before failure");
        assert_eq!(snapshot["events"], json!(["Before failure"]));
        assert_eq!(snapshot["beforeFrame"], snapshot["afterFrame"]);
    }
}

fn visible_rows(value: &Value) -> String {
    let text = frame(value).to_utf8().unwrap();
    text.split('\n').map(str::trim_end).collect::<Vec<_>>().join("\n") + "\n"
}

#[test]
fn inventory_commands_render_complete_rows_and_wrapping() {
    let actual = display_case("inventories");
    let empty = display_case("empty-inventories");
    for (index, tools, extensions) in [
        (
            0,
            include_str!("command_frames/tools-25.txt"),
            include_str!("command_frames/extensions-25.txt"),
        ),
        (
            1,
            include_str!("command_frames/tools-120.txt"),
            include_str!("command_frames/extensions-120.txt"),
        ),
    ] {
        assert_eq!(visible_rows(&actual[0]["frames"][index]), tools);
        let inactive = tools.replace(" yes", " no ");
        let inactive = inactive.split('\n').map(str::trim_end).collect::<Vec<_>>().join("\n");
        let two_tools = format!("{tools}{inactive}");
        assert_eq!(visible_rows(&actual[1]["frames"][index]), two_tools);
        assert_eq!(
            visible_rows(&actual[2]["frames"][index]),
            format!("{two_tools}{extensions}")
        );
        assert_eq!(
            visible_rows(&actual[3]["frames"][index]),
            format!("{two_tools}{extensions}{extensions}")
        );
        let empty_extension = "\n Loaded extensions: none\n";
        assert_eq!(visible_rows(&empty[0]["frames"][index]), tools);
        assert_eq!(visible_rows(&empty[1]["frames"][index]), format!("{tools}{tools}"));
        assert_eq!(
            visible_rows(&empty[2]["frames"][index]),
            format!("{tools}{tools}{empty_extension}")
        );
        assert_eq!(
            visible_rows(&empty[3]["frames"][index]),
            format!("{tools}{tools}{empty_extension}{empty_extension}")
        );
    }
}

#[test]
fn inventory_commands_append_current_inventory() {
    for (case, extensions) in [
        ("inventories", "Loaded extensions (2)"),
        ("empty-inventories", "Loaded extensions: none"),
    ] {
        let snapshots = display_case(case);
        let first = frame(&snapshots[0]["frames"][1]).to_utf8().unwrap();
        let second = frame(&snapshots[1]["frames"][1]).to_utf8().unwrap();
        assert!(first.contains("Available tools ("), "{first}");
        assert_eq!(second.matches("Available tools (").count(), 2, "{second}");
        if case == "inventories" {
            assert!(first.contains("yes"), "{first}");
            assert!(second.contains("no"), "{second}");
        }
        let final_frame = frame(&snapshots[3]["frames"][1]).to_utf8().unwrap();
        assert_eq!(final_frame.matches(extensions).count(), 2, "{final_frame}");
        if case == "inventories" {
            assert!(final_frame.contains("zebra.rs"), "{final_frame}");
        }
    }
}

fn import_case(case: &str) -> (Value, std::path::PathBuf, String) {
    let root = tempfile::tempdir().unwrap();
    let cwd = root.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let skill = root.path().join("SKILL.md");
    std::fs::write(
        &skill,
        "---\nname: import-probe\ndescription: Import fixture\n---\nbody\n",
    )
    .unwrap();
    let path = root.path().join("imported session.jsonl");
    let bytes = import_session_bytes(&cwd, case);
    if case != "missing" {
        std::fs::write(&path, &bytes).unwrap();
    }
    let request = json!({"cwd":cwd,"agentDir":cwd,"skillPath":skill,"quiet":true,"verbose":false,"scoped":false,"restored":false,"watchChanges":false,"importFailure":case,"importPath":path});
    let output = child("startup_capture_child")
        .env("PI_INTERACTIVE_STARTUP_CASE", request.to_string())
        .output()
        .unwrap();
    let actual = result(&output, "IMPORT_RESULT ");
    assert_eq!(output.status.code(), Some(import_exit_code(case)), "{case}: {output:?}");
    if case == "missing" {
        assert!(!path.exists());
    } else {
        assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes);
    }
    (actual, path, bytes)
}

/// One-message session JSONL; `cwd-*` cases store a cwd that does not exist.
fn import_session_bytes(cwd: &Path, case: &str) -> String {
    let stored_cwd = if case.starts_with("cwd-") {
        cwd.join("deleted-project")
    } else {
        cwd.to_path_buf()
    };
    let header = json!({"type":"session","version":3,"id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa","timestamp":"1970-01-01T00:00:00.000Z","cwd":stored_cwd});
    let message = json!({"type":"message","id":"abc12345","parentId":null,"timestamp":"1970-01-01T00:00:00.000Z","message":{"role":"user","content":"Imported content","timestamp":0}});
    format!("{header}\n{message}\n")
}

/// Fatal import failures exit the child with status 1.
fn import_exit_code(case: &str) -> i32 {
    if matches!(case, "factory" | "factory-string" | "factory-object" | "memory") {
        1
    } else {
        0
    }
}

#[test]
fn import_confirmation_cancellation_and_recovery() {
    for (case, message, dialogs) in [
        ("usage", "Usage: /import <path.jsonl>", 0),
        ("cancel", "Import cancelled", 1),
        ("hook-cancel", "Import cancelled", 1),
        ("cwd-cancel", "Import cancelled", 2),
        ("cwd-retry-cancel", "Import cancelled", 2),
        ("missing", "Failed to import session:", 1),
    ] {
        let (actual, _, _) = import_case(case);
        assert_frame_contains(&actual["chat"], message);
        assert_eq!(actual["dialogs"].as_array().unwrap().len(), dialogs, "{case}");
        let preserved = matches!(case, "usage" | "cancel");
        assert_eq!(
            frame(&actual["status"]).contains("pre-import status"),
            preserved,
            "{case}"
        );
        assert_eq!(actual["rejected"], Value::Null);
        assert_eq!(actual["sessionAfter"], actual["sessionBefore"], "{case}");
        assert_ne!(actual["sessionAfter"]["id"], "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa");
        assert!(actual["sessionBefore"]["id"].as_str().is_some_and(|id| !id.is_empty()));
        assert_eq!(actual["loaderInitiallyRunning"], true, "{case}");
        assert_eq!(actual["loaderAfterCommand"], preserved, "{case}");
        if dialogs > 0 {
            assert_frame_contains(&actual["dialogs"][0], "Import session");
        }
        if dialogs == 2 {
            assert_frame_contains(&actual["dialogs"][1], "Session cwd not found");
        }
    }
}

#[test]
fn import_success_and_retry_restore_messages() {
    for (case, expected_dialogs) in [("success", 1), ("cwd-success", 2)] {
        let (actual, path, bytes) = import_case(case);
        assert_frame_contains(&actual["chat"], &format!("Session imported from: {}", path.display()));
        assert_eq!(actual["dialogs"].as_array().unwrap().len(), expected_dialogs);
        assert_eq!(actual["beforeSwitchCalls"], expected_dialogs, "{case}");
        assert_eq!(actual["runtimeFactoryCalls"], 1);
        assert_eq!(actual["messages"][0]["role"], "user");
        assert_eq!(actual["messages"][0]["content"], "Imported content");
        let copied = actual["copiedFile"].as_str().unwrap();
        assert_eq!(copied, bytes, "{case}");
    }
}

#[test]
fn import_fatal_errors_and_rejected_retry() {
    for (case, message) in [
        ("factory", "File not found: imported dependency"),
        ("factory-object", "[object Object]"),
        ("memory", "ENOENT: no such file or directory, mkdir ''"),
    ] {
        let (actual, _, _) = import_case(case);
        assert_frame_contains(&actual["chat"], "Failed to import session");
        assert_frame_contains(&actual["chat"], message);
        if case == "memory" {
            assert_eq!(actual["beforeSwitchCalls"], 0);
            assert_eq!(actual["runtimeFactoryCalls"], 0);
        }
    }
    let (actual, _, _) = import_case("factory-string");
    let chat = frame(&actual["chat"]);
    assert!(
        chat.contains(&(JsString::from("import failure ") + JsString::from_utf16(vec![0xd800]))),
        "{chat:?}"
    );
    let (actual, _, _) = import_case("cwd-retry-error");
    assert_eq!(actual["dialogs"].as_array().unwrap().len(), 2);
    assert_eq!(actual["rejected"]["message"], "File not found: imported dependency");
}

fn transfer_case(case: &str) -> Value {
    let root = tempfile::tempdir().unwrap();
    let output = child("transfer_command_child")
        .env("PI_TRANSFER_CASE", case)
        .env("PI_TRANSFER_ROOT", root.path())
        .env("PATH", root.path().join("bin"))
        .env("TMPDIR", root.path().join("tmp"))
        .env("WAYLAND_DISPLAY", "fixture-wayland")
        .env("XDG_SESSION_TYPE", "wayland")
        .env_remove("SSH_CONNECTION")
        .env_remove("SSH_CLIENT")
        .env_remove("MOSH_CONNECTION")
        .env_remove("TERMUX_VERSION")
        .env_remove("DISPLAY")
        .output()
        .unwrap();
    assert!(output.status.success(), "{case}: {output:?}");
    result(&output, "TRANSFER_RESULT ")["output"].clone()
}

#[cfg(unix)]
#[test]
fn export_commands_write_selected_format() {
    let jsonl = transfer_case("export-jsonl");
    assert_frame_contains(&jsonl["chat"], "Session exported to:");
    let artifact = jsonl["artifact"].as_str().unwrap();
    let clock = jsonl["clock"].as_str().unwrap();
    assert!(jsonl["beforeExport"].as_str().unwrap() <= clock);
    assert!(clock <= jsonl["afterExport"].as_str().unwrap());
    let header = format!(
        r#"{{"type":"session","version":3,"id":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa","timestamp":"{clock}","cwd":{}}}"#,
        jsonl["cwd"]
    );
    let expected = format!(
        "{header}\n{}\n{}\n",
        r#"{"type":"message","id":"abcdef01","parentId":null,"timestamp":"2020-01-01T00:00:01.000Z","message":{"role":"user","content":"Transfer fixture 日本 \ud800","timestamp":0}}"#,
        r#"{"type":"message","id":"abcdef03","parentId":"abcdef01","timestamp":"2020-01-01T00:00:03.000Z","message":{"role":"user","content":"Active branch","timestamp":2}}"#,
    );
    assert_eq!(artifact.as_bytes(), expected.as_bytes(), "{artifact}");
    assert_eq!(jsonl["html"], false);
    let html = transfer_case("export-html");
    assert_frame_contains(&html["chat"], "Session exported to:");
    assert_eq!(html["html"], true);
    let memory = transfer_case("export-memory");
    assert_eq!(
        frame(&memory["chat"]).to_utf8().unwrap().trim(),
        "Error: Failed to export session: Cannot export in-memory session to HTML"
    );
}

#[cfg(unix)]
#[test]
fn copy_commands_preserve_private_clipboard() {
    let missing = transfer_case("copy-none");
    assert_frame_contains(&missing["chat"], "No agent messages to copy yet.");
    assert_eq!(missing["clipboard"], json!([]));
    let copied = transfer_case("copy-text");
    assert_frame_contains(&copied["chat"], "Copied last agent message to clipboard");
    assert_eq!(copied["clipboard"], json!(b"clipboard text"));
    let failed = transfer_case("copy-error");
    assert_frame_contains(&failed["chat"], "Failed to copy to clipboard");
    assert_eq!(failed["clipboard"], json!([]));
}

#[cfg(unix)]
#[test]
fn share_commands_upload_or_cancel_and_cleanup() {
    for (case, message) in [
        ("share-missing", "GitHub CLI (gh) is not installed."),
        ("share-auth", "GitHub CLI is not logged in. Run 'gh auth login' first."),
        ("share-success", "Gist: https://gist.github.com/fixture/abc123"),
        ("share-error", "Failed to create gist: denied"),
        ("share-cancel", "Share cancelled"),
    ] {
        let actual = transfer_case(case);
        assert_frame_contains(&actual["chat"], message);
        assert_eq!(actual["editorFocused"], true, "{case}");
        assert_eq!(actual["temporaryExists"], false, "{case}");
        if case == "share-auth" {
            assert_eq!(actual["editorFocusChanges"], json!([]));
        }
        if case == "share-cancel" {
            assert_eq!(actual["editorFocusChanges"], json!([false, true]));
            assert_frame_contains(&actual["loaderFrame"], "Creating gist...");
            assert_eq!(actual["terminated"], true);
        }
    }
}

fn write_help_package(root: &Path) {
    let package = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../pi-coding-agent"));
    let mut manifest: Value =
        serde_json::from_str(&std::fs::read_to_string(package.join("package.json")).unwrap()).unwrap();
    manifest["version"] = json!("9.8.7");
    std::fs::write(root.join("package.json"), manifest.to_string()).unwrap();
    for dir in ["theme", "src/modes/interactive/theme"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
        for name in ["dark.json", "light.json"] {
            std::fs::copy(package.join("theme").join(name), root.join(dir).join(name)).unwrap();
        }
    }
}

fn help_case(case: &str) -> Value {
    let root = tempfile::tempdir().unwrap();
    write_help_package(root.path());
    std::fs::write(root.path().join("CHANGELOG.md"), help_case_changelog(case)).unwrap();
    std::fs::write(
        root.path().join("keybindings.json"),
        help_case_keybindings(case).to_string(),
    )
    .unwrap();
    let output = child("help_notices_child")
        .env("PI_PACKAGE_DIR", root.path())
        .env("PI_CODING_AGENT_DIR", root.path())
        .env("PI_HELP_CASE", case)
        .env(
            "PI_OFFLINE",
            if case == "telemetry-offline" || !case.starts_with("telemetry") {
                "1"
            } else {
                ""
            },
        )
        .env("PI_TELEMETRY", if case == "telemetry-disabled" { "0" } else { "1" })
        .output()
        .unwrap();
    assert!(output.status.success(), "{case}: {output:?}");
    result(&output, "HELP_RESULT ")["output"].clone()
}

fn help_case_changelog(case: &str) -> &'static str {
    if case == "changelog-empty" {
        ""
    } else if case == "changelog-refresh" {
        "## [9.8.7]\n- Original guide [Old doc](docs/old.md)\n"
    } else {
        "## [9.8.7]\n- Latest guide\n\n## [1.2.3]\n- Middle\n\n## [1.0.0]\n- Old\n"
    }
}

fn help_case_keybindings(case: &str) -> Value {
    if case == "hotkeys-custom" {
        json!({
            "app.clear":["alt+x","ctrl+shift+z"],
            "tui.editor.cursorUp":[],
            "app.model.cycleForward":"f6",
            "app.model.cycleBackward":[],
            "app.suspend":[]
        })
    } else if case == "hotkeys-pipe" {
        json!({"tui.editor.cursorLineStart":"|"})
    } else {
        json!({})
    }
}

#[cfg(target_os = "linux")]
#[test]
fn hotkeys_render_every_row_at_wide_and_narrow_widths() {
    for (case, narrow, wide) in [
        (
            "hotkeys",
            include_str!("command_frames/hotkeys-25.txt"),
            include_str!("command_frames/hotkeys-120.txt"),
        ),
        (
            "hotkeys-custom",
            include_str!("command_frames/hotkeys-custom-25.txt"),
            include_str!("command_frames/hotkeys-custom-120.txt"),
        ),
    ] {
        let actual = help_case(case);
        assert_eq!(visible_rows(&actual["frames"][0][0]), narrow, "{case}");
        assert_eq!(visible_rows(&actual["frames"][0][1]), wide, "{case}");
    }
}

#[test]
fn hotkeys_keep_a_pipe_key_and_description_inside_their_cells() {
    let actual = help_case("hotkeys-pipe");
    let rows = visible_rows(&actual["frames"][0][1]);
    assert!(
        rows.lines()
            .any(|line| line.contains('|') && line.contains("Start of line")),
        "{rows}"
    );
    assert!(rows.contains("Left | right"), "{rows}");
}

/// QA r146 EEF-1: an action without a key shows `(unbound)`; a multi-action row lists only bound keys.
#[test]
fn hotkeys_show_unbound_actions_without_empty_key_text() {
    let actual = help_case("hotkeys-custom");
    let rows = visible_rows(&actual["frames"][0][1]);
    let row = |description: &str| {
        rows.lines()
            .find(|line| line.contains(description))
            .unwrap_or_else(|| panic!("missing {description:?}: {rows}"))
            .split('│')
            .nth(1)
            .expect("key cell")
            .trim()
            .to_owned()
    };
    assert_eq!(row("Suspend to background"), "(unbound)");
    assert_eq!(row("Cycle models"), "F6");
    assert_eq!(row("Move cursor / browse history"), "Down / Left/Ctrl+B / Right/Ctrl+F");
    assert!(!rows.contains("``"), "{rows}");
}

#[test]
fn hotkeys_use_configured_markdown_code_indentation() {
    let actual = help_case("hotkeys-indent");
    for index in [0, 1] {
        let rows = visible_rows(&actual["frames"][0][index]);
        assert!(rows.lines().any(|line| line == "     indent check"), "{rows}");
    }
}

#[test]
fn hotkeys_and_full_changelog_render() {
    for case in ["hotkeys", "hotkeys-custom"] {
        let actual = help_case(case);
        for expected in [
            "Navigation",
            "Editing",
            "Other",
            "Extensions",
            "説明",
            "/fixture/hotkeys.rs",
        ] {
            assert_frame_contains(&actual["frames"][0][1], expected);
        }
        if case == "hotkeys-custom" {
            assert_frame_contains(&actual["frames"][0][1], "F6");
        }
    }
    let actual = help_case("changelog");
    let text = frame(&actual["frames"][0][1]).to_utf8().unwrap();
    for expected in ["What's New", "Latest guide", "Middle", "Old"] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(text.find("Old") < text.find("Latest guide"), "{text}");
    assert_frame_contains(
        &help_case("changelog-empty")["frames"][0][1],
        "No changelog entries found.",
    );
}

#[test]
fn changelog_command_rereads_file_and_normalizes_rendered_links() {
    let actual = help_case("changelog-refresh");
    let original = raw_frame(&actual["frames"][0][1]);
    let updated = raw_frame(&actual["frames"][1][1]);
    let original_text = frame(&actual["frames"][0][1]);
    let updated_text = frame(&actual["frames"][1][1]);
    assert!(original_text.contains("Original guide"), "{original_text:?}");
    assert!(original_text.contains("Old doc"));
    assert!(
        original.contains("https://github.com/earendil-works/pi/blob/v9.8.7/packages/coding-agent/docs/old.md"),
        "{original:?}"
    );
    assert!(!original_text.contains("Changed guide"));
    assert!(updated_text.contains("Changed guide"), "{updated_text:?}");
    assert!(updated_text.contains("New doc"));
    assert!(
        updated.contains("https://github.com/earendil-works/pi/blob/v9.8.8/packages/coding-agent/docs/new.md#section"),
        "{updated:?}"
    );
    assert_eq!(updated_text.to_utf8().unwrap().matches("Original guide").count(), 1);
    assert!(!updated_text.contains("Cached startup excerpt"));
}

#[test]
fn changelog_selection_and_notice_guards() {
    for (case, seen) in [
        ("fresh", "9.8.7"),
        ("empty-version", "9.8.7"),
        ("current", "9.8.7"),
        ("resumed", "1.0.0"),
    ] {
        let actual = help_case(case);
        assert_eq!(actual["seen"], seen, "{case}");
        assert_eq!(actual["markdown"], Value::Null, "{case}");
    }
    let upgraded = help_case("upgraded");
    assert_eq!(upgraded["seen"], "9.8.7");
    assert!(upgraded["markdown"].as_str().unwrap().contains("Latest guide"));
    let empty = help_case("notice-empty");
    assert_eq!(empty["frames"][0], empty["frames"][1]);
    assert_eq!(empty["shown"], true);
    let fallback = help_case("notice-fallback");
    assert_eq!(fallback["frames"][0], fallback["frames"][1]);
    assert_frame_contains(&fallback["frames"][0][1], "Updated to v9.8.7.");
}

#[test]
fn install_telemetry_private_requests_and_guards() {
    for case in ["telemetry-disabled", "telemetry-offline"] {
        assert_eq!(help_case(case)["requests"], json!([]));
    }
    for case in ["telemetry-empty", "telemetry-failure", "telemetry-timeout"] {
        let actual = help_case(case);
        let requests = actual["requests"].as_array().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]["url"],
            "https://pi.dev/api/report-install?version=9.8.7%2Bbuild"
        );
        assert_eq!(requests[0]["method"], "GET");
        assert_eq!(requests[0]["headers"][0][0], "User-Agent");
        assert!(requests[0]["headers"][0][1].as_str().unwrap().contains("; rust;"));
        if case == "telemetry-timeout" {
            assert_eq!(actual["timeout"], json!([false, false, true]));
        }
    }
}
