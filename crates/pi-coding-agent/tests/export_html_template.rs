use std::io::Write;
use std::process::{Command, Stdio};

use pi_js_compat::base64::btoa;
use serde_json::{Value, json};

const RENDER_SCRIPT: &str = r"
const fs = require('node:fs');
const vm = require('node:vm');
const path = require('node:path');
const templateJs = fs.readFileSync(process.argv[1], 'utf8');
const marked = require(path.join(path.dirname(process.argv[1]), 'vendor/marked.min.js'));
const sessionDataBase64 = fs.readFileSync(0, 'utf8');
const html = [];
const node = () => new Proxy(() => {}, {
  get: (_target, property) => {
    if (property === Symbol.toPrimitive) return () => '';
    if (property === 'length') return 0;
    if (property === Symbol.iterator) return [][Symbol.iterator];
    if (property === 'then') return undefined;
    return node();
  },
  set: (_target, property, value) => {
    if (property === 'innerHTML' && typeof value === 'string') html.push(value);
    return true;
  },
  apply: () => node(),
});
const document = new Proxy({}, {
  get: (_target, property) => {
    if (property === 'getElementById') {
      return (id) => id === 'session-data' ? { textContent: sessionDataBase64 } : node();
    }
    if (property === 'querySelector') {
      return (selector) => selector.startsWith('meta') ? null : node();
    }
    return node();
  },
});
const window = new Proxy({ location: { search: '', hash: '' } }, {
  get: (target, property) => property in target ? target[property] : node(),
});
vm.runInNewContext(templateJs, {
  document, window,
  atob: (value) => Buffer.from(value, 'base64').toString('binary'),
  TextDecoder, URLSearchParams, Map, Set, JSON, console,
  setTimeout: () => 0, clearTimeout: () => {}, requestAnimationFrame: () => 0,
  getComputedStyle: () => node(), matchMedia: () => node(), addEventListener: () => {},
  marked,
  hljs: node(), localStorage: node(),
  navigator: node(), history: node(),
});
process.stdout.write(html.join('\n'));
";

const TREE_SCRIPT: &str = r"
const fs = require('node:fs');
const vm = require('node:vm');
const templateJs = fs.readFileSync(process.argv[1], 'utf8');
const sessionDataBase64 = fs.readFileSync(0, 'utf8');
const data = JSON.parse(new TextDecoder('utf-8').decode(Buffer.from(sessionDataBase64, 'base64')));
const leafId = data.entries[data.entries.length - 1].id;
const api = vm.runInNewContext(templateJs.replace(
  'let treeNodeMap = null;',
  'let treeNodeMap = null; return { buildTree, buildActivePathIds, flattenTree, findNewestLeaf, getPath };',
), {
  atob: (value) => Buffer.from(value, 'base64').toString('binary'),
  TextDecoder, URLSearchParams,
  document: new Proxy({}, {
    get: (_target, property) => {
      if (property === 'getElementById') return () => ({ textContent: sessionDataBase64 });
      if (property === 'querySelector') return () => null;
      return () => {};
    },
  }),
  window: { location: { search: '' } },
});
const tree = api.buildTree();
const flat = api.flattenTree(tree, api.buildActivePathIds(leafId));
const path = api.getPath(leafId);
process.stdout.write(JSON.stringify({
  roots: tree.length,
  flattened: flat.length,
  newestLeaf: api.findNewestLeaf('e0'),
  pathLength: path.length,
  pathStart: path[0]?.id,
  pathEnd: path[path.length - 1]?.id,
}));
";

fn template_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../pi-coding-agent-tools/src/core/export_html/templates/template.js")
}

