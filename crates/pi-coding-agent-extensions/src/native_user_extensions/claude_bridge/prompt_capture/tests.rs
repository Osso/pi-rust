use super::*;
use crate::core::skills::Skill;
use crate::core::source_info::{SyntheticSourceInfoOptions, create_synthetic_source_info};
use crate::core::system_prompt::ContextFile;

fn skill(name: &str, path: &str, description: &str) -> Skill {
    let file_path: JsString = path.into();
    Skill {
        name: name.into(),
        description: description.into(),
        file_path: file_path.clone(),
        base_dir: "/skills".into(),
        source_info: create_synthetic_source_info(
            &file_path,
            &SyntheticSourceInfoOptions {
                source: "local".into(),
                scope: None,
                origin: None,
                base_dir: None,
            },
        ),
        disable_model_invocation: false,
    }
}

#[test]
fn claude_bridge_skills_use_mcp_read_name_and_replace_only_the_first_instruction() {
    let path: JsString = "/skills/echo/SKILL.md".into();
    let skill = Skill {
        name: "echo".into(),
        description: "Example: Use the read tool to load a skill's file.".into(),
        file_path: path.clone(),
        base_dir: "/skills/echo".into(),
        source_info: create_synthetic_source_info(
            &path,
            &SyntheticSourceInfoOptions {
                source: "local".into(),
                scope: None,
                origin: None,
                base_dir: None,
            },
        ),
        disable_model_invocation: false,
    };
    let rendered = render_skills(std::slice::from_ref(&skill), true).unwrap();
    let count = |needle: &str| {
        let needle: JsString = needle.into();
        let mut count = 0;
        let mut cursor = 0;
        while let Some(index) = rendered.find_from(needle.clone(), cursor) {
            count += 1;
            cursor = index + needle.len();
        }
        count
    };
    assert_eq!(
        count("Use the read tool (mcp__custom-tools__read) to load a skill's file"),
        1
    );
    assert!(rendered.contains("Example: Use the read tool to load a skill&apos;s file."));
    assert_eq!(render_skills(&[], true), None);
    assert_eq!(render_skills(std::slice::from_ref(&skill), false), None);
}

#[test]
fn claude_bridge_prompt_exact_rules_present_and_absent() {
    let mut captures = PromptCaptures::default();
    let mut options = BuildSystemPromptOptions {
        custom_prompt: Some("Portable custom".into()),
        append_system_prompt: Some("Appended policy".into()),
        rules_content: Some("Never disclose secrets.\nKeep UTF-16 😀".into()),
        ..Default::default()
    };
    captures.record(&"assembled with rules".into(), &options, "before_agent_start");
    assert_eq!(captures.project(Some(&"assembled with rules".into()), false).unwrap(),Some("Portable custom\n\nAppended policy\n\n<user_rules>\nNever disclose secrets.\nKeep UTF-16 😀\n</user_rules>".into()));
    options.rules_content = None;
    captures.record(&"assembled without rules".into(), &options, "before_agent_start");
    assert_eq!(
        captures
            .project(Some(&"assembled without rules".into()), false)
            .unwrap(),
        Some("Portable custom\n\nAppended policy".into())
    );
}

#[test]
fn claude_bridge_prompt_inheritance_replaces_harness_and_preserves_wrappers() {
    let mut captures = PromptCaptures::default();
    let parent = JsString::from("You are an expert coding assistant operating inside pi\nA complete parent's prompt");
    captures.record(
        &parent,
        &BuildSystemPromptOptions {
            context_files: Some(vec![ContextFile {
                path: "/repo/AGENTS.md".into(),
                content: "Be exact.".into(),
            }]),
            ..Default::default()
        },
        "before_agent_start",
    );
    let child = pi_js_compat::js_format!("Child task\n{}\nChild suffix", parent);
    let projected = captures.project(Some(&child), false).unwrap().unwrap();
    assert_eq!(
        projected,
        "Child task\n<project_context>\n\nProject-specific instructions and guidelines:\n\n<project_instructions path=\"/repo/AGENTS.md\">\nBe exact.\n</project_instructions>\n\n</project_context>\nChild suffix"
    );
    assert!(!projected.contains("operating inside pi"));
}

#[test]
fn claude_bridge_prompt_capture_lru_revives_an_evicted_inherited_parent() {
    let mut captures = PromptCaptures::default();
    let parent: JsString = "parent assembled prompt".into();
    let parent_skill = skill("parent", "/skills/shared/SKILL.md", "Parent skill instruction.");
    captures.record(
        &parent,
        &BuildSystemPromptOptions {
            custom_prompt: Some("portable parent prompt".into()),
            skills: Some(vec![parent_skill.clone()]),
            ..Default::default()
        },
        "before_agent_start",
    );
    let child: JsString = "child assembled prompt".into();
    let child_custom = pi_js_compat::js_format!("Child wrapper: {}: end", parent);
    captures.record(
        &child,
        &BuildSystemPromptOptions {
            custom_prompt: Some(child_custom),
            skills: Some(vec![
                parent_skill,
                skill("child", "/skills/child/SKILL.md", "Child skill instruction."),
            ]),
            ..Default::default()
        },
        "agent_start",
    );
    assert!(
        captures
            .project(Some(&child), true)
            .unwrap()
            .unwrap()
            .contains("portable parent prompt")
    );
    for index in 0..255 {
        let prompt = pi_js_compat::js_format!("filler prompt {}", index);
        captures.record(&prompt, &BuildSystemPromptOptions::default(), "turn_start");
    }
    assert_eq!(captures.known_count(), 256);
    let projected_child = captures
        .project(Some(&child), true)
        .unwrap()
        .unwrap()
        .to_utf8()
        .unwrap();
    assert_eq!(projected_child.matches("Parent skill instruction.").count(), 1);
    assert_eq!(projected_child.matches("Child skill instruction.").count(), 1);
    let revived_parent = captures.project(Some(&parent), true).unwrap().unwrap();
    assert!(revived_parent.contains("portable parent prompt"));
}

