//! Opt-in minimal-mode example. Embed and register explicitly; never loaded by default.
use pi_ai::types::TextOrImageContent;
use pi_coding_agent::core::{
    extensions::*,
    tools::{self, ToolsOptions},
};
use pi_coding_agent::modes::interactive::theme::{Theme, ThemeColor};
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue as Value;
use pi_js_compat::number::js_number_to_string;
use std::{cell::RefCell, rc::Rc, sync::Arc};

const MINIMAL_TOOLS: [(&str, &str); 7] = [
    (
        "read",
        "Read the contents of a file. Supports text files and images (jpg, png, gif, webp). Images are sent as attachments. For text files, output is truncated to 2000 lines or 10KB (whichever is hit first). Use offset/limit for large files.",
    ),
    (
        "bash",
        "Execute a bash command in the current working directory. Returns stdout and stderr. Output is truncated to last 2000 lines or 10KB (whichever is hit first).",
    ),
    (
        "write",
        "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.",
    ),
    (
        "edit",
        "Edit a file by replacing exact text. The oldText must match exactly (including whitespace). Use this for precise, surgical edits.",
    ),
    (
        "find",
        "Find files by name pattern (glob). Searches recursively from the specified path. Output limited to 200 results.",
    ),
    (
        "grep",
        "Search file contents by regex pattern. Uses ripgrep for fast searching. Output limited to 200 matches.",
    ),
    (
        "ls",
        "List directory contents with file sizes. Shows files and directories with their sizes. Output limited to 500 entries.",
    ),
];

pub fn minimal_mode_extension(pi: &ExtensionApi) -> Result<(), HandlerError> {
    for (name, description) in MINIMAL_TOOLS {
        register_minimal_tool(pi, name, description)?;
    }
    Ok(())
}
fn register_minimal_tool(pi: &ExtensionApi, name: &'static str, description: &str) -> Result<(), HandlerError> {
    let kind = tools::ToolName::from_name(name).expect("built-in name");
    let mut definition = tools::create_tool_definition(kind, &JsString::from("."), ToolsOptions::default());
    definition.label = name.into();
    definition.description = description.into();
    definition.prompt_snippet = None;
    definition.prompt_guidelines = None;
    definition.prepare_arguments = None;
    definition.prepare_execution = None;
    definition.execution_mode = None;
    definition.execute = Arc::new(move |id, params, signal, update, ctx| {
        Box::pin(async move {
            let ctx = pi_coding_agent::core::extensions::types::require_extension_context(ctx)?;
            let tool = tools::create_tool_definition(kind, &ctx.cwd()?, ToolsOptions::default());
            (tool.execute)(id, params, signal, update, Some(ctx)).await
        })
    });
    definition.render_call = Some(Arc::new(move |args, theme, _| {
        Ok(text_component(render_call(name, args, theme)))
    }));
    definition.render_result = Some(Arc::new(move |result, options, theme, _| {
        let text = first_text(&result.content);
        Ok(text_component(render_result(
            name,
            text.as_ref(),
            options.expanded,
            theme,
        )))
    }));
    pi.register_tool(definition)?;
    Ok(())
}

fn first_text(content: &[TextOrImageContent]) -> Option<JsString> {
    content.iter().find_map(|c| match c {
        TextOrImageContent::Text(text) => Some(text.text.clone()),
        _ => None,
    })
}
fn text_component(text: JsString) -> pi_tui::tui::ComponentRef {
    Rc::new(RefCell::new(pi_tui::Text::new(text, 0, 0)))
}
fn string_arg(args: &Value, key: &str, default: &str) -> JsString {
    args[key]
        .as_string()
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| JsString::from(default))
}
fn shorten_path(path: impl Into<JsString>) -> JsString {
    let path = path.into();
    let home = std::env::var("HOME").unwrap_or_else(|error| panic!("HOME unavailable: {error}"));
    path.strip_prefix(&home)
        .map_or_else(|| path.clone(), |tail| js_format!("~{}", tail))
}
fn number_text(value: &Value) -> String {
    js_number_to_string(value.as_f64().expect("numeric tool parameter"))
}
fn render_call(name: &str, args: &Value, theme: &Theme) -> JsString {
    use ThemeColor::{Accent, ToolOutput, ToolTitle};
    if name == "bash" {
        return render_bash_call(args, theme);
    }
    let title = theme.fg(ToolTitle, theme.bold(name));
    let default = if ["find", "grep", "ls"].contains(&name) {
        "."
    } else {
        ""
    };
    let path = shorten_path(string_arg(args, "path", default));
    if name == "find" || name == "grep" {
        return render_search_call(name, args, theme, title, path);
    }
    let path_display = if path.is_empty() {
        theme.fg(ToolOutput, "...")
    } else {
        theme.fg(Accent, &path)
    };
    let mut output = js_format!("{} {}", title, path_display);
    append_call_details(&mut output, name, args, theme);
    output
}

