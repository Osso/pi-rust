use super::{failed, output, text};
use pi_agent_core::AgentToolResult;
use pi_coding_agent::{
    core::{
        extensions::{ToolRenderContext, ToolRenderResultOptions},
        tools::render_utils::format_read_line_range,
    },
    modes::interactive::theme::{Theme, ThemeColor as C, get_markdown_theme},
};
use pi_js_compat::js_format;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::js_json::JsValue as Value;
use pi_tui::{
    Markdown, Spacer, Text,
    tui::{ComponentRef, Container, component},
};
fn txt(s: impl Into<JsString>) -> ComponentRef {
    component(Text::new(s, 0, 0))
}
fn preview(s: &JsString, n: usize) -> JsString {
    if s.len() > n {
        js_format!("{}...", s.slice(0, n))
    } else {
        s.clone()
    }
}

fn number(n: f64) -> JsString {
    JsString::from(pi_js_compat::number::js_number_to_string(n))
}
fn tokens(n: f64) -> JsString {
    if n < 1000.0 {
        number(n)
    } else if n < 10000.0 {
        js_format!("{}k", pi_js_compat::number::to_fixed(n / 1000.0, 1))
    } else if n < 1000000.0 {
        js_format!("{}k", number((n / 1000.0 + 0.5).floor()))
    } else {
        js_format!("{}M", pi_js_compat::number::to_fixed(n / 1000000.0, 1))
    }
}
fn usage(v: &JsValue, model: Option<&JsString>) -> JsString {
    let mut parts = vec![];
    let turns = v["turns"].as_f64().unwrap_or(0.0);
    if turns != 0.0 {
        parts.push(js_format!(
            "{} turn{}",
            number(turns),
            if turns > 1.0 { "s" } else { "" }
        ));
    }
    for (key, prefix) in [("input", "↑"), ("output", "↓"), ("cacheRead", "R"), ("cacheWrite", "W")] {
        let n = v[key].as_f64().unwrap_or(0.0);
        if n != 0.0 {
            parts.push(js_format!("{}{}", prefix, tokens(n)));
        }
    }
    let cost = v["cost"].as_f64().unwrap_or(0.0);
    if cost != 0.0 {
        parts.push(js_format!("${}", pi_js_compat::number::to_fixed(cost, 4)));
    }
    let context = v["contextTokens"].as_f64().unwrap_or(0.0);
    if context > 0.0 {
        parts.push(js_format!("ctx:{}", tokens(context)));
    }
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        parts.push(m.into());
    }
    JsString::join(parts, " ")
}
pub fn call(args: &Value, th: &Theme, _: &ToolRenderContext) -> ComponentRef {
    let scope = args["agentScope"]
        .as_string()
        .cloned()
        .unwrap_or_else(|| JsString::from("user"));
    for (key, label) in [("chain", "steps"), ("tasks", "tasks")] {
        let Some(items) = args[key].as_array().filter(|a| !a.is_empty()) else {
            continue;
        };
        return txt(render_group_call(key, label, items, &scope, th));
    }
    let agent = args["agent"]
        .as_string()
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| JsString::from("..."));
    let task = args["task"]
        .as_string()
        .filter(|s| !s.is_empty())
        .map_or_else(|| "...".into(), |s| preview(s, 60));
    txt(th.fg(C::ToolTitle, th.bold("subagent "))
        + &th.fg(C::Accent, agent)
        + &th.fg(C::Muted, &js_format!(" [{}]", scope))
        + &js_format!("\n  {}", th.fg(C::Dim, &task)))
}
fn render_group_call(key: &str, label: &str, items: &[Value], scope: &JsString, th: &Theme) -> JsString {
    let mode = if key == "chain" { "chain" } else { "parallel" };
    let mut s = th.fg(C::ToolTitle, th.bold("subagent "))
        + &th.fg(C::Accent, &js_format!("{} ({} {})", mode, items.len(), label))
        + &th.fg(C::Muted, &js_format!(" [{}]", scope));
    for (i, item) in items.iter().take(3).enumerate() {
        let task = if key == "chain" {
            text(&item["task"]).replace("{previous}", "").trim()
        } else {
            text(&item["task"])
        };
        s.push_str("\n  ");
        if key == "chain" {
            s.push_str(&(th.fg(C::Muted, &js_format!("{}.", i + 1)) + " "));
        }
        s.push_str(
            &(th.fg(C::Accent, text(&item["agent"]))
                + &th.fg(C::Dim, &js_format!(" {}", preview(&JsString::from(&task), 40)))),
        );
    }
    if items.len() > 3 {
        s.push_str(&js_format!(
            "\n  {}",
            th.fg(C::Muted, &js_format!("... +{} more", items.len() - 3))
        ));
    }
    s
}