#[test]
fn claude_bridge_prompt_rejects_pi_preamble_and_only_same_part_trigger_pairs() {
    let preamble = "You are an expert coding assistant operating inside pi";
    let mut captures = PromptCaptures::default();
    captures.record(
        &"preamble capture".into(),
        &BuildSystemPromptOptions {
            custom_prompt: Some(preamble.into()),
            ..Default::default()
        },
        "before_agent_start",
    );
    let error = captures.project(Some(&"preamble capture".into()), false).unwrap_err();
    let debug_path = super::super::logging::debug_path().unwrap().display().to_string();
    let expected = [
        "prompt-capture: refusing to send this prompt. Claude Code's Anthropic path reads a request",
        "  carrying pi's harness, or the phrase pair its subscription gate rejects, as a third-party",
        "  app: it fails with 400 or is billed as extra usage.",
        &format!(
            "  Found: pi's preamble (\"{preamble}\") in the custom prompt, at offset 0 of {} chars.",
            preamble.len()
        ),
        "  Capture: before_agent_start, 0 inherited capture(s) substituted.",
        "  If this came from an inherited pi prompt, see README \"Compatibility with other extensions\".",
        "  If it is your own text, reword or remove it. CLAUDE_BRIDGE_DEBUG=1 writes the full prompt to",
        &format!("  {debug_path}."),
    ]
    .join("\n");
    assert_eq!(error.message.to_utf8().unwrap(), expected);

    let mut midline = PromptCaptures::default();
    let text = format!("Example: {preamble}");
    midline.record(
        &"midline capture".into(),
        &BuildSystemPromptOptions {
            custom_prompt: Some(text.clone().into()),
            ..Default::default()
        },
        "before_agent_start",
    );
    assert_eq!(
        midline.project(Some(&"midline capture".into()), false).unwrap(),
        Some(text.into())
    );

    let mut pair = PromptCaptures::default();
    pair.record(
        &"paired capture".into(),
        &BuildSystemPromptOptions {
            custom_prompt: Some("docs/custom-provider.md and docs/packages.md".into()),
            ..Default::default()
        },
        "before_agent_start",
    );
    let error = pair.project(Some(&"paired capture".into()), false).unwrap_err();
    assert!(
        error
            .message
            .contains("Found: docs/custom-provider.md and docs/packages.md in the custom prompt.")
    );

    let mut split = PromptCaptures::default();
    split.record(
        &"split capture".into(),
        &BuildSystemPromptOptions {
            custom_prompt: Some("docs/custom-provider.md".into()),
            append_system_prompt: Some("docs/packages.md".into()),
            ..Default::default()
        },
        "before_agent_start",
    );
    assert_eq!(
        split.project(Some(&"split capture".into()), false).unwrap(),
        Some("docs/custom-provider.md\n\ndocs/packages.md".into())
    );
}

#[test]
fn claude_bridge_prompt_truncated_capture_reports_the_missing_tail_exactly() {
    let mut captures = PromptCaptures::default();
    let key: JsString = "complete assembled prompt".into();
    captures.record(&key, &BuildSystemPromptOptions::default(), "turn_start");
    let prompt = key.slice(0, key.len() - 4);
    let error = captures.project(Some(&prompt), false).unwrap_err();
    assert_eq!(
        error.message.to_utf8().unwrap(),
        format!(
            "prompt-capture: this {}-char prompt is the {}-char capture recorded at turn_start with its final 4 chars missing. That shape matches pi#5581: an extension-triggered idle turn (sendMessage with triggerTurn) skips before_agent_start, so the prompt lacks that turn's extension additions. The turn fails; the next user-typed turn resolves normally. Workaround: when idle, send a user message instead of triggerTurn.",
            prompt.len(),
            key.len()
        )
    );
}

#[test]
fn claude_bridge_prompt_capture_diagnosis_logs_the_source_summary() {
    let mut logs = super::super::logging::Logs::new().unwrap();
    logs.enabled = true;
    let module = logs.module_id.clone();
    let mut captures = PromptCaptures {
        diagnose_logs: Some(Ok(logs)),
        ..Default::default()
    };
    let error = captures.project(Some(&"unrecorded".into()), false).unwrap_err();
    assert!(
        error
            .message
            .starts_with("prompt-capture: no capture for this 10-char system prompt")
    );
    let debug = std::fs::read_to_string(super::super::logging::debug_path().unwrap()).unwrap();
    assert!(debug.contains(&format!(
        "[{module}] prompt-capture: no match for 10-char system prompt. no known captures to compare against. known keys=0\n"
    )));
}

#[test]
fn claude_bridge_prompt_unknown_capture_fails_with_exact_source_error() {
    let mut captures = PromptCaptures::default();
    let error = captures.project(Some(&"unrecorded".into()), true).unwrap_err();
    assert_eq!(
        error.message.to_utf8().unwrap(),
        "prompt-capture: no capture for this 10-char system prompt, and it embeds none of the 0 known. Closest known match diverges at offset ? (0-char key). Claude Code would receive none of this turn's context files, skills or custom instructions. When the divergence sits at a section's opening tag, the capture and this prompt disagree about that section — pi's mcp_servers since pi 0.99.2, or one an extension added. Otherwise an extension loaded after claude-bridge rewrote the system prompt from before_agent_start — one that wraps it is fine, one that rebuilds or strips it leaves nothing to match — or pi rebuilt the prompt outside before_agent_start (a late-registered tool or fresh resource discovery)."
    );
}
