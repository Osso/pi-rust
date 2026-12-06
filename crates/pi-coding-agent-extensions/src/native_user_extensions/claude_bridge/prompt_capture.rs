//! Prompt captures never forward Pi's harness.
use crate::core::skills::{Skill, format_skills_for_prompt};
use crate::core::system_prompt::{BuildSystemPromptOptions, ContextFile};
use indexmap::IndexMap;
use pi_js_compat::callback_error::CallbackError;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

type CaptureRef = Arc<Mutex<Capture>>;

#[derive(Clone, Default)]
struct CaptureInput {
    custom: Option<JsString>,
    append: Option<JsString>,
    context_files: Vec<ContextFile>,
    skills: Vec<Skill>,
    sections: JsObject,
}

#[derive(Clone)]
struct Edge {
    start: usize,
    end: usize,
    parent: CaptureRef,
}

#[derive(Clone)]
struct Capture {
    prompt: JsString,
    input: CaptureInput,
    source: Option<String>,
    inherited: Vec<Edge>,
}

#[derive(Default)]
pub struct PromptCaptures {
    captures: IndexMap<JsString, CaptureRef>,
    pub(super) diagnose_logs: Option<Result<super::logging::Logs, CallbackError>>,
}

pub(super) fn shared_captures(logs: Result<super::logging::Logs, CallbackError>) -> Arc<Mutex<PromptCaptures>> {
    static CAPTURES: OnceLock<Arc<Mutex<PromptCaptures>>> = OnceLock::new();
    CAPTURES
        .get_or_init(|| {
            Arc::new(Mutex::new(PromptCaptures {
                diagnose_logs: Some(logs),
                ..Default::default()
            }))
        })
        .clone()
}

// Store rules content in the capture sections under user_rules.
fn capture_input(options: &BuildSystemPromptOptions) -> CaptureInput {
    let mut sections = JsObject::new();
    if let Some(rules) = &options.rules_content {
        sections.insert("user_rules".into(), JsValue::String(rules.clone()));
    }
    let has_read = options
        .selected_tools
        .as_ref()
        .is_none_or(|tools| tools.iter().any(|v| v == "read"));
    CaptureInput {
        custom: options.custom_prompt.clone(),
        append: options.append_system_prompt.clone(),
        context_files: options.context_files.clone().unwrap_or_default(),
        skills: if has_read {
            options.skills.clone().unwrap_or_default()
        } else {
            Vec::new()
        },
        sections,
    }
}

