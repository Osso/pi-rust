//! Native Sketchy wrapper for the installed compact-scene engine and live viewer.

mod engine;
mod viewer;

use crate::core::extensions::{
    BoxFuture, ExecResult, ExtensionApi, ExtensionContext, ExtensionExecOptions, HandlerError, NotifyType,
    ToolDefinition, ToolExecute, require_extension_context,
};
use engine::{COMPACT_INSTRUCTIONS, COMPACT_SYNTAX, EDIT_SYNTAX, Engine, RenderResult};
use pi_agent_core::AgentToolResult;
use pi_ai::types::{TextContent, TextOrImageContent};
use pi_js_compat::{
    abort::AbortSignal,
    js_json::{self, JsValue},
    node_fs::{decode_node_path, node_fs_error},
    string::js_trim,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;
use viewer::Viewer;

const MISSING_DRAWING: &str = "There is no active drawing yet. Call sketch with the whole scene first.";
const NO_RENDERED_DIAGRAM: &str = "No Sketchy diagram rendered in this session yet.";
const BROWSER_TIMEOUT_MS: u64 = 15_000;

type Shared = Arc<Mutex<Sketchy>>;

pub fn extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    let shared = Arc::new(Mutex::new(Sketchy::new(export_directory()?)));
    register_draw_tool(pi, &shared, DrawMode::Sketch)?;
    register_draw_tool(pi, &shared, DrawMode::Edit)?;
    register_search_tool(pi, &shared)?;
    register_command(pi, &shared)?;
    pi.on_session_shutdown(
        move |_, _ctx: ExtensionContext| -> BoxFuture<'static, Result<Option<()>, HandlerError>> {
            let shared = shared.clone();
            Box::pin(async move {
                shared.lock().await.shutdown().await;
                Ok(None)
            })
        },
    )?;
    Ok(())
}

fn export_directory() -> Result<PathBuf, HandlerError> {
    let state = match pi_js_compat::process_env::get_native("XDG_STATE_HOME") {
        Some(path) => path,
        None => crate::utils::paths::node_join(pi_js_compat::node_os::homedir()?, ".local/state"),
    };
    let path = crate::utils::paths::node_join(state, "pi/sketchy");
    Ok(PathBuf::from(js_json::encode_node_utf8(&path)))
}

fn session_id(ctx: &ExtensionContext) -> Result<String, HandlerError> {
    let id = ctx.session_manager()?.get_session_id();
    id.to_utf8().map_err(|error| HandlerError::new(error.to_string()))
}

#[derive(Clone, Copy)]
enum DrawMode {
    Sketch,
    Edit,
}

impl DrawMode {
    fn field(self) -> &'static str {
        match self {
            Self::Sketch => "scene",
            Self::Edit => "changes",
        }
    }

    fn metadata(self) -> ToolMetadata {
        match self {
            Self::Sketch => ToolMetadata {
                name: "sketch",
                label: "Sketch",
                description: format!("{COMPACT_INSTRUCTIONS}\n\n{COMPACT_SYNTAX}"),
                snippet: "Draw an interactive hand-sketched diagram in a browser-cli tab.",
                guidelines: Some(vec![
                    "Use sketch and edit_sketch when the user asks for an architecture, flow, comparison, circuit, or explanatory diagram.".into(),
                    "When sketch succeeds, explain the key takeaway briefly in 2-4 sentences and include the viewer URL/file path instead of repeating the diagram as ASCII art.".into(),
                ]),
                field: self.field(),
                field_description: "Complete Sketchy scene in compact line syntax.",
            },
            Self::Edit => ToolMetadata {
                name: "edit_sketch",
                label: "Edit Sketch",
                description: EDIT_SYNTAX.to_owned(),
                snippet: "Modify the current Sketchy diagram incrementally.",
                guidelines: None,
                field: self.field(),
                field_description: "Line-by-line changes to the current Sketchy scene.",
            },
        }
    }
}

struct ToolMetadata {
    name: &'static str,
    label: &'static str,
    description: String,
    snippet: &'static str,
    guidelines: Option<Vec<js_json::JsString>>,
    field: &'static str,
    field_description: &'static str,
}

impl ToolMetadata {
    fn definition(self, execute: ToolExecute) -> ToolDefinition {
        ToolDefinition {
            name: self.name.into(),
            label: self.label.into(),
            description: self.description.into(),
            prompt_snippet: Some(self.snippet.into()),
            prompt_guidelines: self.guidelines,
            approval_required: None,
            approval_kind: None,
            parameters: json!({
                "type": "object",
                "required": [self.field],
                "properties": { (self.field): { "type": "string", "description": self.field_description } },
            }),
            render_shell: None,
            prepare_arguments: None,
            prepare_execution: None,
            execution_mode: None,
            execute,
            render_call: None,
            render_result: None,
        }
    }
}