fn render_bash_call(args: &Value, theme: &Theme) -> JsString {
    let command = string_arg(args, "command", "...");
    let suffix = if args["timeout"].as_f64().is_some_and(|n| n != 0.0) {
        theme.fg(
            ThemeColor::Muted,
            &js_format!(" (timeout {}s)", number_text(&args["timeout"])),
        )
    } else {
        JsString::default()
    };
    theme.fg(ThemeColor::ToolTitle, theme.bold(&js_format!("$ {}", command))) + &suffix
}

fn append_call_details(output: &mut JsString, name: &str, args: &Value, theme: &Theme) {
    use ThemeColor::{Muted, ToolOutput, Warning};
    match name {
        "read" => {
            let line_range = tools::render_utils::format_read_line_range(args.get("offset"), args.get("limit"));
            if !line_range.is_empty() {
                output.push_str(theme.fg(Warning, &line_range));
            }
        }
        "write" => {
            let count = args["content"]
                .as_string()
                .filter(|s| !s.is_empty())
                .map_or(0, |s| s.split('\n').count());
            if count > 0 {
                output.push_str(theme.fg(Muted, &js_format!(" ({} lines)", count)));
            }
        }
        "ls" => {
            if let Some(limit) = args.get("limit") {
                output.push_str(theme.fg(ToolOutput, &js_format!(" (limit {})", number_text(limit))));
            }
        }
        _ => {}
    }
}

fn render_search_call(name: &str, args: &Value, theme: &Theme, title: JsString, path: JsString) -> JsString {
    use ThemeColor::{Accent, ToolOutput};
    let pattern = string_arg(args, "pattern", "");
    let pattern = if name == "grep" {
        js_format!("/{}/", pattern)
    } else {
        pattern
    };
    let mut output = js_format!(
        "{} {}{}",
        title,
        theme.fg(Accent, &pattern),
        theme.fg(ToolOutput, &js_format!(" in {}", path))
    );
    if name == "grep"
        && let Some(glob) = args["glob"].as_string().filter(|s| !s.is_empty())
    {
        output.push_str(theme.fg(ToolOutput, &js_format!(" ({})", glob)));
    }
    if let Some(limit) = args.get("limit") {
        let limit = number_text(limit);
        let suffix = if name == "find" {
            js_format!(" (limit {})", limit)
        } else {
            js_format!(" limit {}", limit)
        };
        output.push_str(theme.fg(ToolOutput, &suffix));
    }
    output
}

fn render_result(name: &str, text: Option<&JsString>, expanded: bool, theme: &Theme) -> JsString {
    let Some(text) = text else {
        return JsString::default();
    };
    if !expanded {
        return render_result_count(name, text, theme);
    }
    if name == "write" {
        return if text.is_empty() {
            JsString::default()
        } else {
            js_format!("\n{}", theme.fg(ThemeColor::Error, text))
        };
    }
    if name == "edit" {
        return js_format!(
            "\n{}",
            theme.fg(
                if text.contains("Error") || text.contains("error") {
                    ThemeColor::Error
                } else {
                    ThemeColor::ToolOutput
                },
                text
            )
        );
    }
    let text = if name == "read" { text.clone() } else { text.trim() };
    js_format!(
        "\n{}",
        JsString::join(
            text.split('\n')
                .map(|line| theme.fg(ThemeColor::ToolOutput, line))
                .collect::<Vec<_>>(),
            "\n"
        )
    )
}

fn render_result_count(name: &str, text: &JsString, theme: &Theme) -> JsString {
    if let Some(unit) = match name {
        "find" => Some("files"),
        "grep" => Some("matches"),
        "ls" => Some("entries"),
        _ => None,
    } {
        let count = (text).trim().split('\n').filter(|line| !line.is_empty()).count();
        if count > 0 {
            return theme.fg(ThemeColor::Muted, &js_format!(" → {} {}", count, unit));
        }
    }
    JsString::default()
}

#[cfg(test)]
mod tests {
    use super::render_call;
    use pi_coding_agent::modes::interactive::theme::{ColorMode, load_theme_from_path};
    use pi_js_compat::js_json::{JsString, parse_lossless};

    #[test]
    fn read_line_range_uses_shared_formatter_for_numeric_strings() {
        let theme_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
        let theme_path = theme_path.to_str().expect("fixture theme path must be UTF-8");
        let theme = load_theme_from_path(&JsString::from(theme_path), Some(ColorMode::Truecolor)).unwrap();
        let args = parse_lossless(r#"{"path":"fixture.txt","offset":"2","limit":"3"}"#).unwrap();

        let rendered = render_call("read", &args, &theme).to_utf8().unwrap();

        assert!(rendered.contains(":2-4"), "{rendered}");
    }
}