fn snapshot(node: &CaptureRef) -> Capture {
    node.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

impl PromptCaptures {
    pub(super) fn debug_context_file_count(&mut self, prompt: Option<&JsString>) -> Result<usize, CallbackError> {
        Ok(self
            .resolve(prompt)?
            .map_or(0, |node| snapshot(&node).input.context_files.len()))
    }
    pub fn known_count(&self) -> usize {
        self.captures.len()
    }
    pub fn record(&mut self, prompt: &JsString, options: &BuildSystemPromptOptions, source: &str) {
        if prompt.is_empty() {
            return;
        }
        let input = capture_input(options);
        let existing = self.captures.get(prompt).cloned();
        let inherited = if existing
            .as_ref()
            .is_some_and(|node| snapshot(node).input.custom == input.custom)
        {
            existing
                .as_ref()
                .map(|node| snapshot(node).inherited)
                .unwrap_or_default()
        } else {
            self.find_inherited(prompt, input.custom.as_ref())
        };
        let capture = Capture {
            prompt: prompt.clone(),
            input,
            source: Some(source.to_owned()),
            inherited,
        };
        let node = if let Some(node) = existing {
            *node.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = capture;
            node
        } else {
            Arc::new(Mutex::new(capture))
        };
        self.touch(prompt, node);
    }

    pub fn project(
        &mut self,
        prompt: Option<&JsString>,
        has_read_tool: bool,
    ) -> Result<Option<JsString>, CallbackError> {
        let Some(node) = self.resolve(prompt)? else {
            return Ok(None);
        };
        project_capture(&node, has_read_tool, &mut HashSet::new())
    }

    fn touch(&mut self, prompt: &JsString, node: CaptureRef) {
        self.captures.shift_remove(prompt);
        self.captures.insert(prompt.clone(), node);
        while self.captures.len() > 256 {
            self.captures.shift_remove_index(0);
        }
    }

    fn resolve(&mut self, prompt: Option<&JsString>) -> Result<Option<CaptureRef>, CallbackError> {
        let Some(prompt) = prompt.filter(|p| !p.is_empty()) else {
            return Ok(None);
        };
        let exact = self.captures.get(prompt).cloned().or_else(|| {
            self.reachable()
                .into_iter()
                .find(|node| snapshot(node).prompt == *prompt)
        });
        if let Some(node) = exact {
            self.touch(prompt, node.clone());
            return Ok(Some(node));
        }
        let inherited = self.find_inherited(prompt, Some(prompt));
        if inherited.is_empty() {
            return Err(self.unresolved_error(prompt)?);
        }
        Ok(Some(Arc::new(Mutex::new(Capture {
            prompt: prompt.clone(),
            input: CaptureInput {
                custom: Some(prompt.clone()),
                ..Default::default()
            },
            source: None,
            inherited,
        }))))
    }

    fn reachable(&self) -> Vec<CaptureRef> {
        let mut nodes = Vec::new();
        let mut visited = HashSet::new();
        let mut stack: Vec<_> = self.captures.values().rev().cloned().collect();
        while let Some(node) = stack.pop() {
            if !visited.insert(Arc::as_ptr(&node) as usize) {
                continue;
            }
            stack.extend(snapshot(&node).inherited.iter().rev().map(|edge| edge.parent.clone()));
            nodes.push(node);
        }
        nodes
    }

    fn find_inherited(&self, prompt: &JsString, custom: Option<&JsString>) -> Vec<Edge> {
        let Some(custom) = custom.filter(|c| !c.is_empty()) else {
            return Vec::new();
        };
        let mut candidates = Vec::new();
        for node in self.reachable() {
            let key = snapshot(&node).prompt;
            if key == *prompt || key.is_empty() {
                continue;
            }
            let mut cursor = 0;
            while let Some(start) = custom.find_from(&key, cursor) {
                let end = start + key.len();
                candidates.push(Edge {
                    start,
                    end,
                    parent: node.clone(),
                });
                cursor = end;
            }
        }
        candidates.sort_by(|a, b| (b.end - b.start).cmp(&(a.end - a.start)).then(a.start.cmp(&b.start)));
        let mut selected: Vec<Edge> = Vec::new();
        for candidate in candidates {
            if !selected
                .iter()
                .any(|e| candidate.start < e.end && candidate.end > e.start)
            {
                selected.push(candidate);
            }
        }
        selected.sort_by_key(|edge| edge.start);
        selected
    }

    fn unresolved_error(&self, prompt: &JsString) -> Result<CallbackError, CallbackError> {
        let matches: Vec<_> = self
            .captures
            .iter()
            .map(|(key, node)| {
                let prefix = key
                    .units()
                    .iter()
                    .zip(prompt.units())
                    .take_while(|(a, b)| a == b)
                    .count();
                (key, snapshot(node), prefix)
            })
            .collect();
        let shared = matches.iter().map(|(_, _, prefix)| *prefix).max().unwrap_or(0);
        let best: Vec<_> = matches.iter().filter(|(_, _, prefix)| *prefix == shared).collect();
        if let Some(logs) = &self.diagnose_logs {
            logs.as_ref()
                .map_err(std::clone::Clone::clone)?
                .debug(pi_js_compat::js_format!(
                    "prompt-capture: no match for {}-char system prompt. {} known keys={}",
                    prompt.len(),
                    best.first().map_or_else(
                        || "no known captures to compare against.".into(),
                        |(key, _, prefix)| pi_js_compat::js_format!(
                            "closest known ({}-char) shares its first {} chars and diverges at offset {}: {}",
                            key.len(),
                            prefix,
                            prefix,
                            pi_js_compat::js_json::stringify_lossless(&JsValue::String(prompt.slice(
                                pi_js_compat::number::js_slice_index(*prefix as f64 - 40.0, prompt.len()),
                                (*prefix + 60).min(prompt.len())
                            )))
                        )
                    ),
                    best.len()
                ))?;
        }
        if let Some((key, node, _)) = best
            .iter()
            .find(|(key, _, prefix)| *prefix == prompt.len() && key.len() > prompt.len())
        {
            return Ok(CallbackError::new(format!(
                "prompt-capture: this {}-char prompt is the {}-char capture recorded at {} with its final {} chars missing. That shape matches pi#5581: an extension-triggered idle turn (sendMessage with triggerTurn) skips before_agent_start, so the prompt lacks that turn's extension additions. The turn fails; the next user-typed turn resolves normally. Workaround: when idle, send a user message instead of triggerTurn.",
                prompt.len(),
                key.len(),
                node.source.as_deref().unwrap_or("an unknown boundary"),
                key.len() - prompt.len()
            )));
        }
        let offset = best.first().map_or("?".to_owned(), |(_, _, prefix)| prefix.to_string());
        let length = best.first().map_or(0, |(key, _, _)| key.len());
        let source = best
            .first()
            .and_then(|(_, node, _)| node.source.as_ref())
            .map(|s| format!(", last recorded at {s}"))
            .unwrap_or_default();
        Ok(CallbackError::new(format!(
            "prompt-capture: no capture for this {}-char system prompt, and it embeds none of the {} known. Closest known match diverges at offset {} ({}-char key{}). Claude Code would receive none of this turn's context files, skills or custom instructions. When the divergence sits at a section's opening tag, the capture and this prompt disagree about that section — pi's mcp_servers since pi 0.99.2, or one an extension added. Otherwise an extension loaded after claude-bridge rewrote the system prompt from before_agent_start — one that wraps it is fine, one that rebuilds or strips it leaves nothing to match — or pi rebuilt the prompt outside before_agent_start (a late-registered tool or fresh resource discovery).",
            prompt.len(),
            self.captures.len(),
            offset,
            length,
            source
        )))
    }
}

fn collect_skills(
    node: &CaptureRef,
    seen: &mut HashSet<JsString>,
    visiting: &mut HashSet<usize>,
) -> Result<Vec<Skill>, CallbackError> {
    let key = Arc::as_ptr(node) as usize;
    if !visiting.insert(key) {
        return Err(CallbackError::new("Cyclic prompt inheritance"));
    }
    let capture = snapshot(node);
    let mut skills = Vec::new();
    for edge in &capture.inherited {
        skills.extend(collect_skills(&edge.parent, seen, visiting)?);
    }
    for skill in capture.input.skills {
        if !skill.disable_model_invocation && seen.insert(skill.file_path.clone()) {
            skills.push(skill);
        }
    }
    visiting.remove(&key);
    Ok(skills)
}

fn render_skills(skills: &[Skill], has_read_tool: bool) -> Option<JsString> {
    if !has_read_tool {
        return None;
    }
    let text = format_skills_for_prompt(skills).trim();
    if text.is_empty() {
        return None;
    }
    let mut text = text;
    let pattern: JsString = "Use the read tool to load a skill's file".into();
    if let Some(index) = text.find(pattern.clone()) {
        let end = index + pattern.len();
        text.replace_range(
            index..end,
            "Use the read tool (mcp__custom-tools__read) to load a skill's file",
        );
    }
    Some(text)
}

fn project_capture(
    node: &CaptureRef,
    has_read_tool: bool,
    visiting: &mut HashSet<usize>,
) -> Result<Option<JsString>, CallbackError> {
    let key = Arc::as_ptr(node) as usize;
    if !visiting.insert(key) {
        return Err(CallbackError::new("Cyclic prompt inheritance"));
    }
    let capture = snapshot(node);
    let mut seen = HashSet::new();
    for edge in &capture.inherited {
        collect_skills(&edge.parent, &mut seen, &mut HashSet::new())?;
    }
    let own_skills: Vec<_> = capture
        .input
        .skills
        .iter()
        .filter(|s| !s.disable_model_invocation && seen.insert(s.file_path.clone()))
        .cloned()
        .collect();
    let mut parts = Vec::new();
    if let Some(context) = project_context(&capture.input.context_files) {
        parts.push(("the project context block".to_owned(), context));
    }
    if let Some(skills) = render_skills(&own_skills, has_read_tool) {
        parts.push(("the skills block".to_owned(), skills));
    }
    if let Some(custom) = project_custom(&capture, has_read_tool, visiting)? {
        parts.push(("the custom prompt".to_owned(), custom));
    }
    if let Some(append) = &capture.input.append
        && !append.is_empty()
    {
        parts.push(("the appended instructions".to_owned(), append.clone()));
    }
    for (name, content) in &capture.input.sections {
        if let Some(content) = content.as_string().filter(|v| !v.is_empty()) {
            parts.push((
                pi_js_compat::js_json::encode_node_utf8(&pi_js_compat::js_format!("the {} section", name)),
                pi_js_compat::js_format!("<{}>\n{}\n</{}>", name, content, name),
            ));
        }
    }
    assert_sendable(&parts, &capture)?;
    visiting.remove(&key);
    Ok((!parts.is_empty()).then(|| JsString::join(parts.into_iter().map(|(_, text)| text), "\n\n")))
}

fn project_custom(
    capture: &Capture,
    has_read_tool: bool,
    visiting: &mut HashSet<usize>,
) -> Result<Option<JsString>, CallbackError> {
    let Some(custom) = capture.input.custom.as_ref().filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    let mut result = JsString::default();
    let mut cursor = 0;
    for edge in &capture.inherited {
        result.push_str(custom.slice(cursor, edge.start));
        if let Some(parent) = project_capture(&edge.parent, has_read_tool, visiting)? {
            result.push_str(parent);
        }
        cursor = edge.end;
    }
    result.push_str(custom.slice(cursor, custom.len()));
    Ok((!result.is_empty()).then_some(result))
}

fn project_context(files: &[ContextFile]) -> Option<JsString> {
    if files.is_empty() {
        return None;
    }
    let mut prompt = JsString::from("<project_context>\n\nProject-specific instructions and guidelines:\n\n");
    for file in files {
        prompt.push_str(pi_js_compat::js_format!(
            "<project_instructions path=\"{}\">\n{}\n</project_instructions>\n\n",
            file.path,
            file.content
        ));
    }
    prompt.push_str("</project_context>");
    Some(prompt)
}

fn assert_sendable(parts: &[(String, JsString)], capture: &Capture) -> Result<(), CallbackError> {
    const PREAMBLE: &str = "You are an expert coding assistant operating inside pi";
    let mut findings = Vec::new();
    for (label, text) in parts {
        let mut cursor = 0;
        while let Some(offset) = text.find_from(PREAMBLE, cursor) {
            if offset == 0 || text.units()[offset - 1] == u16::from(b'\n') {
                findings.push(format!(
                    "pi's preamble (\"{PREAMBLE}\") in {label}, at offset {offset} of {} chars",
                    text.len()
                ));
                break;
            }
            cursor = offset + PREAMBLE.len();
        }
        if text.contains("docs/custom-provider.md") && text.contains("docs/packages.md") {
            findings.push(format!("docs/custom-provider.md and docs/packages.md in {label}"));
        }
    }
    if findings.is_empty() {
        return Ok(());
    }
    let log_path = std::env::var("CLAUDE_BRIDGE_DEBUG_PATH")
        .ok()
        .filter(|s| !s.is_empty())
        .map(JsString::from)
        .map_or_else(
            || {
                crate::config::get_agent_dir()
                    .map(|dir| pi_js_compat::js_format!("{}/claude-bridge.log", dir))
                    .map_err(|error| CallbackError::new(error.to_string()))
            },
            Ok,
        )?;
    let mut lines = vec![
        "prompt-capture: refusing to send this prompt. Claude Code's Anthropic path reads a request".into(),
        "  carrying pi's harness, or the phrase pair its subscription gate rejects, as a third-party".into(),
        "  app: it fails with 400 or is billed as extra usage.".into(),
    ];
    lines.extend(
        findings
            .into_iter()
            .map(|finding| JsString::from(format!("  Found: {finding}."))),
    );
    lines.push(
        format!(
            "  Capture: {}, {} inherited capture(s) substituted.",
            capture.source.as_deref().unwrap_or("unknown"),
            capture.inherited.len()
        )
        .into(),
    );
    lines.extend([
        "  If this came from an inherited pi prompt, see README \"Compatibility with other extensions\".".into(),
        "  If it is your own text, reword or remove it. CLAUDE_BRIDGE_DEBUG=1 writes the full prompt to".into(),
        pi_js_compat::js_format!("  {}.", log_path),
    ]);
    Err(CallbackError::new(JsString::join(lines, "\n")))
}

#[cfg(test)]
mod tests {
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
        let parent =
            JsString::from("You are an expert coding assistant operating inside pi\nA complete parent's prompt");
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
}