fn register_draw_tool(pi: &ExtensionApi, shared: &Shared, mode: DrawMode) -> Result<(), HandlerError> {
    let api = pi.clone();
    let shared = shared.clone();
    pi.register_tool(mode.metadata().definition(Arc::new(move |_, params, signal, _, ctx| {
        let shared = shared.clone();
        let api = api.clone();
        Box::pin(async move {
            let ctx = require_extension_context(ctx)?;
            let input = string_parameter(&params, mode.field())?;
            let id = session_id(&ctx)?;
            shared.lock().await.draw(&api, &id, mode, &input, signal).await
        })
    })))
}

fn register_search_tool(pi: &ExtensionApi, shared: &Shared) -> Result<(), HandlerError> {
    let shared = shared.clone();
    let metadata = ToolMetadata {
        name: "sketch_search_parts",
        label: "Search Sketchy Parts",
        description: "Search Sketchy's electronic part library (boards, sensors, LEDs, displays). Pass an exact type to list its pins and variants.".into(),
        snippet: "Search Sketchy electronic part types and pin names.",
        guidelines: None,
        field: "query",
        field_description: "Part type or keywords, e.g. 'arduino-uno' or 'oled'.",
    };
    pi.register_tool(metadata.definition(Arc::new(move |_, params, _, _, _| {
        let shared = shared.clone();
        Box::pin(async move {
            let query = string_parameter(&params, "query")?;
            let output = shared
                .lock()
                .await
                .engine
                .search(js_trim(&query))
                .await
                .map_err(|error| HandlerError::new(error.message))?;
            text_result(output.text, &output.details)
        })
    })))
}

fn string_parameter(params: &JsValue, key: &str) -> Result<String, HandlerError> {
    params[key]
        .as_string()
        .ok_or_else(|| HandlerError::new(format!("Missing string parameter: {key}")))?
        .to_utf8()
        .map_err(|error| HandlerError::new(error.to_string()))
}

fn register_command(pi: &ExtensionApi, shared: &Shared) -> Result<(), HandlerError> {
    let api = pi.clone();
    let shared = shared.clone();
    pi.register_command(
        "sketchy",
        Some("Show or reopen the current Sketchy diagram tab".into()),
        None,
        Arc::new(move |_, ctx| {
            let shared = shared.clone();
            let api = api.clone();
            Box::pin(async move {
                let id = session_id(&ctx)?;
                let note = shared.lock().await.reopen(&api, &id).await?;
                ctx.ui()?.notify(&note.into(), Some(NotifyType::Info))?;
                Ok(())
            })
        }),
    )
    .map_err(HandlerError::new)
}

struct Sketchy {
    engine: Engine,
    export_dir: PathBuf,
    drawing: Drawing,
}

#[derive(Default)]
struct Drawing {
    scene: Option<Value>,
    layout: Option<Value>,
    file_path: Option<String>,
    viewer: Option<Result<Viewer, String>>,
}

impl Sketchy {
    fn new(export_dir: PathBuf) -> Self {
        Self {
            engine: Engine::new(),
            export_dir,
            drawing: Drawing::default(),
        }
    }

    async fn draw(
        &mut self,
        pi: &ExtensionApi,
        id: &str,
        mode: DrawMode,
        input: &str,
        signal: Option<AbortSignal>,
    ) -> Result<AgentToolResult, HandlerError> {
        let drawing = &mut self.drawing;
        let rendered = match mode {
            DrawMode::Sketch => self.engine.render(input, drawing.layout.as_ref()).await,
            DrawMode::Edit => {
                let scene = drawing
                    .scene
                    .as_ref()
                    .ok_or_else(|| HandlerError::new(MISSING_DRAWING))?;
                self.engine.patch(scene, drawing.layout.as_ref(), input).await
            }
        };
        let rendered = match rendered {
            Ok(rendered) => rendered,
            Err(error) => {
                if let Some(layout) = error.layout {
                    drawing.layout = Some(layout);
                }
                return Err(HandlerError::new(error.message));
            }
        };
        drawing.layout = Some(rendered.layout.clone());
        let result = drawing.publish(pi, id, &self.export_dir, &rendered, signal).await?;
        drawing.scene = Some(rendered.scene);
        Ok(result)
    }

    async fn reopen(&self, pi: &ExtensionApi, id: &str) -> Result<String, HandlerError> {
        let drawing = &self.drawing;
        let Some(viewer) = drawing.viewer.as_ref() else {
            return Ok(NO_RENDERED_DIAGRAM.into());
        };
        let viewer = viewer.as_ref().map_err(|error| HandlerError::new(error.clone()))?;
        let note = ensure_browser_tab(pi, viewer, id, true, None).await;
        Ok(match &drawing.file_path {
            Some(path) => format!("{note}\nFile: {path}"),
            None => note,
        })
    }

