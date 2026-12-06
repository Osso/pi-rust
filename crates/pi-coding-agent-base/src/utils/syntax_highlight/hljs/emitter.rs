//! Token tree emitter that collects scoped nodes and renders them as escaped HTML.

use super::*;

enum Child {
    Text(JsString),
    Node(usize),
}

struct EmitNode {
    kind: Option<String>,
    sublanguage: bool,
    children: Vec<Child>,
}

pub(super) struct Emitter {
    nodes: Vec<EmitNode>,
    stack: Vec<usize>,
}

impl Default for Emitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Emitter {
    pub(super) fn new() -> Self {
        Self {
            nodes: vec![EmitNode {
                kind: None,
                sublanguage: false,
                children: Vec::new(),
            }],
            stack: vec![0],
        }
    }

    pub(super) fn add_text(&mut self, text: JsString) {
        if text.is_empty() {
            return;
        }
        self.children().push(Child::Text(text));
    }

    pub(super) fn open_node(&mut self, kind: &str) {
        let index = self.nodes.len();
        self.nodes.push(EmitNode {
            kind: Some(kind.to_owned()),
            sublanguage: false,
            children: Vec::new(),
        });
        self.children().push(Child::Node(index));
        self.stack.push(index);
    }

    pub(super) fn close_node(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
        }
    }

    pub(super) fn add_keyword(&mut self, text: JsString, kind: &str) {
        if text.is_empty() {
            return;
        }
        self.open_node(kind);
        self.add_text(text);
        self.close_node();
    }

    pub(super) fn add_sublanguage(&mut self, mut other: Emitter, name: &str) {
        let offset = self.nodes.len();
        for node in &mut other.nodes {
            for child in &mut node.children {
                if let Child::Node(index) = child {
                    *index += offset;
                }
            }
        }
        let root = &mut other.nodes[0];
        root.kind = (!name.is_empty()).then(|| name.to_owned());
        root.sublanguage = true;
        self.nodes.extend(other.nodes);
        self.children().push(Child::Node(offset));
    }

    fn children(&mut self) -> &mut Vec<Child> {
        let top = *self.stack.last().expect("emitter stack is never empty");
        &mut self.nodes[top].children
    }

    pub(super) fn to_html(&self) -> JsString {
        let mut output = Vec::new();
        render_node(&self.nodes, 0, &mut output);
        JsString::from_utf16(output)
    }
}

fn render_node(nodes: &[EmitNode], index: usize, output: &mut Vec<u16>) {
    let node = &nodes[index];
    if let Some(kind) = &node.kind {
        output.extend("<span class=\"".encode_utf16());
        if !node.sublanguage {
            output.extend(CLASS_PREFIX.encode_utf16());
        }
        output.extend(kind.encode_utf16());
        output.extend("\">".encode_utf16());
    }
    for child in &node.children {
        match child {
            Child::Text(text) => append_escaped_html(output, text),
            Child::Node(child) => render_node(nodes, *child, output),
        }
    }
    if node.kind.is_some() {
        output.extend("</span>".encode_utf16());
    }
}

pub(super) fn escape_html(text: &JsString) -> JsString {
    let mut output = Vec::with_capacity(text.len());
    append_escaped_html(&mut output, text);
    JsString::from_utf16(output)
}

fn append_escaped_html(output: &mut Vec<u16>, text: &JsString) {
    let units = text.units();
    let mut start = 0;
    for (index, &unit) in units.iter().enumerate() {
        let entity = match unit {
            38 => "&amp;",
            60 => "&lt;",
            62 => "&gt;",
            34 => "&quot;",
            39 => "&#x27;",
            _ => continue,
        };
        output.extend_from_slice(&units[start..index]);
        output.extend(entity.encode_utf16());
        start = index + 1;
    }
    output.extend_from_slice(&units[start..]);
}