fn run_template(script: &str, session_data: &Value) -> String {
    let json = serde_json::to_vec(session_data).expect("serialize session data");
    let encoded = btoa(&json);
    let mut child = Command::new("node")
        .arg("-e")
        .arg(script)
        .arg(template_path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("Node is available for the HTML template behavior tests");
    child
        .stdin
        .take()
        .expect("Node stdin is piped")
        .write_all(encoded.as_bytes())
        .expect("send session data to Node");
    let output = child.wait_with_output().expect("wait for Node template process");
    let stderr = String::from_utf8(output.stderr).expect("Node diagnostics are UTF-8");
    assert!(output.status.success(), "Node template process failed: {stderr}");
    String::from_utf8(output.stdout).expect("Node template output is UTF-8")
}

fn session_data(entries: Value, leaf_id: &str, rendered_tools: Value) -> Value {
    json!({
        "header": {
            "type": "session",
            "version": 3,
            "id": "s1",
            "timestamp": "2026-11-14T00:00:00.000Z",
            "cwd": "/tmp"
        },
        "entries": entries,
        "leafId": leaf_id,
        "systemPrompt": "",
        "tools": [],
        "renderedTools": rendered_tools
    })
}

fn message_entry(id: &str, parent_id: Option<&str>, message: Value) -> Value {
    let mut message = message;
    message
        .as_object_mut()
        .expect("message object")
        .insert("timestamp".to_owned(), json!(0));
    json!({
        "type": "message",
        "id": id,
        "parentId": parent_id,
        "timestamp": "2026-11-14T00:00:00.000Z",
        "message": message
    })
}

#[test]
fn custom_tool_result_html_is_limited_to_the_displayed_branch() {
    let entries = json!([
        message_entry("u1", None, json!({ "role": "user", "content": "run the tool" })),
        message_entry(
            "a1",
            Some("u1"),
            json!({
                "role": "assistant",
                "content": [{ "type": "toolCall", "id": "call-2", "name": "show_note", "arguments": {} }],
                "api": "faux",
                "provider": "faux",
                "model": "faux",
                "usage": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0, "cost": { "total": 0 } },
                "stopReason": "toolUse"
            })
        ),
        message_entry(
            "t1",
            Some("a1"),
            json!({
                "role": "toolResult",
                "toolCallId": "call-2",
                "toolName": "show_note",
                "content": [{ "type": "text", "text": "note" }],
                "isError": false
            })
        ),
        message_entry(
            "u2",
            Some("a1"),
            json!({ "role": "user", "content": "ALTERNATE-CONVERSATION" })
        )
    ]);
    let rendered_tools = json!({
        "call-2": {
            "callHtml": "show_note",
            "resultHtmlExpanded": "Rendered ORIGINAL-NOTE"
        }
    });

    let alternate = run_template(
        RENDER_SCRIPT,
        &session_data(entries.clone(), "u2", rendered_tools.clone()),
    );
    let original = run_template(RENDER_SCRIPT, &session_data(entries, "t1", rendered_tools));

    assert!(alternate.contains("ALTERNATE-CONVERSATION"));
    assert!(!alternate.contains("Rendered ORIGINAL-NOTE"));
    assert!(original.contains("Rendered ORIGINAL-NOTE"));
}

#[test]
fn custom_message_content_blocks_render_as_text_lines() {
    let entries = json!([{
        "type": "custom_message",
        "id": "c1",
        "parentId": null,
        "timestamp": "2026-11-14T00:00:00.000Z",
        "customType": "notice",
        "content": [{ "type": "text", "text": "NOTICE-TEXT" }],
        "display": true
    }]);
    let html = run_template(RENDER_SCRIPT, &session_data(entries, "c1", json!({})));

    assert!(html.contains("NOTICE-TEXT"));
    assert!(!html.contains("\"type\":\"text\""));
}