    async fn shutdown(&mut self) {
        if let Some(Ok(viewer)) = self.drawing.viewer.take() {
            viewer.close().await;
        }
        self.engine.close().await;
    }
}

impl Drawing {
    async fn publish(
        &mut self,
        pi: &ExtensionApi,
        id: &str,
        export_dir: &Path,
        rendered: &RenderResult,
        signal: Option<AbortSignal>,
    ) -> Result<AgentToolResult, HandlerError> {
        let path = write_export(export_dir, id, &rendered.html).await?;
        self.file_path = Some(path.clone());
        let viewer = self.start_viewer().await?;
        let had_client = viewer.has_connected_client();
        viewer.publish(&rendered.html);
        let browser_note = ensure_browser_tab(pi, viewer, id, !had_client, signal).await;
        render_result(rendered, &browser_note, viewer.url(), &path)
    }

    async fn start_viewer(&mut self) -> Result<&Viewer, HandlerError> {
        if self.viewer.is_none() {
            self.viewer = Some(Viewer::start().await.map_err(|error| error.to_string()));
        }
        self.viewer
            .as_ref()
            .expect("viewer start result recorded")
            .as_ref()
            .map_err(|error| HandlerError::new(error.clone()))
    }
}

async fn write_export(export_dir: &Path, id: &str, html: &str) -> Result<String, HandlerError> {
    tokio::fs::create_dir_all(export_dir).await.map_err(|error| {
        HandlerError::new(node_fs_error(
            &error,
            "mkdir",
            &decode_node_path(export_dir.as_os_str()),
        ))
    })?;
    let filename = if id.is_empty() { "sketch" } else { id };
    let path = crate::utils::paths::node_join(decode_node_path(export_dir.as_os_str()), format!("{filename}.html"));
    tokio::fs::write(js_json::encode_node_utf8(&path), html)
        .await
        .map_err(|error| HandlerError::new(node_fs_error(&error, "open", &path)))?;
    Ok(js_json::encode_node_utf8(&path))
}

async fn ensure_browser_tab(
    pi: &ExtensionApi,
    viewer: &Viewer,
    id: &str,
    force_open: bool,
    signal: Option<AbortSignal>,
) -> String {
    let session = if id.is_empty() { "default" } else { id };
    let tab = format!("{session}:sketchy");
    let url = viewer.url();
    if !force_open && viewer.has_connected_client() {
        return format!("Updated live in browser-cli tab ({tab}): {url}");
    }
    let output = pi
        .exec(
            "browser-cli".into(),
            vec!["--session".into(), tab.clone(), "open".into(), url.into()],
            Some(ExtensionExecOptions {
                signal,
                timeout: Some(BROWSER_TIMEOUT_MS),
                cwd: None,
            }),
        )
        .await;
    browser_note(output, &tab, url)
}

fn browser_note(output: Result<ExecResult, String>, tab: &str, url: &str) -> String {
    let result = match output {
        Ok(result) => result,
        Err(error) => return format!("browser-cli unavailable ({error}). Open manually: {url}"),
    };
    if result.code == 0 {
        return format!("Opened in browser-cli tab ({tab}): {url}");
    }
    let detail = [js_trim(&result.stderr), js_trim(&result.stdout)]
        .into_iter()
        .find(|text| !text.is_empty());
    let detail = detail
        .map(str::to_owned)
        .unwrap_or_else(|| format!("exit code {}", result.code));
    format!("browser-cli open failed ({detail}). Open manually: {url}")
}

fn render_result(
    rendered: &RenderResult,
    browser_note: &str,
    url: &str,
    path: &str,
) -> Result<AgentToolResult, HandlerError> {
    let title = rendered
        .title
        .as_deref()
        .filter(|title| !title.is_empty())
        .map(|title| format!(" \"{title}\""))
        .unwrap_or_default();
    let steps = if rendered.steps > 0 {
        " with step navigation"
    } else {
        ""
    };
    let issues = &rendered.issues[..rendered.issues.len().min(6)];
    let issue_note = if issues.is_empty() {
        String::new()
    } else {
        format!(
            "\nSketchy noticed: {}. Fix with edit_sketch if that spoils the picture.",
            issues.join("; ")
        )
    };
    let text = format!(
        "Rendered{title}: {}{steps}.\n{browser_note}\nSaved standalone HTML: {path}{issue_note}",
        rendered.summary
    );
    let mut details = json!({"summary": rendered.summary, "url": url, "filePath": path });
    if let Some(title) = &rendered.title {
        details["title"] = json!(title);
    }
    details["steps"] = json!(rendered.steps);
    details["issues"] = json!(issues);
    text_result(text, &details)
}

