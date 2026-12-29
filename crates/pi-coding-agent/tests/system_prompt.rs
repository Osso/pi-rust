use pi_js_compat::js_json::JsString;
use std::collections::HashMap;

use pi_coding_agent::core::skills::Skill;
use pi_coding_agent::core::source_info::{SyntheticSourceInfoOptions, create_synthetic_source_info};
use pi_coding_agent::core::system_prompt::{BuildSystemPromptOptions, ContextFile, build_system_prompt};

fn options(cwd: &str) -> BuildSystemPromptOptions {
    BuildSystemPromptOptions {
        cwd: cwd.to_owned().into(),
        ..BuildSystemPromptOptions::default()
    }
}

#[test]
fn shows_the_resolved_cwd_and_none_for_empty_tools() {
    let prompt = build_system_prompt(&BuildSystemPromptOptions {
        selected_tools: Some(Vec::new()),
        context_files: Some(Vec::new()),
        skills: Some(Vec::new()),
        ..options("/repo/project-feature")
    })
    .unwrap();

    assert!(prompt.contains("Available tools:\n(none)"));
    assert!(prompt.contains("Current working directory: /repo/project-feature"));
    assert!(!prompt.contains("Current working directory: /repo/project\n"));
    assert!(prompt.contains("Show file paths clearly"));
}

#[test]
fn normalizes_backslashes_in_the_cwd() {
    let prompt = build_system_prompt(&options("C:\\repo\\project")).unwrap();
    assert!(prompt.ends_with("Current working directory: C:/repo/project"));
}

#[test]
fn warns_about_auto_backgrounding_only_with_wait_agent() {
    let prompt = build_system_prompt(&BuildSystemPromptOptions {
        selected_tools: Some(vec!["bash".to_owned(), "wait_agent".to_owned()]),
        ..options("/repo/project")
    })
    .unwrap();
    assert!(prompt.contains("after 10 minutes by default, or earlier for mail, steering or restart"));
    assert!(prompt.contains("Use wait_agent for completion notices"));

    let prompt = build_system_prompt(&BuildSystemPromptOptions {
        selected_tools: Some(vec!["bash".to_owned()]),
        ..options("/repo/project")
    })
    .unwrap();
    assert!(!prompt.contains("Use wait_agent for completion notices"));
}

#[test]
fn wraps_rules_after_project_context_and_omits_empty_rules() {
    let prompt = build_system_prompt(&BuildSystemPromptOptions {
        context_files: Some(vec![ContextFile {
            path: "/repo/AGENTS.md".to_owned().into(),
            content: "Project instructions.".to_owned().into(),
        }]),
        rules_content: Some("Global rule.\n\nProject rule.".to_owned().into()),
        ..options("/repo/project")
    })
    .unwrap();

    assert!(prompt.contains("</project_context>\n\n<user_rules>\nGlobal rule.\n\nProject rule.\n</user_rules>"));
    assert!(prompt.find("</project_context>").unwrap() < prompt.find("<user_rules>").unwrap());

    let prompt = build_system_prompt(&options("/repo/project")).unwrap();
    assert!(!prompt.contains("<user_rules>"));
}

#[test]
fn custom_prompt_appends_context_rules_and_skills() {
    let skill = Skill {
        name: "visible-skill".to_owned().into(),
        description: "A visible skill.".to_owned().into(),
        file_path: "/path/visible/SKILL.md".to_owned().into(),
        base_dir: "/path/visible".to_owned().into(),
        source_info: create_synthetic_source_info(
            &JsString::from("/path/visible/SKILL.md"),
            &SyntheticSourceInfoOptions {
                source: "test".to_owned().into(),
                scope: None,
                origin: None,
                base_dir: Some("/path/visible".to_owned().into()),
            },
        ),
        disable_model_invocation: false,
    };

    let prompt = build_system_prompt(&BuildSystemPromptOptions {
        custom_prompt: Some("Custom prompt.".to_owned().into()),
        append_system_prompt: Some("Appended.".to_owned().into()),
        context_files: Some(vec![ContextFile {
            path: "/repo/AGENTS.md".to_owned().into(),
            content: "Project instructions.".to_owned().into(),
        }]),
        rules_content: Some("Global rule.".to_owned().into()),
        selected_tools: Some(vec!["read".to_owned()]),
        skills: Some(vec![skill]),
        ..options("/repo/project")
    })
    .unwrap();

    assert!(prompt.starts_with("Custom prompt.\n\nAppended.\n\n<project_context>"));
    assert!(prompt.contains("<name>visible-skill</name>"));
    assert!(prompt.ends_with("Current working directory: /repo/project"));
}

#[test]
fn system_prompt_limits_delegation_instructions_to_main_sessions() {
    for child_agent in [false, true] {
        let options: BuildSystemPromptOptions = serde_json::from_value(serde_json::json!({
            "cwd": "/repo/project",
            "selectedTools": ["spawn_agent"],
            "childAgent": child_agent,
        }))
        .unwrap();
        let prompt = build_system_prompt(&options).unwrap();
        assert_eq!(prompt.contains("before direct file search"), !child_agent);
        for agent_type in [
            "explore",
            "implement",
            "foreman",
            "verifier",
            "documentation-update",
            "reviewer",
        ] {
            assert_eq!(prompt.contains(format!("agentType \"{agent_type}\"")), !child_agent);
        }
        assert_eq!(prompt.contains("still use a verifier"), !child_agent);
        assert_eq!(
            prompt.contains("goal, scope, completion criteria, and verification"),
            !child_agent
        );
    }
}

#[test]
fn pyrun_guideline_names_only_methods_whose_tool_is_active() {
    let guideline = |tools: &[&str]| {
        let prompt = build_system_prompt(&BuildSystemPromptOptions {
            selected_tools: Some(tools.iter().map(|tool| (*tool).to_owned()).collect()),
            ..options("/repo/project")
        })
        .unwrap()
        .to_utf8_lossy();
        prompt
            .lines()
            .find(|line| line.contains("Pi runtime bridge"))
            .map(str::to_owned)
    };
    let main = [
        "pyrun_eval",
        "spawn_agent",
        "list_agents",
        "wait_agent",
        "agent_viewer",
        "send_agent_message",
    ];
    // The text of a main session is part of its prompt cache.
    assert_eq!(
        guideline(&main).unwrap(),
        "- Use pi.agents.spawn(...), pi.agents.list(...), pi.agents.wait(), pi.agents.current(), pi.agents.select(agent_id) (non-interactive modes only; the user owns the TUI view), pi.messages.last(), pi.messages.enqueue(...), and pi.messages.send(...) for the supported Pi runtime bridge; pi.agents.wait() waits for any active agent and returns no agent output."
    );
    assert_eq!(
        guideline(&["pyrun_eval", "spawn_agent"]).unwrap(),
        "- Use pi.agents.spawn(...), pi.messages.last(), and pi.messages.enqueue(...) for the supported Pi runtime bridge."
    );
    assert_eq!(guideline(&["pyrun_eval"]), None);
}

#[test]
fn includes_tool_snippets_only_for_selected_tools() {
    let prompt = build_system_prompt(&BuildSystemPromptOptions {
        selected_tools: Some(vec!["read".to_owned(), "dynamic_tool".to_owned()]),
        tool_snippets: Some(HashMap::from([(
            "dynamic_tool".to_owned(),
            JsString::from("Run dynamic test behavior"),
        )])),
        ..options("/repo/project")
    })
    .unwrap();

    assert!(prompt.contains("- dynamic_tool: Run dynamic test behavior"));
    assert!(!prompt.contains("- read:"));
}