fn items(r: &JsValue) -> Vec<Value> {
    r["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == pi_js_compat::js_json!("assistant"))
        .flat_map(|m| m["content"].as_array().into_iter().flatten())
        .filter(|p| p["type"] == pi_js_compat::js_json!("text") || p["type"] == pi_js_compat::js_json!("toolCall"))
        .cloned()
        .collect()
}
fn tool(p: &Value, th: &Theme) -> JsString {
    let name = text(&p["name"]);
    let a = &p["arguments"];
    let path = tool_path(&name, a);
    match name {
        name if name == "bash" => bash_tool(a, th),
        name if name == "read" => read_tool(a, th, &path),
        name if name == "write" => write_tool(a, th, &path),
        name if name == "edit" || name == "ls" => th.fg(C::Muted, &js_format!("{} ", name)) + &th.fg(C::Accent, &path),
        name if name == "find" => find_tool(a, th, &path),
        name if name == "grep" => {
            th.fg(C::Muted, "grep ")
                + &th.fg(C::Accent, &js_format!("/{}/", text(&a["pattern"])))
                + &th.fg(C::Dim, &js_format!(" in {}", path))
        }
        _ => other_tool(&name, a, th),
    }
}
fn bash_tool(a: &Value, th: &Theme) -> JsString {
    th.fg(C::Muted, "$ ")
        + &th.fg(
            C::ToolOutput,
            preview(
                &a["command"]
                    .as_string()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .unwrap_or_else(|| JsString::from("...")),
                60,
            ),
        )
}
fn read_tool(a: &Value, th: &Theme, path: &JsString) -> JsString {
    let mut s = th.fg(C::Muted, "read ") + &th.fg(C::Accent, path);
    let line_range = format_read_line_range(a.get("offset"), a.get("limit"));
    if !line_range.is_empty() {
        s.push_str(th.fg(C::Warning, &line_range));
    }
    s
}
fn write_tool(a: &Value, th: &Theme, path: &JsString) -> JsString {
    let n = text(&a["content"]).split('\n').count();
    let mut s = th.fg(C::Muted, "write ") + &th.fg(C::Accent, path);
    if n > 1 {
        s.push_str(th.fg(C::Dim, &js_format!(" ({} lines)", n)));
    }
    s
}
fn find_tool(a: &Value, th: &Theme, path: &JsString) -> JsString {
    th.fg(C::Muted, "find ")
        + &th.fg(
            C::Accent,
            a["pattern"]
                .as_string()
                .filter(|s| !s.is_empty())
                .unwrap_or(&JsString::from("*")),
        )
        + &th.fg(C::Dim, &js_format!(" in {}", path))
}
fn other_tool(name: &JsString, a: &Value, th: &Theme) -> JsString {
    th.fg(C::Accent, name)
        + &th.fg(
            C::Dim,
            &js_format!(
                " {}",
                preview(&JsString::from(pi_js_compat::js_json::stringify_lossless(a)), 50)
            ),
        )
}
fn tool_path(name: &JsString, a: &Value) -> JsString {
    let mut path = a["file_path"]
        .as_string()
        .filter(|s| !s.is_empty())
        .or_else(|| a["path"].as_string().filter(|s| !s.is_empty()))
        .cloned()
        .unwrap_or_else(|| {
            JsString::from(if name == "find" || name == "grep" || name == "ls" {
                "."
            } else {
                "..."
            })
        });
    if let Some(home) = std::env::var_os("HOME") {
        let home = JsString::from(home.to_str().expect("home directory must be UTF-8"));
        if path.starts_with(&home) {
            path = js_format!("~{}", path.slice(home.len(), path.len()));
        }
    }
    path
}

fn display(items: &[Value], limit: usize, expanded: bool, th: &Theme) -> JsString {
    let skip = items.len().saturating_sub(limit);
    let mut s = JsString::default();
    if skip > 0 {
        s.push_str(th.fg(C::Muted, &js_format!("... {} earlier items\n", skip)));
    }
    for item in &items[skip..] {
        if item["type"] == pi_js_compat::js_json!("text") {
            let t = text(&item["text"]);
            let t = if expanded {
                t
            } else {
                JsString::join(t.split('\n').take(3), "\n")
            };
            s.push_str(th.fg(C::ToolOutput, &t));
        } else {
            s.push_str(&(th.fg(C::Muted, "→ ") + &tool(item, th)));
        }
        s.push_str("\n");
    }
    s.trim_end()
}
fn spacer(c: &mut Container) {
    c.add_child(component(Spacer::new(1)));
}
fn expanded_output(c: &mut Container, r: &JsValue, th: &Theme, single: bool) {
    let display = items(r);
    let final_output = output(&r["messages"]);
    if single && display.is_empty() && final_output.is_empty() {
        c.add_child(txt(th.fg(C::Muted, "(no output)")));
        return;
    }
    for item in &display {
        if item["type"] == pi_js_compat::js_json!("toolCall") {
            c.add_child(txt(th.fg(C::Muted, "→ ") + &tool(item, th)));
        }
    }
    if !final_output.is_empty() {
        spacer(c);
        c.add_child(component(Markdown::new(
            final_output.trim(),
            0,
            0,
            get_markdown_theme(),
            None,
            Default::default(),
        )));
    }
}
fn aggregate(rs: &[Value]) -> Value {
    let mut v = pi_js_compat::js_json!({"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"cost":0,"turns":0});
    for r in rs {
        for key in ["input", "output", "cacheRead", "cacheWrite", "cost", "turns"] {
            v[key] = pi_js_compat::js_json!(v[key].as_f64().unwrap_or(0.0) + r["usage"][key].as_f64().unwrap_or(0.0));
        }
    }
    v
}
pub fn result(
    result: &AgentToolResult,
    options: &ToolRenderResultOptions,
    th: &Theme,
    _: &ToolRenderContext,
) -> ComponentRef {
    let fallback = || {
        txt(result
            .content
            .first()
            .and_then(|p| {
                if let pi_ai::types::TextOrImageContent::Text(t) = p {
                    Some(t.text.clone())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "(no output)".into()))
    };
    let Some(d) = &result.details else {
        return fallback();
    };
    let Some(rs) = d["results"].as_array().filter(|r| !r.is_empty()) else {
        return fallback();
    };
    if d["mode"] == pi_js_compat::js_json!("single") && rs.len() == 1 {
        return render_single_result(&rs[0], options, th);
    }
    let chain = d["mode"] == pi_js_compat::js_json!("chain");
    if !chain && d["mode"] != pi_js_compat::js_json!("parallel") {
        return fallback();
    }
    render_group_result(rs, chain, options, th)
}

fn render_single_result(r: &Value, options: &ToolRenderResultOptions, th: &Theme) -> ComponentRef {
    let error = failed(r);
    let icon = th.fg(if error { C::Error } else { C::Success }, if error { "✗" } else { "✓" });
    let mut header = icon
        + " "
        + &th.fg(C::ToolTitle, th.bold(text(&r["agent"])))
        + &th.fg(C::Muted, &js_format!(" ({})", text(&r["agentSource"])));
    if error && r["stopReason"].as_string().is_some_and(|s| !s.is_empty()) {
        header.push_str(&js_format!(
            " {}",
            th.fg(C::Error, &js_format!("[{}]", text(&r["stopReason"])))
        ));
    }
    let stats = usage(&r["usage"], r["model"].as_string());
    if options.expanded {
        return render_expanded_single(r, th, header, stats, error);
    }
    let display_items = items(r);
    if error && r["errorMessage"].as_string().is_some_and(|s| !s.is_empty()) {
        header.push_str(&js_format!(
            "\n{}",
            th.fg(C::Error, &js_format!("Error: {}", text(&r["errorMessage"])))
        ));
    } else if display_items.is_empty() {
        header.push_str(&js_format!("\n{}", th.fg(C::Muted, "(no output)")));
    } else {
        header.push_str(&js_format!("\n{}", display(&display_items, 10, false, th)));
        if display_items.len() > 10 {
            header.push_str(&js_format!("\n{}", th.fg(C::Muted, "(Ctrl+O to expand)")));
        }
    }
    if !stats.is_empty() {
        header.push_str(&js_format!("\n{}", th.fg(C::Dim, &stats)));
    }
    txt(header)
}

fn render_expanded_single(r: &Value, th: &Theme, header: JsString, stats: JsString, error: bool) -> ComponentRef {
    let mut c = Container::new();
    c.add_child(txt(header));
    if error && r["errorMessage"].as_string().is_some_and(|s| !s.is_empty()) {
        c.add_child(txt(th.fg(C::Error, &js_format!("Error: {}", text(&r["errorMessage"])))));
    }
    spacer(&mut c);
    c.add_child(txt(th.fg(C::Muted, "─── Task ───")));
    c.add_child(txt(th.fg(C::Dim, text(&r["task"]))));
    spacer(&mut c);
    c.add_child(txt(th.fg(C::Muted, "─── Output ───")));
    expanded_output(&mut c, r, th, true);
    if !stats.is_empty() {
        spacer(&mut c);
        c.add_child(txt(th.fg(C::Dim, &stats)));
    }
    component(c)
}

fn group_status_text(chain: bool, success: usize, fail: usize, running: usize, total: usize) -> JsString {
    if chain {
        js_format!("{}/{} steps", success, total)
    } else if running > 0 {
        js_format!("{}/{} done, {} running", success + fail, total, running)
    } else {
        js_format!("{}/{} tasks", success, total)
    }
}
fn render_group_result(rs: &[Value], chain: bool, options: &ToolRenderResultOptions, th: &Theme) -> ComponentRef {
    let running = if chain {
        0
    } else {
        rs.iter()
            .filter(|r| r["exitCode"] == pi_js_compat::js_json!(-1))
            .count()
    };
    let success = rs
        .iter()
        .filter(|r| {
            if chain {
                r["exitCode"] == pi_js_compat::js_json!(0)
            } else {
                r["exitCode"] != pi_js_compat::js_json!(-1) && !failed(r)
            }
        })
        .count();
    let fail = rs.len() - success - running;
    let (role, icon) = group_status_icon(chain, success, rs.len(), running, fail);
    let status = group_status_text(chain, success, fail, running, rs.len());
    let header = th.fg(role, icon)
        + " "
        + &th.fg(C::ToolTitle, th.bold(if chain { "chain " } else { "parallel " }))
        + &th.fg(C::Accent, &status);
    let stats = usage(&aggregate(rs), None);
    if options.expanded && running == 0 {
        return render_expanded_group(rs, chain, th, header, stats);
    }
    render_compact_group(rs, chain, running, options, th, header, stats)
}

fn group_status_icon(chain: bool, success: usize, total: usize, running: usize, fail: usize) -> (C, &'static str) {
    if chain {
        if success == total {
            (C::Success, "✓")
        } else {
            (C::Error, "✗")
        }
    } else if running > 0 {
        (C::Warning, "⏳")
    } else if fail > 0 {
        (C::Warning, "◐")
    } else {
        (C::Success, "✓")
    }
}

fn render_expanded_group(rs: &[Value], chain: bool, th: &Theme, header: JsString, stats: JsString) -> ComponentRef {
    let mut c = Container::new();
    c.add_child(txt(header));
    for r in rs {
        spacer(&mut c);
        let heading = group_heading(r, chain, th);
        c.add_child(txt(heading));
        c.add_child(txt(th.fg(C::Muted, "Task: ") + &th.fg(C::Dim, text(&r["task"]))));
        expanded_output(&mut c, r, th, false);
        let stats = usage(&r["usage"], r["model"].as_string());
        if !stats.is_empty() {
            c.add_child(txt(th.fg(C::Dim, &stats)));
        }
    }
    if !stats.is_empty() {
        spacer(&mut c);
        c.add_child(txt(th.fg(C::Dim, &js_format!("Total: {}", stats))));
    }
    component(c)
}

fn group_heading(r: &Value, chain: bool, th: &Theme) -> JsString {
    let ok = if chain {
        r["exitCode"] == pi_js_compat::js_json!(0)
    } else {
        !failed(r)
    };
    let icon = if !chain && r["exitCode"] == pi_js_compat::js_json!(-1) {
        th.fg(C::Warning, "⏳")
    } else {
        th.fg(if ok { C::Success } else { C::Error }, if ok { "✓" } else { "✗" })
    };
    let prefix = if chain {
        js_format!(
            "─── Step {}: ",
            pi_js_compat::js_json::to_js_string(&r["step"]).expect("step value converts to JS text")
        )
    } else {
        "─── ".into()
    };
    th.fg(C::Muted, &prefix) + &th.fg(C::Accent, text(&r["agent"])) + " " + &icon
}

fn render_compact_group(
    rs: &[Value],
    chain: bool,
    running: usize,
    options: &ToolRenderResultOptions,
    th: &Theme,
    header: JsString,
    stats: JsString,
) -> ComponentRef {
    let mut s = header;
    for r in rs {
        s.push_str(&js_format!("\n\n{}", group_heading(r, chain, th)));
        let display_items = items(r);
        if display_items.is_empty() {
            s.push_str(&js_format!(
                "\n{}",
                th.fg(
                    C::Muted,
                    if !chain && r["exitCode"] == pi_js_compat::js_json!(-1) {
                        "(running...)"
                    } else {
                        "(no output)"
                    }
                )
            ));
        } else {
            s.push_str(&js_format!("\n{}", display(&display_items, 5, options.expanded, th)));
        }
    }
    if running == 0 && !stats.is_empty() {
        s.push_str(&js_format!("\n\n{}", th.fg(C::Dim, &js_format!("Total: {}", stats))));
    }
    if chain || !options.expanded {
        s.push_str(&js_format!("\n{}", th.fg(C::Muted, "(Ctrl+O to expand)")));
    }
    txt(s)
}

#[cfg(test)]
mod tests {
    use super::tool;
    use pi_coding_agent::modes::interactive::theme::{ColorMode, load_theme_from_path};
    use pi_js_compat::js_json::{JsString, parse_lossless};

    #[test]
    fn read_line_range_uses_shared_formatter_for_numeric_strings() {
        let theme_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("theme/dark.json");
        let theme_path = theme_path.to_str().expect("fixture theme path must be UTF-8");
        let theme = load_theme_from_path(&JsString::from(theme_path), Some(ColorMode::Truecolor)).unwrap();
        let call =
            parse_lossless(r#"{"name":"read","arguments":{"path":"fixture.txt","offset":"2","limit":"3"}}"#).unwrap();

        let rendered = tool(&call, &theme).to_utf8().unwrap();

        assert!(rendered.contains(":2-4"), "{rendered}");
    }
}