fn text_result(text: String, details: &Value) -> Result<AgentToolResult, HandlerError> {
    Ok(AgentToolResult {
        content: vec![TextOrImageContent::Text(TextContent::new(text))],
        details: Some(js_json::to_value(details).map_err(|error| HandlerError::new(error.to_string()))?),
        is_error: None,
        terminate: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_bytes_follow_typebox_object() {
        let metadata = DrawMode::Sketch.metadata();
        let definition = metadata.definition(Arc::new(|_, _, _, _, _| {
            Box::pin(async { Err(HandlerError::new("Unused test tool")) })
        }));
        assert_eq!(
            definition.parameters.to_string(),
            r#"{"type":"object","required":["scene"],"properties":{"scene":{"type":"string","description":"Complete Sketchy scene in compact line syntax."}}}"#
        );
    }

    #[test]
    fn result_details_and_visible_render_text_follow_installed_wrapper() {
        let rendered = RenderResult {
            scene: json!({}),
            layout: json!({}),
            html: "<html/>".into(),
            title: Some("Example".into()),
            summary: "2 nodes, 1 edge, 1 step".into(),
            steps: 1,
            issues: vec!["An issue".into(), "A second issue".into()],
        };
        let result = render_result(&rendered, "Browser note", "http://127.0.0.1:1/", "/test/example.html").unwrap();
        assert_eq!(
            result.details.unwrap(),
            js_json::to_value(&json!({
                "summary": "2 nodes, 1 edge, 1 step", "url": "http://127.0.0.1:1/",
                "filePath": "/test/example.html", "title": "Example", "steps": 1,
                "issues": ["An issue", "A second issue"]
            }))
            .unwrap()
        );
        let TextOrImageContent::Text(content) = &result.content[0] else {
            panic!("expected text");
        };
        assert_eq!(
            content.text,
            "Rendered \"Example\": 2 nodes, 1 edge, 1 step with step navigation.\nBrowser note\nSaved standalone HTML: /test/example.html\nSketchy noticed: An issue; A second issue. Fix with edit_sketch if that spoils the picture."
        );
    }

    #[tokio::test]
    async fn exports_unchanged_standalone_html_to_each_session_file() {
        let directory = tempfile::tempdir().unwrap();
        let export_dir = directory.path().join("pi/sketchy");
        let first = write_export(&export_dir, "session-a", "<body>first</body>")
            .await
            .unwrap();
        let second = write_export(&export_dir, "session-b", "<body>second</body>")
            .await
            .unwrap();
        let updated = write_export(&export_dir, "session-a", "<body>updated</body>")
            .await
            .unwrap();
        let fallback = write_export(&export_dir, "", "<body>fallback</body>").await.unwrap();
        assert_eq!(first, export_dir.join("session-a.html").to_string_lossy());
        assert_eq!(second, export_dir.join("session-b.html").to_string_lossy());
        assert_eq!(fallback, export_dir.join("sketch.html").to_string_lossy());
        assert_eq!(first, updated);
        assert_eq!(tokio::fs::read_to_string(first).await.unwrap(), "<body>updated</body>");
        assert_eq!(tokio::fs::read_to_string(second).await.unwrap(), "<body>second</body>");
        assert_eq!(
            tokio::fs::read_to_string(fallback).await.unwrap(),
            "<body>fallback</body>"
        );
    }

    #[test]
    fn browser_failure_notes_select_stderr_stdout_or_exit_code() {
        let result = |stdout: &str, stderr: &str, code| {
            Ok(ExecResult {
                stdout: stdout.into(),
                stderr: stderr.into(),
                code,
                killed: false,
            })
        };
        let url = "http://127.0.0.1:1/";
        let tab = "abc:sketchy";
        assert_eq!(
            browser_note(result("ignored", "  refused\n", 2), tab, url),
            format!("browser-cli open failed (refused). Open manually: {url}")
        );
        assert_eq!(
            browser_note(result("refused", "", 2), tab, url),
            format!("browser-cli open failed (refused). Open manually: {url}")
        );
        assert_eq!(
            browser_note(result("", "", 2), tab, url),
            format!("browser-cli open failed (exit code 2). Open manually: {url}")
        );
        assert_eq!(
            browser_note(Err("unavailable".into()), tab, url),
            format!("browser-cli unavailable (unavailable). Open manually: {url}")
        );
        assert_eq!(
            browser_note(result("", "", 0), tab, url),
            format!("Opened in browser-cli tab ({tab}): {url}")
        );
    }
}
