//! QA r142 F2: with no editor configured, Ctrl+G warns and starts nothing
//! (`docs/specs/external-editor.md`: "an empty command warns and returns").

use std::time::Duration;

use super::{agent_environment, fixture, spawn_interactive};

const TIMEOUT: Duration = Duration::from_secs(20);

#[test]
fn external_editor_without_any_configured_editor_warns_and_keeps_the_draft() {
    let fixture = fixture();
    let mut environment = agent_environment(&fixture);
    // pi ignores empty values, so these stand for unset variables in the inherited environment.
    environment.push(("VISUAL".to_owned(), String::new()));
    environment.push(("EDITOR".to_owned(), String::new()));
    let mut child = spawn_interactive(&fixture, &environment);
    child.wait_for("to show full startup help and loaded resources.", TIMEOUT);
    child.write_input("unchanged sentinel");
    child.wait_for("unchanged sentinel", TIMEOUT);
    child.write_input("\x07");
    child.wait_for(
        "No editor configured. Set externalEditor in settings.json or $VISUAL/$EDITOR.",
        TIMEOUT,
    );
    let output = child.output();
    child.write_input("\x03\x03\x03");
    assert_eq!(child.wait(TIMEOUT), 0, "{output}");
    assert!(!output.contains("Launching external editor"), "{output}");
    assert!(output.contains("unchanged sentinel"), "draft is kept: {output}");
}