#[test]
fn assistant_markdown_hides_html_comments_in_export() {
    let entries = json!([message_entry(
        "a1",
        None,
        json!({
            "role": "assistant",
            "content": [{
                "type": "text",
                "text": "Before <!-- EBW-INLINE --> after.\n\n<!-- EBW-BLOCK\nsecond line -->\n\nVisible <em>literal</em>.\n\n<div>Block tag</div>\n\n`<!-- CODE -->`\n\n<!-- EBW-OPEN"
            }, {
                "type": "text",
                "text": "Another line <!-- EBW-INLINE-OPEN"
            }],
            "api": "faux",
            "provider": "faux",
            "model": "faux",
            "usage": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0, "cost": { "total": 0 } },
            "stopReason": "stop"
        })
    )]);
    let html = run_template(RENDER_SCRIPT, &session_data(entries, "a1", json!({})));
    let assistant_text = html
        .split("<div class=\"assistant-text markdown-content\">")
        .skip(1)
        .map(|block| block.split_once("</div>").expect("assistant text ends").0)
        .collect::<Vec<_>>();
    assert_eq!(assistant_text.len(), 2);
    let markdown = assistant_text[0];
    assert!(markdown.contains("<p>Before  after.</p>"), "{markdown}");
    assert!(markdown.contains("<p>Visible &lt;em&gt;literal&lt;/em&gt;.</p>"));
    assert!(markdown.contains("<p>&lt;div&gt;Block tag&lt;/div&gt;</p>"));
    assert!(markdown.contains("<code>&lt;!-- CODE --&gt;</code>"));
    assert!(!markdown.contains("EBW-"), "{markdown}");
    assert!(!markdown.contains("second line"), "{markdown}");
    assert_eq!(assistant_text[1].trim(), "<p>Another line </p>");
}

#[test]
fn cleared_session_labels_do_not_remain_in_the_export_tree() {
    let timestamp = "2026-11-14T00:00:00.000Z";
    let entries = json!([
        message_entry("u1", None, json!({ "role": "user", "content": "hello" })),
        {
            "type": "label",
            "id": "l1",
            "parentId": "u1",
            "timestamp": timestamp,
            "targetId": "u1",
            "label": "checkpoint"
        },
        {
            "type": "label",
            "id": "l2",
            "parentId": "l1",
            "timestamp": timestamp,
            "targetId": "u1"
        }
    ]);
    let html = run_template(RENDER_SCRIPT, &session_data(entries, "l2", json!({})));

    assert!(html.contains("tree-role-user"));
    assert!(!html.contains("tree-label"));
}

#[test]
fn custom_tool_result_images_render_in_the_exported_conversation() {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aN3sAAAAASUVORK5CYII=";
    let entries = json!([
        message_entry("u1", None, json!({ "role": "user", "content": "take a screenshot" })),
        message_entry(
            "a1",
            Some("u1"),
            json!({
                "role": "assistant",
                "content": [{ "type": "toolCall", "id": "call-1", "name": "screenshot", "arguments": {} }],
                "api": "faux",
                "provider": "faux",
                "model": "faux",
                "usage": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0, "cost": { "total": 0 } },
                "stopReason": "toolUse"
            })
        ),
        message_entry(
            "t1",
            Some("a1"),
            json!({
                "role": "toolResult",
                "toolCallId": "call-1",
                "toolName": "screenshot",
                "content": [{ "type": "image", "mimeType": "image/png", "data": PNG }],
                "isError": false
            })
        )
    ]);
    let html = run_template(RENDER_SCRIPT, &session_data(entries, "t1", json!({})));

    assert!(html.contains(&format!(
        "<img src=\"data:image/png;base64,{PNG}\" class=\"tool-image\" />"
    )));
}

#[test]
fn deep_session_trees_flatten_without_recursive_stack_growth() {
    const DEPTH: usize = 20_000;
    let entries = (0..DEPTH)
        .map(|index| {
            let parent_id = (index > 0).then(|| format!("e{}", index - 1));
            json!({
                "type": "message",
                "id": format!("e{index}"),
                "parentId": parent_id,
                "timestamp": "2026-11-14T00:00:00.000Z",
                "message": { "role": "user", "content": "x", "timestamp": index * 1000 }
            })
        })
        .collect::<Vec<_>>();
    let leaf_id = format!("e{}", DEPTH - 1);
    let data = session_data(json!(entries), &leaf_id, json!({}));
    let summary = run_template(TREE_SCRIPT, &data);
    let summary: Value = serde_json::from_str(&summary).expect("tree summary JSON");

    assert_eq!(summary["roots"], 1);
    assert_eq!(summary["flattened"], DEPTH);
    assert_eq!(summary["newestLeaf"], format!("e{}", DEPTH - 1));
    assert_eq!(summary["pathLength"], DEPTH);
    assert_eq!(summary["pathStart"], "e0");
    assert_eq!(summary["pathEnd"], format!("e{}", DEPTH - 1));
}
