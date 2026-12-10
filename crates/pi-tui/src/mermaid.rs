// Adapted from xai-org/grok-build; Apache-2.0. See docs/porting/vendor/grok-mermaid-PROVENANCE.md.
//! Self-contained terminal renderer for Mermaid diagrams.
//!
//! Renders flowchart, sequence, state, class, and ER diagrams as Unicode art.
//! Unsupported input and layouts exceeding the renderer's bounds return `None`.
//! Scalar input is required; callers must preserve non-scalar UTF-16 source.

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Empty,
    Border,
    Text,
    Edge,
    EdgeLabel,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}
impl Span {
    fn styled(text: String, style: Style) -> Self {
        Self { text, style }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub spans: Vec<Span>,
}
impl From<Vec<Span>> for Line {
    fn from(spans: Vec<Span>) -> Self {
        Self { spans }
    }
}
impl From<Span> for Line {
    fn from(span: Span) -> Self {
        Self { spans: vec![span] }
    }
}
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Theme-derived styles used when painting a diagram.
#[derive(Clone, Copy)]
struct MermaidStyles {
    pub border: Style,
    pub node_text: Style,
    pub edge: Style,
    pub edge_label: Style,
}

impl Default for MermaidStyles {
    fn default() -> Self {
        Self {
            border: Style::Border,
            node_text: Style::Text,
            edge: Style::Edge,
            edge_label: Style::EdgeLabel,
        }
    }
}

/// Rendered diagram: styled lines for the TUI and plain lines for ANSI output.
pub struct MermaidArt {
    pub styled_lines: Vec<Line>,
    pub plain_lines: Vec<String>,
    pub warnings: Option<Vec<String>>,
    pub width: usize,
}

const MAX_LABEL: usize = 28;
const PAD: usize = 1;
const GAP_X: usize = 3;
const GAP_Y: usize = 2;
/// Node labels wrap to at most this many display columns per line, and at most
/// this many lines (overflow is truncated with an ellipsis).
const WRAP_WIDTH: usize = 24;
const MAX_LINES: usize = 4;
/// Identifier-boundary characters preferred as break points when a single word
/// is too wide to fit, so it is not sliced mid-segment.
/// Mirrors `TOKEN_BREAK_CHARS` in `third_party/mermaid-to-svg/src/text_wrap.rs`;
/// the two renderers are deliberately independent, so keep these two in sync.
const LABEL_BREAK_CHARS: [char; 4] = ['_', '-', '.', '/'];
/// Sentinel marking the trailing column of a wide glyph (never emitted).
const CONT: char = '\u{0}';
const MAX_NODES: usize = 128;
const MAX_EDGES: usize = 512;
const MAX_GROUPS: usize = 24;
const MAX_GROUP_DEPTH: usize = 6;
const MAX_CANVAS_CELLS: usize = 1 << 21;

#[derive(Clone, Copy)]
enum Oversize {
    Width,
    Cells,
}

fn strip_terminal_controls(source: &str) -> String {
    source
        .chars()
        .filter(|ch| !matches!(*ch, '\u{0000}'..='\u{0008}' | '\u{000b}'..='\u{000c}' | '\u{000e}'..='\u{001f}' | '\u{007f}'..='\u{009f}'))
        .collect()
}

/// Render at natural width, or return `None` when no bounded layout is available.
pub fn render(src: &str) -> Option<MermaidArt> {
    let source = strip_terminal_controls(src);
    let src = source.as_str();
    let styles = &MermaidStyles::default();
    let max_width = None;
    if src.trim().is_empty() {
        return None;
    }

    let flow = parse_graph(src);
    let mut art = if let Some(graph) = flow {
        let mut art = if graph.groups.is_empty() {
            layout_flowchart(&graph, styles, max_width)
        } else {
            render_grouped(&graph, styles, max_width)
        }
        .ok()?;
        art.warnings = Some(graph.warnings);
        art
    } else {
        let exceeded = std::rc::Rc::new(std::cell::Cell::new(false));
        let draw = |source: &str| {
            parse_state(source, &exceeded)
                .map(|graph| layout_flowchart(&graph, styles, max_width))
                .or_else(|| {
                    parse_class(source, &exceeded).map(|(graph, infos)| render_class(&graph, &infos, styles, max_width))
                })
                .or_else(|| {
                    parse_er(source, &exceeded).map(|(graph, infos)| render_class(&graph, &infos, styles, max_width))
                })
                .or_else(|| parse_sequence(source, &exceeded).map(|seq| layout_sequence(&seq, styles, max_width)))
        };
        if let Some(result) = draw(src) {
            result.ok()?
        } else {
            if exceeded.get() {
                return None;
            }
            let body = src.trim_end();
            let (prefix, dropped) = body.rsplit_once('\n')?;
            let mut art = draw(prefix)?.ok()?;
            art.warnings = Some(vec![format!("dropped, unreadable final line: \"{}\"", dropped.trim())]);
            art
        }
    };
    art.width = art.plain_lines.iter().map(|line| line.width()).max().unwrap_or(0);
    Some(art)
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Rect,
    Round,
    Diamond,
}

struct Node {
    label: String,
    shape: Shape,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Head {
    None,
    Arrow,
    Circle,
    Cross,
    Triangle,
    DiamondFill,
    DiamondOpen,
}

#[derive(Clone, Copy, PartialEq)]
enum LineKind {
    Solid,
    Dotted,
    Thick,
}

struct Edge {
    from: usize,
    to: usize,
    label: Option<String>,
    head_to: Head,
    head_from: Head,
    line: LineKind,
}

#[derive(Clone, Copy, PartialEq)]
enum Dir {
    Down,
    Up,
    Right,
    Left,
}

struct Group {
    id: String,
    label: String,
    parent: Option<usize>,
}

struct Graph {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    index: HashMap<String, usize>,
    groups: Vec<Group>,
    node_group: Vec<Option<usize>>,
    cur_group: Option<usize>,
    over_cap: bool,
    exceeded: std::rc::Rc<std::cell::Cell<bool>>,
    warnings: Vec<String>,
    dir: Dir,
}

impl Graph {
    fn node_index(&mut self, id: &str, label: Option<&str>, shape: Shape) -> Option<usize> {
        if let Some(&i) = self.index.get(id) {
            if let Some(label) = label {
                self.nodes[i].label = label.to_string();
                self.nodes[i].shape = shape;
            }
            return Some(i);
        }
        if self.nodes.len() >= MAX_NODES {
            self.over_cap = true;
            self.exceeded.set(true);
            return None;
        }
        let label = label.unwrap_or(id).to_string();
        self.index.insert(id.to_string(), self.nodes.len());
        self.nodes.push(Node { label, shape });
        self.node_group.push(self.cur_group);
        Some(self.nodes.len() - 1)
    }

    fn node_label(&mut self, id: &str, label: &str) -> Option<usize> {
        if let Some(&i) = self.index.get(id) {
            self.nodes[i].label = label.to_string();
            return Some(i);
        }
        self.node_index(id, Some(label), Shape::Round)
    }
}

fn parse_graph(src: &str) -> Option<Graph> {
    let mut statements: Vec<String> = Vec::new();
    for raw_line in src.lines() {
        split_statements(raw_line, &mut statements);
    }

    let header = statements.first()?;
    let mut header_tokens = header.split_whitespace();
    let kind = header_tokens.next()?.to_ascii_lowercase();
    if kind != "graph" && kind != "flowchart" {
        return None;
    }
    let dir = match header_tokens.next().unwrap_or("TB").to_ascii_uppercase().as_str() {
        "LR" => Dir::Right,
        "RL" => Dir::Left,
        "BT" => Dir::Up,
        _ => Dir::Down,
    };

    let mut graph = Graph {
        nodes: Vec::new(),
        edges: Vec::new(),
        index: HashMap::new(),
        groups: Vec::new(),
        node_group: Vec::new(),
        cur_group: None,
        over_cap: false,
        exceeded: std::rc::Rc::new(std::cell::Cell::new(false)),
        warnings: Vec::new(),
        dir,
    };

    let mut stack: Vec<usize> = Vec::new();
    for st in &statements[1..] {
        let first_word = st.split_whitespace().next().unwrap_or("");
        match first_word.to_ascii_lowercase().as_str() {
            "subgraph" => {
                if graph.groups.len() >= MAX_GROUPS || stack.len() >= MAX_GROUP_DEPTH {
                    return None;
                }
                let (id, label) = parse_subgraph_decl(st["subgraph".len()..].trim());
                graph.groups.push(Group {
                    id,
                    label,
                    parent: stack.last().copied(),
                });
                stack.push(graph.groups.len() - 1);
                graph.cur_group = stack.last().copied();
                continue;
            }
            "end" => {
                stack.pop();
                graph.cur_group = stack.last().copied();
                continue;
            }
            "classdef" | "class" | "style" | "linkstyle" | "click" | "direction" => continue,
            _ => {}
        }
        parse_statement(st, &mut graph);
        if graph.over_cap {
            return None;
        }
    }

    if graph.nodes.is_empty() {
        return None;
    }
    Some(graph)
}

fn parse_subgraph_decl(rest: &str) -> (String, String) {
    if let Some(q) = rest.strip_prefix('"')
        && let Some((label, _)) = q.split_once('"')
    {
        return (label.to_string(), decode_html_entities(label));
    }
    if let Some(open) = rest.find('[') {
        let id = rest[..open].trim();
        let label = rest[open + 1..].trim_end_matches(']').trim();
        let label = clean_label(label);
        if !id.is_empty() && !label.is_empty() {
            return (id.to_string(), label);
        }
    }
    (rest.to_string(), rest.to_string())
}

fn split_statements(line: &str, out: &mut Vec<String>) {
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                in_quotes = false;
            }
            cur.push(c);
        } else {
            match c {
                '"' => {
                    in_quotes = true;
                    cur.push(c);
                }
                '%' if chars.peek() == Some(&'%') => break,
                ';' => flush_statement(&mut cur, out),
                _ => cur.push(c),
            }
        }
    }
    flush_statement(&mut cur, out);
}

fn flush_statement(cur: &mut String, out: &mut Vec<String>) {
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    cur.clear();
}

fn parse_statement(st: &str, graph: &mut Graph) {
    let chars: Vec<char> = st.chars().collect();
    let mut i = 0;

    let Some((mut prev, ni)) = parse_node_group(&chars, i, graph) else {
        graph
            .warnings
            .push(format!("dropped, does not start with a node: \"{st}\""));
        return;
    };
    i = ni;

    loop {
        i = skip_spaces(&chars, i);
        if i >= chars.len() {
            break;
        }
        let Some((left, right, line, label, ni)) = parse_link(&chars, i) else {
            let remainder: String = chars[i..].iter().collect();
            graph
                .warnings
                .push(format!("dropped, expected a link: \"{remainder}\""));
            break;
        };
        i = skip_spaces(&chars, ni);
        let Some((next, ni)) = parse_node_group(&chars, i, graph) else {
            graph.warnings.push(format!("dropped, link has no target: \"{st}\""));
            break;
        };
        i = ni;
        for &f in &prev {
            for &t in &next {
                if graph.edges.len() >= MAX_EDGES {
                    graph.over_cap = true;
                    return;
                }
                let (from, to, head_to, head_from) = if left == Head::Arrow && right != Head::Arrow {
                    (t, f, Head::Arrow, right)
                } else {
                    (f, t, right, left)
                };
                graph.edges.push(Edge {
                    from,
                    to,
                    label: label.clone(),
                    head_to,
                    head_from,
                    line,
                });
            }
        }
        prev = next;
    }
}

fn parse_node_group(chars: &[char], start: usize, graph: &mut Graph) -> Option<(Vec<usize>, usize)> {
    let (first, mut i) = parse_node(chars, start, graph)?;
    let mut group = vec![first];
    loop {
        let j = skip_spaces(chars, i);
        if chars.get(j) != Some(&'&') {
            break;
        }
        let (next, k) = parse_node(chars, j + 1, graph)?;
        group.push(next);
        i = k;
    }
    Some((group, i))
}

fn skip_spaces(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
        i += 1;
    }
    i
}

fn is_id_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn parse_node(chars: &[char], start: usize, graph: &mut Graph) -> Option<(usize, usize)> {
    let mut i = skip_spaces(chars, start);
    let id_start = i;
    while i < chars.len() && is_id_char(chars[i]) {
        i += 1;
    }
    if i == id_start {
        return None;
    }
    let id: String = chars[id_start..i].iter().collect();

    let (shape, label, after, unclosed) = read_node_shape(chars, i);

    if let Some(closer) = unclosed {
        graph
            .warnings
            .push(format!("node \"{id}\": label is missing its closing `{closer}`"));
    }
    let shape = shape.unwrap_or(Shape::Rect);
    let label = label.as_deref();
    let idx = graph.node_index(&id, label, shape)?;
    Some((idx, after))
}

fn read_node_shape(chars: &[char], i: usize) -> (Option<Shape>, Option<String>, usize, Option<&'static str>) {
    let (offset, closer, shape) = match (chars.get(i), chars.get(i + 1)) {
        (Some('['), Some('[')) => (2, "]]", Shape::Rect),
        (Some('['), Some('(')) => (2, ")]", Shape::Round),
        (Some('['), _) => (1, "]", Shape::Rect),
        (Some('('), Some('(')) => (2, "))", Shape::Round),
        (Some('('), Some('[')) => (2, "])", Shape::Round),
        (Some('('), _) => (1, ")", Shape::Round),
        (Some('{'), Some('{')) => (2, "}}", Shape::Diamond),
        (Some('{'), _) => (1, "}", Shape::Diamond),
        (Some('>'), _) => (1, "]", Shape::Rect),
        _ => return (None, None, i, None),
    };
    read_shape(chars, i + offset, closer, shape)
}

fn read_shape<'a>(
    chars: &[char],
    start: usize,
    closer: &'a str,
    shape: Shape,
) -> (Option<Shape>, Option<String>, usize, Option<&'a str>) {
    let closer_text = closer;
    let closer: Vec<char> = closer.chars().collect();
    let mut i = start;
    let mut text = String::new();
    let quoted = {
        let mut j = start;
        while matches!(chars.get(j), Some(' ') | Some('\t')) {
            j += 1;
        }
        chars.get(j) == Some(&'"')
    };
    let mut in_quotes = false;
    while i < chars.len() {
        let c = chars[i];
        if quoted && c == '"' {
            in_quotes = !in_quotes;
            text.push(c);
            i += 1;
            continue;
        }
        if !in_quotes && chars[i..].starts_with(closer.as_slice()) {
            let label = clean_label(&text);
            return (Some(shape), Some(label), i + closer.len(), None);
        }
        text.push(c);
        i += 1;
    }
    (Some(shape), Some(clean_label(&text)), chars.len(), Some(closer_text))
}

fn clean_label(raw: &str) -> String {
    let stripped = strip_html_tags(raw.trim());
    let trimmed = stripped.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')))
        .unwrap_or(trimmed)
        .trim();
    let text = if let Some(md) = unquoted.strip_prefix('`').and_then(|t| t.strip_suffix('`')) {
        strip_markdown(md.trim())
    } else {
        unquoted.to_string()
    };
    // Decode after tag-stripping so `<b>` is removed as markup while `&lt;b&gt;`
    // survives as a literal `<b>`; one decode at the single return covers both paths.
    decode_html_entities(&text)
}

const ENTITY_LOOKAHEAD: usize = 10;

// Label text decodes HTML entities once: via clean_label for bracketed labels, or explicitly at each direct-push sink.
fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '&' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // Scan window (includes the terminating `;`) so a stray `&` or over-long run stays literal.
        let hi = (i + 1 + ENTITY_LOOKAHEAD).min(chars.len());
        let semi = (i + 1..hi).find(|&j| chars[j] == ';');
        let decoded = semi.and_then(|j| {
            let body: String = chars[i + 1..j].iter().collect();
            decode_entity_body(&body).map(|c| (c, j))
        });
        match decoded {
            // Resume past the `;`; the single pass never re-scans emitted text, so
            // `&amp;lt;` decodes to the literal `&lt;` rather than to `<`.
            Some((c, j)) => {
                out.push(c);
                i = j + 1;
            }
            None => {
                out.push('&');
                i += 1;
            }
        }
    }
    out
}

fn decode_entity_body(body: &str) -> Option<char> {
    match body {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let num = body.strip_prefix('#')?;
            let code = match num.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => num.parse::<u32>().ok()?,
            };
            // Reject control chars: NUL collides with the CONT sentinel and ESC would inject ANSI into scrollback.
            char::from_u32(code).filter(|c| !c.is_control())
        }
    }
}

fn strip_markdown(s: &str) -> String {
    let no_code: String = s.chars().filter(|&c| c != '`').collect();
    let no_strong = no_code.replace("**", "").replace("__", "");
    let chars: Vec<char> = no_strong.chars().collect();
    let mut out = String::with_capacity(no_strong.len());
    for (i, &c) in chars.iter().enumerate() {
        if (c == '*' || c == '_')
            && !(i > 0 && chars[i - 1].is_alphanumeric() && chars.get(i + 1).is_some_and(|n| n.is_alphanumeric()))
        {
            continue;
        }
        out.push(c);
    }
    out.trim().to_string()
}

const HTML_FORMAT_TAGS: &[&str] = &[
    "b", "strong", "i", "em", "u", "s", "strike", "del", "ins", "mark", "small", "big", "sub", "sup", "code", "kbd",
    "samp", "var", "tt", "span", "font", "q", "abbr", "cite", "pre",
];

fn strip_html_tags(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<'
            && let Some((name, end)) = html_tag_at(&chars, i)
        {
            let lower = name.to_ascii_lowercase();
            if lower == "br" {
                out.push(' ');
                i = end;
                continue;
            }
            if HTML_FORMAT_TAGS.contains(&lower.as_str()) {
                i = end;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn html_tag_at(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut i = start + 1;
    if chars.get(i) == Some(&'/') {
        i += 1;
    }
    let name_start = i;
    while i < chars.len() && chars[i].is_ascii_alphanumeric() {
        i += 1;
    }
    if i == name_start {
        return None;
    }
    let name: String = chars[name_start..i].iter().collect();
    while i < chars.len() && chars[i] != '>' {
        if chars[i] == '<' {
            return None;
        }
        i += 1;
    }
    if chars.get(i) == Some(&'>') {
        Some((name, i + 1))
    } else {
        None
    }
}

fn is_link_char(c: char) -> bool {
    matches!(c, '-' | '.' | '=' | '<' | '>')
}

fn parse_link(chars: &[char], start: usize) -> Option<(Head, Head, LineKind, Option<String>, usize)> {
    let mut i = skip_spaces(chars, start);
    let mut left = Head::None;
    if let Some(&c) = chars.get(i)
        && matches!(c, 'o' | 'x')
        && matches!(chars.get(i + 1), Some('-' | '.' | '='))
    {
        left = if c == 'o' { Head::Circle } else { Head::Cross };
        i += 1;
    }
    let op_start = i;
    while i < chars.len() && matches!(chars[i], '-' | '.' | '=' | '<' | '>') {
        i += 1;
    }
    if i == op_start {
        return None;
    }
    let op1: String = chars[op_start..i].iter().collect();
    if left == Head::None && op1.starts_with('<') {
        left = Head::Arrow;
    }
    let line = line_kind(&op1);
    let mut right = if op1.contains('>') { Head::Arrow } else { Head::None };
    if right == Head::None
        && let Some((head, ni)) = trailing_head(chars, i)
    {
        right = head;
        i = ni;
    }

    if let Some((label, end)) = parse_pipe_link_label(chars, i) {
        return Some((left, right, line, label, end));
    }

    if right == Head::None
        && let Some((right, line, label, end)) = parse_inline_link_label(chars, i, line)
    {
        return Some((left, right, line, label, end));
    }

    Some((left, right, line, None, i))
}

fn parse_pipe_link_label(chars: &[char], mut i: usize) -> Option<(Option<String>, usize)> {
    if chars.get(i) != Some(&'|') {
        return None;
    }
    i += 1;
    let l_start = i;
    while i < chars.len() && chars[i] != '|' {
        i += 1;
    }
    let label = clean_label(&chars[l_start..i].iter().collect::<String>());
    if chars.get(i) == Some(&'|') {
        i += 1;
    }
    Some((non_empty(label), i))
}

fn parse_inline_link_label(
    chars: &[char],
    start: usize,
    line: LineKind,
) -> Option<(Head, LineKind, Option<String>, usize)> {
    let text_start = skip_spaces(chars, start);
    let mut end = text_start;
    while end < chars.len() && !is_link_char(chars[end]) {
        end += 1;
    }
    if end == text_start || !matches!(chars.get(end), Some('-' | '.' | '=' | '>')) {
        return None;
    }

    let text: String = chars[text_start..end].iter().collect();
    let op_start = end;
    while end < chars.len() && is_link_char(chars[end]) {
        end += 1;
    }
    let op: String = chars[op_start..end].iter().collect();
    let right = if op.contains('>') {
        Head::Arrow
    } else if let Some((head, next)) = trailing_head(chars, end) {
        end = next;
        head
    } else {
        Head::None
    };
    let line = if line == LineKind::Solid { line_kind(&op) } else { line };
    Some((right, line, non_empty(clean_label(&text)), end))
}

fn line_kind(op: &str) -> LineKind {
    if op.contains('=') {
        LineKind::Thick
    } else if op.contains('.') {
        LineKind::Dotted
    } else {
        LineKind::Solid
    }
}

fn trailing_head(chars: &[char], i: usize) -> Option<(Head, usize)> {
    let head = match chars.get(i) {
        Some('o') => Head::Circle,
        Some('x') => Head::Cross,
        _ => return None,
    };
    match chars.get(i + 1) {
        None | Some(' ') | Some('\t') | Some('|') | Some('&') | Some(';') => Some((head, i + 1)),
        _ => None,
    }
}

fn non_empty(s: String) -> Option<String> {
    if s.is_empty() { None } else { Some(s) }
}

fn statement_direction(st: &str) -> Dir {
    match st.split_whitespace().nth(1).unwrap_or("").to_ascii_uppercase().as_str() {
        "LR" => Dir::Right,
        "RL" => Dir::Left,
        "BT" => Dir::Up,
        _ => Dir::Down,
    }
}

fn parse_state(src: &str, exceeded: &std::rc::Rc<std::cell::Cell<bool>>) -> Option<Graph> {
    let mut statements: Vec<String> = Vec::new();
    for raw_line in src.lines() {
        split_statements(raw_line, &mut statements);
    }
    let header = statements.first()?;
    if !header
        .split_whitespace()
        .next()?
        .to_ascii_lowercase()
        .starts_with("statediagram")
    {
        return None;
    }

    let mut graph = Graph {
        nodes: Vec::new(),
        edges: Vec::new(),
        index: HashMap::new(),
        groups: Vec::new(),
        node_group: Vec::new(),
        cur_group: None,
        over_cap: false,
        exceeded: exceeded.clone(),
        warnings: Vec::new(),
        dir: Dir::Down,
    };

    let mut in_note = false;
    for st in &statements[1..] {
        if in_note {
            if st.eq_ignore_ascii_case("end note") {
                in_note = false;
            }
            continue;
        }
        parse_state_statement(st, &mut graph, &mut in_note)?;
        if graph.over_cap {
            return None;
        }
    }

    if graph.nodes.is_empty() {
        return None;
    }
    Some(graph)
}

fn parse_state_statement(st: &str, graph: &mut Graph, in_note: &mut bool) -> Option<()> {
    let first = st.split_whitespace().next().unwrap_or("");
    match first.to_ascii_lowercase().as_str() {
        "direction" => {
            graph.dir = statement_direction(st);
        }
        "note" => {
            if !st.contains(':') {
                *in_note = true;
            }
        }
        "state" => parse_state_decl(st, graph)?,
        "classdef" | "class" | "hide" | "scale" | "}" | "--" => {}
        _ => {
            if st.contains("-->") {
                parse_transition(st, graph)?;
            } else {
                parse_state_desc(st, graph)?;
            }
        }
    }
    Some(())
}

fn parse_state_decl(st: &str, graph: &mut Graph) -> Option<()> {
    let rest = st["state".len()..].trim().trim_end_matches('{').trim();
    if rest.is_empty() {
        return Some(());
    }
    if let Some(q) = rest.strip_prefix('"') {
        let (label, after) = q.split_once('"')?;
        let id = after.trim().strip_prefix("as").map_or(label, str::trim);
        graph.node_label(id, &decode_html_entities(label))?;
        return Some(());
    }
    let mut shape = Shape::Round;
    let mut id = rest;
    let mut stereotyped = false;
    if let Some(pos) = rest.find("<<") {
        let stereo = rest[pos + 2..].trim_end_matches(">>").trim();
        if stereo == "choice" {
            shape = Shape::Diamond;
        }
        id = rest[..pos].trim();
        stereotyped = true;
    }
    if id.is_empty() || id.contains(char::is_whitespace) {
        return None;
    }
    let label = if stereotyped { Some(id) } else { None };
    graph.node_index(id, label, shape)?;
    Some(())
}

fn parse_transition(st: &str, graph: &mut Graph) -> Option<()> {
    let mut rest = st;
    let mut prev: Option<usize> = None;
    while let Some((lhs, rhs)) = rest.split_once("-->") {
        let from_id = lhs.trim_end().trim_end_matches('-').trim();
        let from = transition_source(graph, from_id, prev)?;
        let (to_part, tail) = match rhs.split_once("-->") {
            Some((t, _)) => (t, &rhs[t.len()..]),
            None => (rhs, ""),
        };
        let (to_part, label) = match to_part.split_once(':') {
            Some((t, l)) => (t, non_empty(decode_html_entities(l.trim()))),
            None => (to_part, None),
        };
        let to_id = to_part
            .trim_start()
            .trim_start_matches('>')
            .trim_end()
            .trim_end_matches('-')
            .trim();
        if to_id.is_empty() {
            return None;
        }
        let to = state_endpoint(graph, to_id, false)?;
        if graph.edges.len() >= MAX_EDGES {
            graph.over_cap = true;
            graph.exceeded.set(true);
            return Some(());
        }
        graph.edges.push(Edge {
            from,
            to,
            label,
            head_to: Head::Arrow,
            head_from: Head::None,
            line: LineKind::Solid,
        });
        prev = Some(to);
        rest = tail;
    }
    Some(())
}

fn transition_source(graph: &mut Graph, from_id: &str, previous: Option<usize>) -> Option<usize> {
    match previous {
        Some(previous) => from_id.is_empty().then_some(previous),
        None if !from_id.is_empty() => state_endpoint(graph, from_id, true),
        None => None,
    }
}

fn state_endpoint(graph: &mut Graph, id: &str, is_source: bool) -> Option<usize> {
    if id == "[*]" {
        let key = if is_source { "[*]start" } else { "[*]end" };
        return graph.node_index(key, Some("●"), Shape::Round);
    }
    graph.node_index(id, None, Shape::Round)
}

fn parse_state_desc(st: &str, graph: &mut Graph) -> Option<()> {
    if let Some((id, desc)) = st.split_once(':') {
        let id = id.trim();
        let desc = desc.trim();
        if id.is_empty() || id.contains(char::is_whitespace) || desc.is_empty() {
            return None;
        }
        graph.node_label(id, &decode_html_entities(desc))?;
    } else if !st.contains(char::is_whitespace) {
        graph.node_index(st, None, Shape::Round)?;
    } else {
        return None;
    }
    Some(())
}

const MAX_MEMBERS: usize = 8;
const CLASS_OPS: &[(&str, Head, Head, LineKind)] = &[
    ("<|--", Head::Triangle, Head::None, LineKind::Solid),
    ("--|>", Head::None, Head::Triangle, LineKind::Solid),
    ("<|..", Head::Triangle, Head::None, LineKind::Dotted),
    ("..|>", Head::None, Head::Triangle, LineKind::Dotted),
    ("*--", Head::DiamondFill, Head::None, LineKind::Solid),
    ("--*", Head::None, Head::DiamondFill, LineKind::Solid),
    ("o--", Head::DiamondOpen, Head::None, LineKind::Solid),
    ("--o", Head::None, Head::DiamondOpen, LineKind::Solid),
    ("<--", Head::Arrow, Head::None, LineKind::Solid),
    ("-->", Head::None, Head::Arrow, LineKind::Solid),
    ("<..", Head::Arrow, Head::None, LineKind::Dotted),
    ("..>", Head::None, Head::Arrow, LineKind::Dotted),
    ("--", Head::None, Head::None, LineKind::Solid),
    ("..", Head::None, Head::None, LineKind::Dotted),
];

#[derive(Default, Clone)]
struct ClassInfo {
    annotation: Option<String>,
    attrs: Vec<String>,
    methods: Vec<String>,
}

fn parse_class(src: &str, exceeded: &std::rc::Rc<std::cell::Cell<bool>>) -> Option<(Graph, Vec<ClassInfo>)> {
    let mut statements: Vec<String> = Vec::new();
    for raw_line in src.lines() {
        split_statements(raw_line, &mut statements);
    }
    let header = statements.first()?;
    if !header
        .split_whitespace()
        .next()?
        .to_ascii_lowercase()
        .starts_with("classdiagram")
    {
        return None;
    }

    let mut graph = Graph {
        nodes: Vec::new(),
        edges: Vec::new(),
        index: HashMap::new(),
        groups: Vec::new(),
        node_group: Vec::new(),
        cur_group: None,
        over_cap: false,
        exceeded: exceeded.clone(),
        warnings: Vec::new(),
        dir: Dir::Down,
    };
    let mut infos: Vec<ClassInfo> = Vec::new();
    let mut cur_class: Option<usize> = None;

    for st in &statements[1..] {
        parse_class_statement(st, &mut graph, &mut infos, &mut cur_class)?;
    }

    if graph.nodes.is_empty() {
        return None;
    }
    sync_infos(&graph, &mut infos);
    Some((graph, infos))
}

fn parse_class_statement(
    st: &str,
    graph: &mut Graph,
    infos: &mut Vec<ClassInfo>,
    cur_class: &mut Option<usize>,
) -> Option<()> {
    if let Some(ci) = *cur_class {
        if st == "}" {
            *cur_class = None;
        } else {
            push_member(&mut infos[ci], st);
        }
        return Some(());
    }
    let first = st.split_whitespace().next().unwrap_or("");
    match first.to_ascii_lowercase().as_str() {
        "direction" => {
            graph.dir = statement_direction(st);
            return Some(());
        }
        "note" | "callback" | "click" | "link" | "style" | "cssclass" | "classdef" | "namespace" | "}" => {
            return Some(());
        }
        "class" => return parse_class_declaration(st, graph, infos, cur_class),
        _ => {}
    }
    if let Some(ann) = st.strip_prefix("<<") {
        let (ann, rest) = ann.split_once(">>")?;
        let name = rest.trim();
        if name.is_empty() || name.contains(char::is_whitespace) {
            return None;
        }
        let idx = graph.node_index(name, None, Shape::Rect)?;
        sync_infos(graph, infos);
        infos[idx].annotation = Some(ann.trim().to_string());
        return Some(());
    }
    if let Some(relation) = parse_class_relation(st) {
        return push_class_relation(graph, infos, relation);
    }
    if let Some((id, member)) = st.split_once(':') {
        let id = id.trim();
        let member = member.trim();
        if id.is_empty() || id.contains(char::is_whitespace) || member.is_empty() {
            return None;
        }
        let idx = graph.node_index(id, None, Shape::Rect)?;
        sync_infos(graph, infos);
        push_member(&mut infos[idx], member);
        return Some(());
    }
    None
}

fn push_class_relation(graph: &mut Graph, infos: &mut Vec<ClassInfo>, relation: ClassRelation) -> Option<()> {
    let (from, to, head_from, head_to, line, label) = relation;
    let f = graph.node_index(&from, None, Shape::Rect)?;
    sync_infos(graph, infos);
    let t = graph.node_index(&to, None, Shape::Rect)?;
    sync_infos(graph, infos);
    if graph.edges.len() >= MAX_EDGES {
        graph.exceeded.set(true);
        return None;
    }
    graph.edges.push(Edge {
        from: f,
        to: t,
        label,
        head_to,
        head_from,
        line,
    });
    Some(())
}

fn split_declaration_brace(declaration: &str) -> (&str, bool) {
    declaration
        .strip_suffix('{')
        .map_or((declaration, false), |name| (name.trim(), true))
}

fn parse_class_declaration(
    st: &str,
    graph: &mut Graph,
    infos: &mut Vec<ClassInfo>,
    cur_class: &mut Option<usize>,
) -> Option<()> {
    let rest = st["class".len()..].trim();
    let (name, open) = split_declaration_brace(rest);
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    let idx = graph.node_index(name, None, Shape::Rect)?;
    sync_infos(graph, infos);
    if open {
        *cur_class = Some(idx);
    }
    Some(())
}

fn sync_infos(graph: &Graph, infos: &mut Vec<ClassInfo>) {
    while infos.len() < graph.nodes.len() {
        infos.push(ClassInfo::default());
    }
}

fn push_member(info: &mut ClassInfo, raw: &str) {
    if let Some(ann) = raw.strip_prefix("<<") {
        if let Some((ann, _)) = ann.split_once(">>") {
            info.annotation = Some(ann.trim().to_string());
        }
        return;
    }
    let member = decode_html_entities(&display_generics(raw.trim()));
    let list = if member.contains('(') {
        &mut info.methods
    } else {
        &mut info.attrs
    };
    if list.len() < MAX_MEMBERS {
        list.push(member);
    } else if list.len() == MAX_MEMBERS {
        list.push("…".to_string());
    }
}

type ClassRelation = (String, String, Head, Head, LineKind, Option<String>);

fn parse_class_relation(st: &str) -> Option<ClassRelation> {
    let (pos, op, head_from, head_to, line) = find_class_operator(st)?;
    let lhs = st[..char_byte(st, pos)].trim();
    let rhs = st[char_byte(st, pos) + op.len()..].trim();

    let (lhs, card_from) = strip_cardinality_suffix(lhs);
    let (rhs, card_to) = strip_cardinality_prefix(rhs);
    let (to_id, rel_label) = match rhs.split_once(':') {
        Some((t, l)) => (t.trim(), non_empty(decode_html_entities(l.trim()))),
        None => (rhs.trim(), None),
    };
    if lhs.is_empty() || to_id.is_empty() || lhs.contains(char::is_whitespace) || to_id.contains(char::is_whitespace) {
        return None;
    }
    let label = non_empty(
        [card_from, rel_label.unwrap_or_default(), card_to]
            .iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" "),
    );
    Some((lhs.to_string(), to_id.to_string(), head_from, head_to, line, label))
}

fn find_class_operator(st: &str) -> Option<(usize, &'static str, Head, Head, LineKind)> {
    let chars: Vec<char> = st.chars().collect();
    for (pos, _) in chars.iter().enumerate() {
        for &(op, hf, ht, line) in CLASS_OPS {
            if st[char_byte(st, pos)..].starts_with(op) {
                if class_operator_overlaps_id(op, &chars, pos) {
                    continue;
                }
                return Some((pos, op, hf, ht, line));
            }
        }
    }
    None
}

fn class_operator_overlaps_id(op: &str, chars: &[char], pos: usize) -> bool {
    let overlaps_left = op.starts_with('o') && pos > 0 && is_id_char(chars[pos - 1]);
    let overlaps_right = op.ends_with('o') && chars.get(pos + op.chars().count()).is_some_and(|&c| is_id_char(c));
    overlaps_left || overlaps_right
}

fn char_byte(s: &str, char_pos: usize) -> usize {
    s.char_indices().nth(char_pos).map_or(s.len(), |(b, _)| b)
}

fn strip_cardinality_suffix(s: &str) -> (&str, String) {
    let t = s.trim_end();
    if let Some(rest) = t.strip_suffix('"')
        && let Some(q) = rest.rfind('"')
    {
        return (rest[..q].trim_end(), rest[q + 1..].to_string());
    }
    (t, String::new())
}

fn strip_cardinality_prefix(s: &str) -> (&str, String) {
    let t = s.trim_start();
    if let Some(rest) = t.strip_prefix('"')
        && let Some(q) = rest.find('"')
    {
        return (rest[q + 1..].trim_start(), rest[..q].to_string());
    }
    (t, String::new())
}

fn display_generics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut open = false;
    for c in s.chars() {
        if c == '~' {
            out.push(if open { '>' } else { '<' });
            open = !open;
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_er(src: &str, exceeded: &std::rc::Rc<std::cell::Cell<bool>>) -> Option<(Graph, Vec<ClassInfo>)> {
    let mut statements: Vec<String> = Vec::new();
    for raw_line in src.lines() {
        split_statements(raw_line, &mut statements);
    }
    let header = statements.first()?;
    if !header.split_whitespace().next()?.eq_ignore_ascii_case("erdiagram") {
        return None;
    }

    let mut graph = Graph {
        nodes: Vec::new(),
        edges: Vec::new(),
        index: HashMap::new(),
        groups: Vec::new(),
        node_group: Vec::new(),
        cur_group: None,
        over_cap: false,
        exceeded: exceeded.clone(),
        warnings: Vec::new(),
        dir: Dir::Down,
    };
    let mut infos = Vec::new();
    parse_er_statements(&mut graph, &mut infos, &statements[1..])?;
    if graph.nodes.is_empty() {
        return None;
    }
    sync_infos(&graph, &mut infos);
    Some((graph, infos))
}

fn parse_er_statements(graph: &mut Graph, infos: &mut Vec<ClassInfo>, statements: &[String]) -> Option<()> {
    let mut cur_entity: Option<usize> = None;
    for st in statements {
        if cur_entity.is_some() && st == "}" {
            cur_entity = None;
            continue;
        }
        if let Some(ei) = cur_entity {
            push_er_attribute(&mut infos[ei], st);
            continue;
        }
        if let Some((rel, label_part)) = split_er_relationship(st) {
            push_er_relationship(graph, infos, rel, label_part)?;
            continue;
        }
        cur_entity = parse_er_declaration(graph, infos, st)?;
    }
    Some(())
}

fn parse_er_declaration(graph: &mut Graph, infos: &mut Vec<ClassInfo>, st: &str) -> Option<Option<usize>> {
    let (decl, open) = split_declaration_brace(st);
    if decl.is_empty() || decl.split_whitespace().count() != 1 {
        return None;
    }
    let idx = er_entity(graph, infos, decl)?;
    Some(open.then_some(idx))
}

fn push_er_relationship(
    graph: &mut Graph,
    infos: &mut Vec<ClassInfo>,
    rel: &str,
    label_part: Option<&str>,
) -> Option<()> {
    let tokens: Vec<&str> = rel.split_whitespace().collect();
    let [lhs, op, rhs] = tokens.as_slice() else {
        return None;
    };
    let (card_l, card_r, line) = parse_er_op(op)?;
    let from = er_entity(graph, infos, lhs)?;
    let to = er_entity(graph, infos, rhs)?;
    if graph.edges.len() >= MAX_EDGES {
        graph.exceeded.set(true);
        return None;
    }
    let rel_label = label_part.map(clean_label).unwrap_or_default();
    let label = non_empty(
        [card_l.to_string(), rel_label, card_r.to_string()]
            .iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" "),
    );
    graph.edges.push(Edge {
        from,
        to,
        label,
        head_to: Head::None,
        head_from: Head::None,
        line,
    });
    Some(())
}

fn er_entity(graph: &mut Graph, infos: &mut Vec<ClassInfo>, token: &str) -> Option<usize> {
    let idx = if let Some(open) = token.find('[') {
        let id = &token[..open];
        let label = clean_label(token[open + 1..].trim_end_matches(']'));
        if id.is_empty() || label.is_empty() {
            return None;
        }
        graph.node_label(id, &label)?
    } else {
        graph.node_index(token, None, Shape::Rect)?
    };
    sync_infos(graph, infos);
    Some(idx)
}

fn split_er_relationship(st: &str) -> Option<(&str, Option<&str>)> {
    let (rel, label) = match st.split_once(':') {
        Some((r, l)) => (r, Some(l.trim())),
        None => (st, None),
    };
    let has_op = rel.split_whitespace().any(|t| parse_er_op(t).is_some());
    if has_op { Some((rel, label)) } else { None }
}

fn parse_er_op(tok: &str) -> Option<(&'static str, &'static str, LineKind)> {
    if !tok.is_ascii() || tok.len() != 6 {
        return None;
    }
    let line = match &tok[2..4] {
        "--" => LineKind::Solid,
        ".." => LineKind::Dotted,
        _ => return None,
    };
    Some((er_card(&tok[..2])?, er_card(&tok[4..6])?, line))
}

fn er_card(tok: &str) -> Option<&'static str> {
    match tok {
        "|o" | "o|" => Some("0..1"),
        "||" => Some("1"),
        "}o" | "o{" => Some("0..*"),
        "}|" | "|{" => Some("1..*"),
        _ => None,
    }
}

fn push_er_attribute(info: &mut ClassInfo, raw: &str) {
    let mut parts: Vec<&str> = Vec::new();
    for tok in raw.split_whitespace() {
        if tok.starts_with('"') {
            break;
        }
        parts.push(tok);
    }
    if parts.is_empty() {
        return;
    }
    let line = decode_html_entities(&parts.join(" "));
    if info.attrs.len() < MAX_MEMBERS {
        info.attrs.push(line);
    } else if info.attrs.len() == MAX_MEMBERS {
        info.attrs.push("…".to_string());
    }
}

fn render_class(
    graph: &Graph,
    infos: &[ClassInfo],
    styles: &MermaidStyles,
    max_width: Option<usize>,
) -> Result<MermaidArt, Oversize> {
    let extras: Vec<NodeExtra> = graph
        .nodes
        .iter()
        .zip(infos)
        .map(|(node, info)| {
            let mut title = Vec::new();
            if let Some(a) = &info.annotation {
                title.push(format!("«{a}»"));
            }
            title.push(display_generics(&node.label));
            NodeExtra::Compartments(vec![title, info.attrs.clone(), info.methods.clone()])
        })
        .collect();
    let mut canvas = layout_canvas(graph, &extras, max_width)?;
    match graph.dir {
        Dir::Up => canvas.flip_vertical(),
        Dir::Left => canvas.flip_horizontal(),
        _ => {}
    }
    let (styled_lines, plain_lines) = canvas.to_lines(styles);
    Ok(MermaidArt {
        styled_lines,
        plain_lines,
        warnings: Some(Vec::new()),
        width: 0,
    })
}

const U: u8 = 1;
const D: u8 = 2;
const L: u8 = 4;
const R: u8 = 8;

#[derive(Clone, Copy, PartialEq)]
enum Cls {
    Empty,
    Border,
    Text,
    Edge,
    EdgeLabel,
}

const STY_DOT: u8 = 1;
const STY_THICK: u8 = 2;
const STY_SOLID: u8 = 4;

struct Canvas {
    w: usize,
    h: usize,
    ch: Vec<char>,
    suffix: Vec<String>,
    cls: Vec<Cls>,
    mask: Vec<u8>,
    style: Vec<u8>,
    occupied: Vec<bool>,
    cur_style: u8,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        let n = w * h;
        Self {
            w,
            h,
            ch: vec![' '; n],
            suffix: vec![String::new(); n],
            cls: vec![Cls::Empty; n],
            mask: vec![0; n],
            style: vec![0; n],
            occupied: vec![false; n],
            cur_style: STY_SOLID,
        }
    }

    fn idx(&self, x: usize, y: usize) -> usize {
        y * self.w + x
    }

    fn set(&mut self, x: usize, y: usize, c: char, cls: Cls) {
        if x >= self.w || y >= self.h {
            return;
        }
        let i = self.idx(x, y);
        self.ch[i] = c;
        self.suffix[i].clear();
        self.cls[i] = cls;
    }

    fn set_grapheme(&mut self, x: usize, y: usize, grapheme: &str, cls: Cls) {
        let Some(first) = grapheme.chars().next() else { return };
        if x >= self.w || y >= self.h {
            return;
        }
        self.set(x, y, first, cls);
        let i = self.idx(x, y);
        self.suffix[i].push_str(&grapheme[first.len_utf8()..]);
    }

    fn add_bits(&mut self, x: usize, y: usize, bits: u8) {
        if x >= self.w || y >= self.h {
            return;
        }
        let i = self.idx(x, y);
        if self.occupied[i] {
            return;
        }
        self.style[i] |= self.cur_style;
        self.mark_junction(i, bits);
    }

    fn blit(&mut self, sub: &Canvas, ox: usize, oy: usize) {
        for sy in 0..sub.h {
            for sx in 0..sub.w {
                let (x, y) = (ox + sx, oy + sy);
                if x >= self.w || y >= self.h {
                    continue;
                }
                let si = sub.idx(sx, sy);
                let di = self.idx(x, y);
                self.ch[di] = sub.ch[si];
                self.suffix[di].clone_from(&sub.suffix[si]);
                self.cls[di] = sub.cls[si];
                self.style[di] = sub.style[si];
                self.occupied[di] = true;
            }
        }
    }

    fn junction(&mut self, x: usize, y: usize, bits: u8) {
        if x >= self.w || y >= self.h {
            return;
        }
        let i = self.idx(x, y);
        self.mark_junction(i, bits);
    }

    fn mark_junction(&mut self, i: usize, bits: u8) {
        self.mask[i] |= bits;
        if self.cls[i] != Cls::Border {
            self.cls[i] = Cls::Edge;
        }
    }

    fn seg_v(&mut self, x: usize, y0: usize, y1: usize) {
        let (a, b) = (y0.min(y1), y0.max(y1));
        for y in a..=b {
            let mut bits = 0;
            if y > a {
                bits |= U;
            }
            if y < b {
                bits |= D;
            }
            self.add_bits(x, y, bits);
        }
    }

    fn seg_h(&mut self, y: usize, x0: usize, x1: usize) {
        let (a, b) = (x0.min(x1), x0.max(x1));
        for x in a..=b {
            let mut bits = 0;
            if x > a {
                bits |= L;
            }
            if x < b {
                bits |= R;
            }
            self.add_bits(x, y, bits);
        }
    }

    fn finalize_mask(&mut self) {
        for i in 0..self.ch.len() {
            if self.mask[i] != 0 && self.ch[i] == ' ' {
                let c = mask_char(self.mask[i]);
                self.ch[i] = match self.style[i] {
                    STY_DOT => dotted_char(c),
                    STY_THICK => thick_char(c),
                    _ => c,
                };
            }
        }
    }

    /// Mirror top-to-bottom for `BT` (rows reorder; within-row text is
    /// unaffected, so labels stay readable). Box-drawing glyphs flip too.
    fn flip_vertical(&mut self) {
        for y in 0..self.h / 2 {
            let y2 = self.h - 1 - y;
            for x in 0..self.w {
                let (i, j) = (self.idx(x, y), self.idx(x, y2));
                self.ch.swap(i, j);
                self.suffix.swap(i, j);
                self.cls.swap(i, j);
            }
        }
        for c in self.ch.iter_mut() {
            *c = flip_glyph_v(*c);
        }
    }

    /// Mirror left-to-right for `RL`. Mirroring reverses each row, so after
    /// flipping glyphs we reverse each text/label run back to reading order.
    fn flip_horizontal(&mut self) {
        for y in 0..self.h {
            for x in 0..self.w / 2 {
                let x2 = self.w - 1 - x;
                let (i, j) = (self.idx(x, y), self.idx(x2, y));
                self.ch.swap(i, j);
                self.suffix.swap(i, j);
                self.cls.swap(i, j);
            }
        }
        for c in self.ch.iter_mut() {
            *c = flip_glyph_h(*c);
        }
        self.restore_horizontal_text_runs();
    }

    fn restore_horizontal_text_runs(&mut self) {
        for y in 0..self.h {
            let mut x = 0;
            while x < self.w {
                let cls = self.cls[self.idx(x, y)];
                if cls == Cls::Text || cls == Cls::EdgeLabel {
                    let start = self.idx(x, y);
                    while x < self.w && self.cls[self.idx(x, y)] == cls {
                        x += 1;
                    }
                    let end = self.idx(x, y);
                    self.ch[start..end].reverse();
                    self.suffix[start..end].reverse();
                } else {
                    x += 1;
                }
            }
        }
    }

    fn to_lines(&self, styles: &MermaidStyles) -> (Vec<Line>, Vec<String>) {
        let mut styled = Vec::with_capacity(self.h);
        let mut plain = Vec::with_capacity(self.h);
        for y in 0..self.h {
            let (line, text) = self.render_row(y, styles);
            styled.push(line);
            plain.push(text);
        }
        let first = plain.iter().position(|line| !line.is_empty()).unwrap_or(plain.len());
        let end = plain.iter().rposition(|line| !line.is_empty()).map_or(first, |i| i + 1);
        (styled[first..end].to_vec(), plain[first..end].to_vec())
    }

    fn render_row(&self, y: usize, styles: &MermaidStyles) -> (Line, String) {
        let mut last = self.w;
        for x in (0..self.w).rev() {
            let c = self.ch[self.idx(x, y)];
            if c != ' ' && c != CONT {
                last = x + 1;
                break;
            }
        }
        let mut spans: Vec<Span> = Vec::new();
        let mut plain_row = String::new();
        let mut run = String::new();
        let mut run_cls = Cls::Empty;
        for (x, _) in self.ch[y * self.w..y * self.w + last].iter().enumerate() {
            let i = self.idx(x, y);
            let c = self.ch[i];
            if c == CONT {
                continue;
            }
            let cls = self.cls[i];
            plain_row.push(c);
            plain_row.push_str(&self.suffix[i]);
            if cls != run_cls && !run.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut run), style_for(run_cls, styles)));
            }
            run_cls = cls;
            run.push(c);
            run.push_str(&self.suffix[i]);
        }
        if !run.is_empty() {
            spans.push(Span::styled(run, style_for(run_cls, styles)));
        }
        (Line::from(spans), plain_row.trim_end_matches(' ').to_string())
    }
}

fn style_for(cls: Cls, styles: &MermaidStyles) -> Style {
    match cls {
        Cls::Empty => Style::default(),
        Cls::Border => styles.border,
        Cls::Text => styles.node_text,
        Cls::Edge => styles.edge,
        Cls::EdgeLabel => styles.edge_label,
    }
}

fn mask_char(mask: u8) -> char {
    const GLYPHS: &[(u8, char)] = &[
        (0, ' '),
        (U, '│'),
        (D, '│'),
        (U | D, '│'),
        (L, '─'),
        (R, '─'),
        (L | R, '─'),
        (D | R, '┌'),
        (D | L, '┐'),
        (U | R, '└'),
        (U | L, '┘'),
        (U | D | R, '├'),
        (U | D | L, '┤'),
        (D | L | R, '┬'),
        (U | L | R, '┴'),
    ];
    GLYPHS
        .iter()
        .find(|(bits, _)| *bits == mask)
        .map_or('┼', |(_, glyph)| *glyph)
}

fn dotted_char(c: char) -> char {
    match c {
        '─' => '╌',
        '│' => '╎',
        other => other,
    }
}

fn thick_char(c: char) -> char {
    match c {
        '─' => '━',
        '│' => '┃',
        '┌' => '┏',
        '┐' => '┓',
        '└' => '┗',
        '┘' => '┛',
        '├' => '┣',
        '┤' => '┫',
        '┬' => '┳',
        '┴' => '┻',
        '┼' => '╋',
        other => other,
    }
}

fn flip_glyph_v(c: char) -> char {
    const GLYPHS: &[(char, char)] = &[
        ('┌', '└'),
        ('└', '┌'),
        ('┐', '┘'),
        ('┘', '┐'),
        ('┏', '┗'),
        ('┗', '┏'),
        ('┓', '┛'),
        ('┛', '┓'),
        ('╭', '╰'),
        ('╰', '╭'),
        ('╮', '╯'),
        ('╯', '╮'),
        ('┬', '┴'),
        ('┴', '┬'),
        ('┳', '┻'),
        ('┻', '┳'),
        ('▼', '▲'),
        ('▲', '▼'),
        ('▽', '△'),
        ('△', '▽'),
    ];
    GLYPHS
        .iter()
        .find(|(glyph, _)| *glyph == c)
        .map_or(c, |(_, flipped)| *flipped)
}

fn flip_glyph_h(c: char) -> char {
    const GLYPHS: &[(char, char)] = &[
        ('┌', '┐'),
        ('┐', '┌'),
        ('└', '┘'),
        ('┘', '└'),
        ('┏', '┓'),
        ('┓', '┏'),
        ('┗', '┛'),
        ('┛', '┗'),
        ('╭', '╮'),
        ('╮', '╭'),
        ('╰', '╯'),
        ('╯', '╰'),
        ('├', '┤'),
        ('┤', '├'),
        ('┣', '┫'),
        ('┫', '┣'),
        ('▶', '◄'),
        ('◄', '▶'),
        ('▷', '◁'),
        ('◁', '▷'),
    ];
    GLYPHS
        .iter()
        .find(|(glyph, _)| *glyph == c)
        .map_or(c, |(_, flipped)| *flipped)
}

struct Placed {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    cx: usize,
    cy: usize,
    rank: usize,
}

struct NodeSizes {
    box_w: Vec<usize>,
    box_h: Vec<usize>,
    lay_w: Vec<usize>,
    lay_h: Vec<usize>,
    extra_h: Vec<usize>,
    self_label_w: Vec<usize>,
}

fn layout_flowchart(graph: &Graph, styles: &MermaidStyles, max_width: Option<usize>) -> Result<MermaidArt, Oversize> {
    let extras: Vec<NodeExtra> = (0..graph.nodes.len()).map(|_| NodeExtra::Plain).collect();
    let mut canvas = layout_canvas(graph, &extras, max_width)?;
    match graph.dir {
        Dir::Up => canvas.flip_vertical(),
        Dir::Left => canvas.flip_horizontal(),
        _ => {}
    }
    let (styled_lines, plain_lines) = canvas.to_lines(styles);
    Ok(MermaidArt {
        styled_lines,
        plain_lines,
        warnings: Some(Vec::new()),
        width: 0,
    })
}

enum NodeExtra {
    Plain,
    Frame(Canvas),
    Compartments(Vec<Vec<String>>),
}

fn measure_self_loops(graph: &Graph, box_w: &mut [usize]) -> (Vec<usize>, Vec<usize>) {
    let n = graph.nodes.len();
    let mut extra_h = vec![0usize; n];
    let mut self_label_w = vec![0usize; n];
    for e in &graph.edges {
        if e.from == e.to {
            extra_h[e.from] = 2;
            if let Some(l) = &e.label {
                self_label_w[e.from] = self_label_w[e.from].max(l.width().min(MAX_LABEL));
            }
        }
    }
    for (width, height) in box_w.iter_mut().zip(&extra_h) {
        if *height > 0 {
            *width = (*width).max(7);
        }
    }
    (extra_h, self_label_w)
}

fn measure_node_sizes(graph: &Graph, extras: &[NodeExtra], wrapped: &[Vec<String>]) -> NodeSizes {
    let n = graph.nodes.len();
    let mut box_w: Vec<usize> = (0..n)
        .map(|i| match &extras[i] {
            NodeExtra::Frame(sub) => {
                let title_w = fit_label(&graph.nodes[i].label, WRAP_WIDTH).width();
                (sub.w + 2).max(title_w + 4)
            }
            NodeExtra::Compartments(sections) => {
                sections.iter().flatten().map(|l| l.width()).max().unwrap_or(1).max(1) + 2 * PAD + 2
            }
            NodeExtra::Plain => wrapped[i].iter().map(|l| l.width()).max().unwrap_or(1).max(1) + 2 * PAD + 2,
        })
        .collect();
    let box_h: Vec<usize> = (0..n)
        .map(|i| match &extras[i] {
            NodeExtra::Frame(sub) => sub.h + 2,
            NodeExtra::Compartments(sections) => {
                let filled = sections.iter().filter(|s| !s.is_empty()).count();
                sections.iter().map(std::vec::Vec::len).sum::<usize>() + filled.saturating_sub(1) + 2
            }
            NodeExtra::Plain => wrapped[i].len() + 2,
        })
        .collect();

    let (extra_h, self_label_w) = measure_self_loops(graph, &mut box_w);
    let lay_w: Vec<usize> = (0..n)
        .map(|i| {
            box_w[i]
                + if self_label_w[i] > 0 {
                    2 * (self_label_w[i] + 3)
                } else {
                    0
                }
        })
        .collect();
    let lay_h: Vec<usize> = (0..n).map(|i| box_h[i] + extra_h[i]).collect();
    NodeSizes {
        box_w,
        box_h,
        lay_w,
        lay_h,
        extra_h,
        self_label_w,
    }
}

fn layout_canvas(graph: &Graph, extras: &[NodeExtra], max_width: Option<usize>) -> Result<Canvas, Oversize> {
    let n = graph.nodes.len();
    if n == 0 {
        return Err(Oversize::Cells);
    }

    let ranks = compute_ranks(graph);
    let max_rank = *ranks.iter().max().unwrap_or(&0);

    let by_rank = ordered_rank_rows(graph, &ranks, max_rank);

    let wrapped: Vec<Vec<String>> = graph
        .nodes
        .iter()
        .map(|node| wrap_label(&node.label, WRAP_WIDTH, MAX_LINES))
        .collect();
    let sizes = measure_node_sizes(graph, extras, &wrapped);

    let mut placed: Vec<Placed> = (0..n)
        .map(|_| Placed {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            cx: 0,
            cy: 0,
            rank: 0,
        })
        .collect();

    // BT/RL reuse the TD/LR layout, then flip the finished canvas (so text
    // stays readable) into the bottom-up / right-to-left orientation.
    let vertical = matches!(graph.dir, Dir::Down | Dir::Up);
    let plan = if vertical {
        place_td(&ranks, max_rank, &by_rank, &sizes, graph, &mut placed)
    } else {
        place_lr(&ranks, max_rank, &by_rank, &sizes, graph, &mut placed)
    };
    let (canvas_w, canvas_h) = plan.canvas;

    if let Some(mw) = max_width
        && canvas_w > mw
    {
        return Err(Oversize::Width);
    }
    if canvas_w.saturating_mul(canvas_h) > MAX_CANVAS_CELLS {
        return Err(Oversize::Cells);
    }

    let mut canvas = Canvas::new(canvas_w, canvas_h);
    draw_layout_nodes(&mut canvas, graph, extras, &placed, &wrapped);
    draw_layout_edges(&mut canvas, graph, &placed, &plan, vertical);
    canvas.finalize_mask();
    Ok(canvas)
}

fn ordered_rank_rows(graph: &Graph, ranks: &[usize], max_rank: usize) -> Vec<Vec<usize>> {
    let mut by_rank = vec![Vec::new(); max_rank + 1];
    for (idx, &r) in ranks.iter().enumerate() {
        by_rank[r].push(idx);
    }
    order_ranks(&mut by_rank, &graph.edges, ranks);
    by_rank
}

fn draw_layout_nodes(
    canvas: &mut Canvas,
    graph: &Graph,
    extras: &[NodeExtra],
    placed: &[Placed],
    wrapped: &[Vec<String>],
) {
    for (idx, node) in graph.nodes.iter().enumerate() {
        match &extras[idx] {
            NodeExtra::Frame(sub) => draw_frame(canvas, &placed[idx], &node.label, sub),
            NodeExtra::Compartments(sections) => draw_class_box(canvas, &placed[idx], sections),
            NodeExtra::Plain => draw_box(canvas, &placed[idx], &wrapped[idx], node.shape),
        }
    }
}

fn draw_layout_edges(canvas: &mut Canvas, graph: &Graph, placed: &[Placed], plan: &RoutePlan, vertical: bool) {
    for (i, edge) in graph.edges.iter().enumerate() {
        canvas.cur_style = match edge.line {
            LineKind::Solid => STY_SOLID,
            LineKind::Dotted => STY_DOT,
            LineKind::Thick => STY_THICK,
        };
        if edge.from == edge.to {
            route_self(canvas, &placed[edge.from], edge);
            continue;
        }
        let (from, to) = (&placed[edge.from], &placed[edge.to]);
        let adjacent = to.rank == from.rank + 1;
        let bus = plan.band_end[from.rank] + plan.edge_bus[i];
        let lane = plan.lane_base + plan.edge_lane[i];
        match (vertical, adjacent) {
            (true, true) => route_forward(canvas, from, to, edge, bus),
            (true, false) => route_back(canvas, from, to, edge, lane),
            (false, true) => route_forward_lr(canvas, from, to, edge, bus),
            (false, false) => route_back_lr(canvas, from, to, edge, lane),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Item {
    Node(usize),
    Group(usize),
}

fn group_proxies(graph: &Graph) -> HashMap<usize, usize> {
    let mut proxy: HashMap<usize, usize> = HashMap::new();
    for (gi, g) in graph.groups.iter().enumerate() {
        if let Some(&ni) = graph.index.get(&g.id) {
            proxy.insert(ni, gi);
        }
    }

    proxy
}

type ScopedEdges = HashMap<Option<usize>, Vec<(Item, Item, usize)>>;

fn scope_group_edges(graph: &Graph, proxy: &HashMap<usize, usize>) -> (ScopedEdges, Vec<bool>) {
    let group_chain = |g: Option<usize>| -> Vec<usize> {
        let mut chain = Vec::new();
        let mut cur = g;
        while let Some(gi) = cur {
            chain.push(gi);
            cur = graph.groups[gi].parent;
        }
        chain.reverse();
        chain
    };
    let endpoint = |n: usize| -> (Item, Vec<usize>) {
        match proxy.get(&n) {
            Some(&gi) => (Item::Group(gi), group_chain(graph.groups[gi].parent)),
            None => (Item::Node(n), group_chain(graph.node_group[n])),
        }
    };

    let mut scope_edges: HashMap<Option<usize>, Vec<(Item, Item, usize)>> = HashMap::new();
    let mut referenced: Vec<bool> = vec![false; graph.groups.len()];
    for (ei, e) in graph.edges.iter().enumerate() {
        let (item_f, chain_f) = endpoint(e.from);
        let (item_t, chain_t) = endpoint(e.to);
        let k = chain_f.iter().zip(&chain_t).take_while(|(a, b)| a == b).count();
        let scope = k.checked_sub(1).map(|index| chain_f[index]);
        let f = chain_f.get(k).copied().map_or(item_f, Item::Group);
        let t = chain_t.get(k).copied().map_or(item_t, Item::Group);
        if let Item::Group(gi) = f {
            referenced[gi] = true;
        }
        if let Item::Group(gi) = t {
            referenced[gi] = true;
        }
        scope_edges.entry(scope).or_default().push((f, t, ei));
    }

    (scope_edges, referenced)
}

fn render_grouped(graph: &Graph, styles: &MermaidStyles, max_width: Option<usize>) -> Result<MermaidArt, Oversize> {
    let proxy = group_proxies(graph);
    let (scope_edges, referenced) = scope_group_edges(graph, &proxy);
    let mut direct_nodes: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
    for (ni, g) in graph.node_group.iter().enumerate() {
        if !proxy.contains_key(&ni) {
            direct_nodes.entry(*g).or_default().push(ni);
        }
    }
    let mut keep = vec![false; graph.groups.len()];
    for gi in (0..graph.groups.len()).rev() {
        let has_nodes = direct_nodes.get(&Some(gi)).is_some_and(|v| !v.is_empty());
        let has_children = (0..graph.groups.len()).any(|c| graph.groups[c].parent == Some(gi) && keep[c]);
        keep[gi] = has_nodes || has_children || referenced[gi];
    }

    let mut canvas = build_scope(graph, None, &scope_edges, &direct_nodes, &keep, max_width)?;
    match graph.dir {
        Dir::Up => canvas.flip_vertical(),
        Dir::Left => canvas.flip_horizontal(),
        _ => {}
    }
    let (styled_lines, plain_lines) = canvas.to_lines(styles);
    Ok(MermaidArt {
        styled_lines,
        plain_lines,
        warnings: Some(Vec::new()),
        width: 0,
    })
}

fn build_scope(
    graph: &Graph,
    scope: Option<usize>,
    scope_edges: &HashMap<Option<usize>, Vec<(Item, Item, usize)>>,
    direct_nodes: &HashMap<Option<usize>, Vec<usize>>,
    keep: &[bool],
    max_width: Option<usize>,
) -> Result<Canvas, Oversize> {
    let mut items: Vec<Item> = Vec::new();
    if let Some(nodes) = direct_nodes.get(&scope) {
        items.extend(nodes.iter().map(|&n| Item::Node(n)));
    }
    let child_groups: Vec<usize> = (0..graph.groups.len())
        .filter(|&gi| graph.groups[gi].parent == scope && keep[gi])
        .collect();
    items.extend(child_groups.iter().map(|&gi| Item::Group(gi)));

    if items.is_empty() {
        return Ok(Canvas::new(1, 1));
    }

    let mut index_of: HashMap<Item, usize> = HashMap::new();
    let mut nodes: Vec<Node> = Vec::new();
    let mut extras: Vec<NodeExtra> = Vec::new();
    for item in &items {
        index_of.insert(*item, nodes.len());
        match item {
            Item::Node(ni) => {
                nodes.push(Node {
                    label: graph.nodes[*ni].label.clone(),
                    shape: graph.nodes[*ni].shape,
                });
                extras.push(NodeExtra::Plain);
            }
            Item::Group(gi) => {
                let sub = build_scope(graph, Some(*gi), scope_edges, direct_nodes, keep, None)?;
                nodes.push(Node {
                    label: graph.groups[*gi].label.clone(),
                    shape: Shape::Rect,
                });
                extras.push(NodeExtra::Frame(sub));
            }
        }
    }

    let mut edges: Vec<Edge> = Vec::new();
    if let Some(list) = scope_edges.get(&scope) {
        for (f, t, ei) in list {
            let (Some(&fi), Some(&ti)) = (index_of.get(f), index_of.get(t)) else {
                continue;
            };
            let e = &graph.edges[*ei];
            edges.push(Edge {
                from: fi,
                to: ti,
                label: e.label.clone(),
                head_to: e.head_to,
                head_from: e.head_from,
                line: e.line,
            });
        }
    }

    let synth = Graph {
        nodes,
        edges,
        index: HashMap::new(),
        groups: Vec::new(),
        node_group: Vec::new(),
        cur_group: None,
        over_cap: false,
        exceeded: std::rc::Rc::new(std::cell::Cell::new(false)),
        warnings: Vec::new(),
        dir: graph.dir,
    };
    layout_canvas(&synth, &extras, max_width)
}

fn draw_class_box(canvas: &mut Canvas, p: &Placed, sections: &[Vec<String>]) {
    draw_box(canvas, p, &[], Shape::Rect);
    let inner = p.w.saturating_sub(2 * PAD + 2).max(1);
    let mut row = p.y + 1;
    let mut first = true;
    for (si, section) in sections.iter().enumerate() {
        if section.is_empty() {
            continue;
        }
        if !first {
            canvas.set(p.x, row, '├', Cls::Border);
            for x in (p.x + 1)..(p.x + p.w - 1) {
                canvas.set(x, row, '─', Cls::Border);
            }
            canvas.set(p.x + p.w - 1, row, '┤', Cls::Border);
            row += 1;
        }
        first = false;
        for line in section {
            let text = fit_label(line, inner);
            let tx = if si == 0 {
                p.x + 1 + PAD + inner.saturating_sub(text.width()) / 2
            } else {
                p.x + 1 + PAD
            };
            draw_seq_text(canvas, &text, tx, row, Cls::Text);
            row += 1;
        }
    }
}

fn draw_frame(canvas: &mut Canvas, p: &Placed, title: &str, sub: &Canvas) {
    draw_box(canvas, p, &[], Shape::Rect);
    let t = fit_label(title, p.w.saturating_sub(4));
    draw_seq_text(canvas, &format!(" {t} "), p.x + 1, p.y, Cls::Text);
    let ox = p.x + 1 + (p.w - 2 - sub.w) / 2;
    let oy = p.y + 1 + (p.h - 2 - sub.h) / 2;
    canvas.blit(sub, ox, oy);
}

fn bus_spans_td(
    graph: &Graph,
    ranks: &[usize],
    centers: &[usize],
    r: usize,
    exact: bool,
) -> Vec<(usize, usize, usize, usize, usize)> {
    graph
        .edges
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            let jogs = if exact {
                centers[e.from] != centers[e.to]
            } else {
                centers[e.from].abs_diff(centers[e.to]) > 1
            };
            e.from != e.to && ranks[e.from] == r && ranks[e.to] == r + 1 && jogs
        })
        .map(|(i, e)| {
            let a = centers[e.from].min(centers[e.to]);
            let b = centers[e.from].max(centers[e.to]);
            (a, b, e.from, e.to, i)
        })
        .collect()
}

fn lane_spans(
    graph: &Graph,
    ranks: &[usize],
    placed: &[Placed],
    vertical: bool,
) -> Vec<(usize, usize, usize, usize, usize)> {
    graph
        .edges
        .iter()
        .enumerate()
        .filter(|(_, e)| e.from != e.to && ranks[e.to] != ranks[e.from] + 1)
        .map(|(i, e)| {
            let (pf, pt) = (&placed[e.from], &placed[e.to]);
            let (a, b) = if vertical {
                (pf.cy.min(pt.cy), pf.cy.max(pt.cy))
            } else {
                (pf.cx.min(pt.cx), pf.cx.max(pt.cx))
            };
            (a, b, e.from, e.to, i)
        })
        .collect()
}

fn place_td(
    ranks: &[usize],
    max_rank: usize,
    by_rank: &[Vec<usize>],
    sizes: &NodeSizes,
    graph: &Graph,
    placed: &mut [Placed],
) -> RoutePlan {
    let centers = assign_positions(by_rank, &sizes.lay_w, GAP_X, &graph.edges, ranks);
    let (edge_bus, bus_tracks) = assign_bus_tracks(graph, ranks, &centers, max_rank, false);
    let (rank_h, rank_y) = measure_td_rank_bands(by_rank, sizes, max_rank, &bus_tracks);
    let canvas_h = rank_y[max_rank] + rank_h[max_rank];
    let band_end = (0..=max_rank).map(|r| rank_y[r] + rank_h[r]).collect();

    let diagram_w = place_td_nodes(by_rank, sizes, &centers, &rank_h, &rank_y, placed);
    let content_w = measure_td_content_width(graph, ranks, placed, diagram_w);
    let (canvas_w, lane_base, edge_lane) = assign_lanes(graph, ranks, placed, content_w, true);

    RoutePlan {
        canvas: (canvas_w, canvas_h),
        band_end,
        edge_bus,
        lane_base,
        edge_lane,
    }
}

fn assign_bus_tracks(
    graph: &Graph,
    ranks: &[usize],
    centers: &[usize],
    max_rank: usize,
    exact: bool,
) -> (Vec<usize>, Vec<usize>) {
    let mut edge_bus = vec![0usize; graph.edges.len()];
    let mut bus_tracks = vec![0usize; max_rank + 1];
    for (r, tracks) in bus_tracks.iter_mut().enumerate().take(max_rank) {
        let spans = bus_spans_td(graph, ranks, centers, r, exact);
        if spans.is_empty() {
            continue;
        }
        let (assigned, count) = assign_tracks(&spans);
        for (idx, slot) in assigned {
            edge_bus[idx] = slot;
        }
        *tracks = count;
    }
    (edge_bus, bus_tracks)
}

fn measure_td_rank_bands(
    by_rank: &[Vec<usize>],
    sizes: &NodeSizes,
    max_rank: usize,
    bus_tracks: &[usize],
) -> (Vec<usize>, Vec<usize>) {
    let rank_h: Vec<usize> = by_rank
        .iter()
        .map(|row| {
            row.iter()
                .map(|&i| sizes.box_h[i] + sizes.extra_h[i])
                .max()
                .unwrap_or(3)
        })
        .collect();
    let mut rank_y = vec![0usize; max_rank + 1];
    for r in 1..=max_rank {
        let gap = GAP_Y.max(bus_tracks[r - 1] + 1);
        rank_y[r] = rank_y[r - 1] + rank_h[r - 1] + gap;
    }
    (rank_h, rank_y)
}

fn place_td_nodes(
    by_rank: &[Vec<usize>],
    sizes: &NodeSizes,
    centers: &[usize],
    rank_h: &[usize],
    rank_y: &[usize],
    placed: &mut [Placed],
) -> usize {
    let mut diagram_w = 1;
    for (r, row) in by_rank.iter().enumerate() {
        for &idx in row {
            let w = sizes.box_w[idx];
            let h = sizes.box_h[idx];
            let cx = centers[idx];
            let x = cx.saturating_sub(w / 2);
            let y = rank_y[r] + (rank_h[r] - h - sizes.extra_h[idx]) / 2;
            placed[idx] = Placed {
                x,
                y,
                w,
                h,
                cx,
                cy: y + h / 2,
                rank: r,
            };
            diagram_w = extend_td_node_width(diagram_w, x, w, sizes, idx);
        }
    }
    diagram_w
}

fn extend_td_node_width(diagram_w: usize, x: usize, w: usize, sizes: &NodeSizes, idx: usize) -> usize {
    let diagram_w = diagram_w.max(x + w);
    if sizes.extra_h[idx] > 0 && sizes.self_label_w[idx] > 0 {
        return diagram_w.max(x + w + 2 + sizes.self_label_w[idx]);
    }
    diagram_w
}

fn measure_td_content_width(graph: &Graph, ranks: &[usize], placed: &[Placed], diagram_w: usize) -> usize {
    let mut content_w = diagram_w;
    for e in &graph.edges {
        if e.from == e.to {
            continue;
        }
        let Some(label) = &e.label else {
            continue;
        };
        let lw = label.width().min(MAX_LABEL);
        if ranks[e.to] == ranks[e.from] + 1 {
            content_w = content_w.max(placed[e.to].cx + 2 + lw);
        } else {
            content_w = content_w.max(diagram_w + lw + 1);
        }
    }
    content_w
}

fn assign_lanes(
    graph: &Graph,
    ranks: &[usize],
    placed: &[Placed],
    content_extent: usize,
    vertical: bool,
) -> (usize, usize, Vec<usize>) {
    let mut edge_lane = vec![0usize; graph.edges.len()];
    let lanes = lane_spans(graph, ranks, placed, vertical);
    if lanes.is_empty() {
        return (content_extent, 0, edge_lane);
    }
    let (assigned, count) = assign_tracks(&lanes);
    for (idx, slot) in assigned {
        edge_lane[idx] = slot;
    }
    (content_extent + 1 + count, content_extent + 1, edge_lane)
}

fn place_lr(
    ranks: &[usize],
    max_rank: usize,
    by_rank: &[Vec<usize>],
    sizes: &NodeSizes,
    graph: &Graph,
    placed: &mut [Placed],
) -> RoutePlan {
    let col_w: Vec<usize> = by_rank
        .iter()
        .map(|row| row.iter().map(|&i| sizes.box_w[i]).max().unwrap_or(0))
        .collect();

    let base_gap = measure_lr_base_gap(graph, ranks);
    let centers = assign_positions(by_rank, &sizes.lay_h, 1, &graph.edges, ranks);
    let (edge_bus, bus_tracks) = assign_bus_tracks(graph, ranks, &centers, max_rank, true);
    let rank_x = measure_lr_rank_positions(max_rank, &col_w, &bus_tracks, base_gap);
    let canvas_w = rank_x[max_rank] + col_w[max_rank] + measure_lr_self_label_margin(&by_rank[max_rank], sizes);
    let band_end = (0..=max_rank).map(|r| rank_x[r] + col_w[r]).collect();

    let diagram_h = place_lr_nodes(by_rank, sizes, &centers, &rank_x, placed);
    let (canvas_h, lane_base, edge_lane) = assign_lanes(graph, ranks, placed, diagram_h, false);

    RoutePlan {
        canvas: (canvas_w, canvas_h),
        band_end,
        edge_bus,
        lane_base,
        edge_lane,
    }
}

fn measure_lr_base_gap(graph: &Graph, ranks: &[usize]) -> usize {
    let max_label = graph
        .edges
        .iter()
        .filter(|e| e.from == e.to || ranks[e.to] == ranks[e.from] + 1)
        .filter_map(|e| e.label.as_ref().map(|l| l.width().min(MAX_LABEL)))
        .max()
        .unwrap_or(0);
    (GAP_X + 1).max(max_label + 3)
}

fn measure_lr_rank_positions(max_rank: usize, col_w: &[usize], bus_tracks: &[usize], base_gap: usize) -> Vec<usize> {
    let mut rank_x = vec![0usize; max_rank + 1];
    for r in 1..=max_rank {
        let gap = base_gap.max(bus_tracks[r - 1] + 1);
        rank_x[r] = rank_x[r - 1] + col_w[r - 1] + gap;
    }
    rank_x
}

fn measure_lr_self_label_margin(last_rank: &[usize], sizes: &NodeSizes) -> usize {
    last_rank
        .iter()
        .filter(|&&i| sizes.extra_h[i] > 0 && sizes.self_label_w[i] > 0)
        .map(|&i| 2 + sizes.self_label_w[i])
        .max()
        .unwrap_or(0)
}

fn place_lr_nodes(
    by_rank: &[Vec<usize>],
    sizes: &NodeSizes,
    centers: &[usize],
    rank_x: &[usize],
    placed: &mut [Placed],
) -> usize {
    let mut diagram_h = 1;
    for (r, row) in by_rank.iter().enumerate() {
        let x = rank_x[r];
        for &idx in row {
            let w = sizes.box_w[idx];
            let h = sizes.box_h[idx];
            let cy = centers[idx];
            let y = cy.saturating_sub((h + sizes.extra_h[idx]) / 2);
            placed[idx] = Placed {
                x,
                y,
                w,
                h,
                cx: x + w / 2,
                cy: y + h / 2,
                rank: r,
            };
            diagram_h = diagram_h.max(y + h + sizes.extra_h[idx]);
        }
    }

    diagram_h
}

struct RoutePlan {
    canvas: (usize, usize),
    band_end: Vec<usize>,
    edge_bus: Vec<usize>,
    lane_base: usize,
    edge_lane: Vec<usize>,
}

fn assign_tracks(spans: &[(usize, usize, usize, usize, usize)]) -> (Vec<(usize, usize)>, usize) {
    let mut sorted = spans.to_vec();
    sorted.sort_unstable();
    let mut tracks: Vec<Vec<(usize, usize, usize, usize)>> = Vec::new();
    let mut out = Vec::with_capacity(sorted.len());
    for &(s, e, f, t, idx) in &sorted {
        let compatible = |members: &Vec<(usize, usize, usize, usize)>| {
            members
                .iter()
                .all(|&(s2, e2, f2, t2)| e2 + 2 <= s || e + 2 <= s2 || f2 == f || t2 == t)
        };
        let slot = if let Some(x) = tracks.iter().position(compatible) {
            x
        } else {
            tracks.push(Vec::new());
            tracks.len() - 1
        };
        tracks[slot].push((s, e, f, t));
        out.push((idx, slot));
    }
    (out, tracks.len())
}

/// Reorder nodes within each rank to minimize edge crossings (Sugiyama-style
/// barycenter sweeps): alternate down/up passes sort each rank by the mean
/// position of its forward neighbours, keeping the ordering with the fewest
/// crossings between adjacent ranks.
fn order_ranks(by_rank: &mut [Vec<usize>], edges: &[Edge], ranks: &[usize]) {
    let n = ranks.len();
    if by_rank.len() < 2 || n < 3 {
        return;
    }
    let (parents, children) = forward_neighbors(n, edges, ranks);
    let mut pos = vec![0usize; n];
    for row in by_rank.iter() {
        update_rank_positions(row, &mut pos);
    }

    let mut best: Vec<Vec<usize>> = by_rank.to_vec();
    let mut best_crossings = count_crossings(edges, ranks, &pos);
    if best_crossings == 0 {
        return;
    }

    for forward in [true, false].into_iter().cycle().take(8) {
        if forward {
            sweep_ranks(by_rank.iter_mut().skip(1), &parents, &mut pos);
        } else {
            let last = by_rank.len() - 1;
            sweep_ranks(by_rank[..last].iter_mut().rev(), &children, &mut pos);
        }
        let crossings = count_crossings(edges, ranks, &pos);
        if crossings < best_crossings {
            best_crossings = crossings;
            best = by_rank.to_vec();
        }
        if best_crossings == 0 {
            break;
        }
    }

    for (row, best_row) in by_rank.iter_mut().zip(best) {
        *row = best_row;
    }
}

fn sweep_ranks<'a>(rows: impl Iterator<Item = &'a mut Vec<usize>>, neighbors: &[Vec<usize>], pos: &mut [usize]) {
    for row in rows {
        sort_by_barycenter(row, neighbors, pos);
        update_rank_positions(row, pos);
    }
}

fn update_rank_positions(row: &[usize], pos: &mut [usize]) {
    for (index, &node) in row.iter().enumerate() {
        pos[node] = index;
    }
}

fn sort_by_barycenter(row: &mut [usize], neigh: &[Vec<usize>], pos: &[usize]) {
    let mut keyed: Vec<(f64, usize)> = row
        .iter()
        .map(|&v| {
            let key = if neigh[v].is_empty() {
                pos[v] as f64
            } else {
                neigh[v].iter().map(|&u| pos[u] as f64).sum::<f64>() / neigh[v].len() as f64
            };
            (key, v)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (slot, (_, v)) in row.iter_mut().zip(keyed) {
        *slot = v;
    }
}

fn count_crossings(edges: &[Edge], ranks: &[usize], pos: &[usize]) -> usize {
    let adjacent: Vec<(usize, usize, usize)> = edges
        .iter()
        .filter(|e| e.from != e.to && ranks[e.to] == ranks[e.from] + 1)
        .map(|e| (ranks[e.from], pos[e.from], pos[e.to]))
        .collect();
    let mut crossings = 0;
    for (i, a) in adjacent.iter().enumerate() {
        for b in &adjacent[i + 1..] {
            if a.0 == b.0 && ((a.1 < b.1 && a.2 > b.2) || (a.1 > b.1 && a.2 < b.2)) {
                crossings += 1;
            }
        }
    }
    crossings
}

/// Assign a center coordinate (along the cross-axis) to every node so nodes line
/// up under their neighbours. Iterative barycenter relaxation: each node drifts
/// toward the average of its forward neighbours while ranks keep order and a
/// minimum `sep` between boxes, which straightens chains and centers branches.
fn assign_positions(by_rank: &[Vec<usize>], size: &[usize], sep: usize, edges: &[Edge], ranks: &[usize]) -> Vec<usize> {
    let n = size.len();
    let (parents, children) = forward_neighbors(n, edges, ranks);
    let mut pos = vec![0f64; n];
    for row in by_rank {
        let mut x = 0f64;
        for &v in row {
            let half = size[v] as f64 / 2.0;
            x += half;
            pos[v] = x;
            x += half + sep as f64;
        }
    }

    for forward in [true, false].into_iter().cycle().take(10) {
        if forward {
            for row in by_rank.iter() {
                relax_rank(row, &parents, &mut pos, size, sep);
            }
        } else {
            for row in by_rank.iter().rev() {
                relax_rank(row, &children, &mut pos, size, sep);
            }
        }
    }

    let min_left = (0..n)
        .map(|v| pos[v] - size[v] as f64 / 2.0)
        .fold(f64::INFINITY, f64::min);
    let min_left = if min_left.is_finite() { min_left } else { 0.0 };
    (0..n).map(|v| (pos[v] - min_left).round().max(0.0) as usize).collect()
}

fn forward_neighbors(n: usize, edges: &[Edge], ranks: &[usize]) -> (Vec<Vec<usize>>, Vec<Vec<usize>>) {
    let mut parents = vec![Vec::new(); n];
    let mut children = vec![Vec::new(); n];
    for edge in edges {
        if edge.from != edge.to && ranks[edge.to] > ranks[edge.from] {
            parents[edge.to].push(edge.from);
            children[edge.from].push(edge.to);
        }
    }
    (parents, children)
}

fn relax_rank(nodes: &[usize], neigh: &[Vec<usize>], pos: &mut [f64], size: &[usize], sep: usize) {
    let n = nodes.len();
    if n == 0 {
        return;
    }
    let desired: Vec<f64> = nodes
        .iter()
        .map(|&v| {
            if neigh[v].is_empty() {
                pos[v]
            } else {
                neigh[v].iter().map(|&u| pos[u]).sum::<f64>() / neigh[v].len() as f64
            }
        })
        .collect();

    let half = |i: usize| size[nodes[i]] as f64 / 2.0;
    let mut left = vec![0f64; n];
    let mut right = vec![0f64; n];
    for i in 0..n {
        left[i] = if i == 0 {
            desired[i]
        } else {
            desired[i].max(left[i - 1] + half(i - 1) + sep as f64 + half(i))
        };
    }
    for i in (0..n).rev() {
        right[i] = if i == n - 1 {
            desired[i]
        } else {
            desired[i].min(right[i + 1] - half(i + 1) - sep as f64 - half(i))
        };
    }
    for i in 0..n {
        pos[nodes[i]] = (left[i] + right[i]) / 2.0;
    }
    enforce_rank_spacing(nodes, pos, size, sep);
}

fn enforce_rank_spacing(nodes: &[usize], pos: &mut [f64], size: &[usize], sep: usize) {
    let half = |i: usize| size[nodes[i]] as f64 / 2.0;
    let n = nodes.len();
    for i in 1..n {
        let min_p = pos[nodes[i - 1]] + half(i - 1) + sep as f64 + half(i);
        if pos[nodes[i]] < min_p {
            pos[nodes[i]] = min_p;
        }
    }
}

fn wrap_label(label: &str, width: usize, max_lines: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for word in label.split_whitespace() {
        let ww = word.width();
        if ww > width {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            (cur, cur_w) = wrap_long_label_word(word, width, &mut lines);
        } else if cur.is_empty() {
            cur.push_str(word);
            cur_w = ww;
        } else if cur_w + 1 + ww <= width {
            cur.push(' ');
            cur.push_str(word);
            cur_w += 1 + ww;
        } else {
            lines.push(std::mem::take(&mut cur));
            cur.push_str(word);
            cur_w = ww;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    truncate_label_lines(&mut lines, width, max_lines);
    lines
}

fn wrap_long_label_word(word: &str, width: usize, lines: &mut Vec<String>) -> (String, usize) {
    let mut chunk = String::new();
    let mut chunk_width = 0;
    for grapheme in word.graphemes(true) {
        let grapheme_width = grapheme.width();
        if chunk_width + grapheme_width > width && !chunk.is_empty() {
            // Prefer an identifier boundary to a grapheme-by-grapheme break.
            let carry = match chunk.rfind(LABEL_BREAK_CHARS) {
                Some(boundary) => chunk.split_off(boundary + 1),
                None => String::new(),
            };
            chunk_width = carry.width();
            lines.push(std::mem::replace(&mut chunk, carry));
        }
        chunk.push_str(grapheme);
        chunk_width += grapheme_width;
    }
    (chunk, chunk_width)
}

fn truncate_label_lines(lines: &mut Vec<String>, width: usize, max_lines: usize) {
    if lines.len() <= max_lines {
        return;
    }
    lines.truncate(max_lines);
    let Some(last) = lines.last_mut() else { return };
    let target = width.saturating_sub(1).max(1);
    let mut used = 0;
    let mut prefix = String::new();
    for grapheme in last.graphemes(true) {
        let grapheme_width = grapheme.width();
        if used + grapheme_width > target {
            break;
        }
        prefix.push_str(grapheme);
        used += grapheme_width;
    }
    prefix.push('…');
    *last = prefix;
}

fn fit_label(label: &str, inner: usize) -> String {
    if label.width() <= inner {
        return label.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for grapheme in label.graphemes(true) {
        let cw = grapheme.width();
        if used + cw + 1 > inner {
            break;
        }
        out.push_str(grapheme);
        used += cw;
    }
    out.push('…');
    out
}

fn draw_box(canvas: &mut Canvas, p: &Placed, lines: &[String], shape: Shape) {
    let (x, y, w, h) = (p.x, p.y, p.w, p.h);
    let right = x + w - 1;
    let bottom = y + h - 1;

    let (tl, tr, bl, br) = match shape {
        Shape::Round | Shape::Diamond => ('╭', '╮', '╰', '╯'),
        Shape::Rect => ('┌', '┐', '└', '┘'),
    };
    canvas.set(x, y, tl, Cls::Border);
    canvas.set(right, y, tr, Cls::Border);
    canvas.set(x, bottom, bl, Cls::Border);
    canvas.set(right, bottom, br, Cls::Border);

    for cx in (x + 1)..right {
        canvas.add_bits(cx, y, L | R);
        canvas.add_bits(cx, bottom, L | R);
        let top_index = canvas.idx(cx, y);
        let bottom_index = canvas.idx(cx, bottom);
        canvas.cls[top_index] = Cls::Border;
        canvas.cls[bottom_index] = Cls::Border;
    }
    for cy in (y + 1)..bottom {
        canvas.add_bits(x, cy, U | D);
        canvas.add_bits(right, cy, U | D);
        let left_index = canvas.idx(x, cy);
        let right_index = canvas.idx(right, cy);
        canvas.cls[left_index] = Cls::Border;
        canvas.cls[right_index] = Cls::Border;
    }

    for cy in y..=bottom {
        for cx in x..=right {
            let i = canvas.idx(cx, cy);
            canvas.occupied[i] = true;
        }
    }

    let inner = w.saturating_sub(2 * PAD + 2).max(1);
    for (li, line) in lines.iter().enumerate() {
        let row = y + 1 + li;
        let text = fit_label(line, inner);
        let tw = text.width();
        let text_x = x + 1 + PAD + inner.saturating_sub(tw) / 2;
        let mut cur = text_x;
        for grapheme in text.graphemes(true) {
            let cw = grapheme.width();
            if cw == 0 {
                continue;
            }
            canvas.set_grapheme(cur, row, grapheme, Cls::Text);
            // Wide glyphs (CJK, emoji) own a second column; mark it as a
            // continuation so the line builder doesn't emit a stray space.
            for k in 1..cw {
                canvas.set(cur + k, row, CONT, Cls::Text);
            }
            cur += cw;
        }
    }
}

fn route_forward(canvas: &mut Canvas, from: &Placed, to: &Placed, edge: &Edge, bus: usize) {
    let tx = to.cx;
    let bx = if from.cx.abs_diff(tx) <= 1 { tx } else { from.cx };
    let by = from.y + from.h - 1;
    let head_row = to.y - 1;

    canvas.junction(bx, by, D);
    canvas.seg_v(bx, by, bus);
    if bx == tx {
        canvas.seg_v(bx, bus, head_row);
    } else {
        canvas.seg_h(bus, bx, tx);
        canvas.seg_v(tx, bus, head_row);
    }

    if edge.head_to == Head::None {
        canvas.add_bits(tx, head_row, U);
    } else {
        canvas.set(tx, head_row, head_glyph(edge.head_to, '▼'), Cls::Edge);
    }
    if edge.head_from != Head::None {
        canvas.set(bx, by, head_glyph(edge.head_from, '▲'), Cls::Edge);
    }

    if let Some(label) = &edge.label {
        place_label(canvas, label, head_row, tx + 1);
    }
}

fn head_glyph(head: Head, arrow: char) -> char {
    match head {
        Head::Circle => 'o',
        Head::Cross => '×',
        Head::DiamondFill => '◆',
        Head::DiamondOpen => '◇',
        Head::Triangle => match arrow {
            '▼' => '▽',
            '▲' => '△',
            '◄' => '◁',
            '▶' => '▷',
            other => other,
        },
        _ => arrow,
    }
}

fn route_self(canvas: &mut Canvas, p: &Placed, edge: &Edge) {
    let bottom = p.y + p.h - 1;
    let exit_x = p.cx + 1;
    let ret_x = p.x + p.w - 2;
    if ret_x <= exit_x || bottom + 2 >= canvas.h {
        return;
    }
    let (v, h, bl, br) = match edge.line {
        LineKind::Dotted => ('╎', '╌', '╰', '╯'),
        LineKind::Thick => ('┃', '━', '┗', '┛'),
        LineKind::Solid => ('│', '─', '╰', '╯'),
    };
    canvas.junction(exit_x, bottom, D);
    canvas.set(exit_x, bottom + 1, v, Cls::Edge);
    canvas.set(exit_x, bottom + 2, bl, Cls::Edge);
    for x in (exit_x + 1)..ret_x {
        canvas.set(x, bottom + 2, h, Cls::Edge);
    }
    canvas.set(ret_x, bottom + 2, br, Cls::Edge);
    canvas.set(ret_x, bottom + 1, head_glyph(edge.head_to, '▲'), Cls::Edge);
    if let Some(label) = &edge.label {
        place_label(canvas, label, bottom + 1, p.x + p.w + 1);
    }
}

fn route_back(canvas: &mut Canvas, from: &Placed, to: &Placed, edge: &Edge, lane_x: usize) {
    let sx = from.x + from.w - 1;
    let sy = from.cy;
    let tx = to.x + to.w - 1;
    let tyc = to.cy;

    canvas.junction(sx, sy, R);
    canvas.seg_h(sy, sx, lane_x);
    canvas.seg_v(lane_x, sy, tyc);
    canvas.seg_h(tyc, tx + 1, lane_x);

    if edge.head_to == Head::None {
        canvas.add_bits(tx + 1, tyc, R);
    } else {
        canvas.set(tx + 1, tyc, head_glyph(edge.head_to, '◄'), Cls::Edge);
    }
    if edge.head_from != Head::None {
        canvas.set(sx, sy, head_glyph(edge.head_from, '◄'), Cls::Edge);
    }

    if let Some(label) = &edge.label {
        place_label(
            canvas,
            label,
            tyc.saturating_sub(1),
            lane_x.saturating_sub(label.width() + 1),
        );
    }
}

fn route_forward_lr(canvas: &mut Canvas, from: &Placed, to: &Placed, edge: &Edge, bus: usize) {
    let rx = from.x + from.w - 1;
    let ry = from.cy;
    let ly = to.cy;
    let head_col = to.x - 1;

    canvas.junction(rx, ry, R);
    canvas.seg_h(ry, rx, bus);
    if ry == ly {
        canvas.seg_h(ry, bus, head_col);
    } else {
        canvas.seg_v(bus, ry, ly);
        canvas.seg_h(ly, bus, head_col);
    }

    if edge.head_to == Head::None {
        canvas.add_bits(head_col, ly, R);
    } else {
        canvas.set(head_col, ly, head_glyph(edge.head_to, '▶'), Cls::Edge);
    }
    if edge.head_from != Head::None {
        canvas.set(rx, ry, head_glyph(edge.head_from, '◄'), Cls::Edge);
    }

    if let Some(label) = &edge.label {
        place_label(canvas, label, ly.saturating_sub(1), bus + 1);
    }
}

fn route_back_lr(canvas: &mut Canvas, from: &Placed, to: &Placed, edge: &Edge, lane_y: usize) {
    let sx = from.cx;
    let sy = from.y + from.h - 1;
    let tx = to.cx;
    let ty = to.y + to.h - 1;

    canvas.junction(sx, sy, D);
    canvas.seg_v(sx, sy, lane_y);
    canvas.seg_h(lane_y, sx, tx);
    canvas.seg_v(tx, lane_y, ty + 1);

    if edge.head_to == Head::None {
        canvas.add_bits(tx, ty + 1, D);
    } else {
        canvas.set(tx, ty + 1, head_glyph(edge.head_to, '▲'), Cls::Edge);
    }
    if edge.head_from != Head::None {
        canvas.set(sx, sy, head_glyph(edge.head_from, '▲'), Cls::Edge);
    }

    if let Some(label) = &edge.label {
        place_label(canvas, label, lane_y.saturating_sub(1), (sx + tx) / 2);
    }
}

fn place_label(canvas: &mut Canvas, label: &str, row: usize, start_x: usize) {
    if row >= canvas.h {
        return;
    }
    let text = fit_label(label, MAX_LABEL);
    let mut x = start_x;
    for grapheme in text.graphemes(true) {
        let cw = grapheme.width();
        if cw == 0 {
            continue;
        }
        if x + cw > canvas.w {
            break;
        }
        let blocked = (0..cw).any(|k| {
            let i = canvas.idx(x + k, row);
            canvas.ch[i] != ' ' || canvas.mask[i] != 0 || canvas.occupied[i]
        });
        if blocked {
            break;
        }
        canvas.set_grapheme(x, row, grapheme, Cls::EdgeLabel);
        for k in 1..cw {
            canvas.set(x + k, row, CONT, Cls::EdgeLabel);
        }
        x += cw;
    }
}

fn compute_ranks(graph: &Graph) -> Vec<usize> {
    let n = graph.nodes.len();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for e in &graph.edges {
        if e.from != e.to {
            children[e.from].push(e.to);
            indeg[e.to] += 1;
        }
    }

    let mut color = vec![0u8; n];
    let mut dag: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut order: Vec<usize> = Vec::with_capacity(n);

    let roots: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    for start in roots.iter().copied().chain(0..n) {
        if color[start] == 0 {
            dfs_dag(start, &children, &mut color, &mut dag, &mut order);
        }
    }

    let mut rank = vec![0usize; n];
    for &u in order.iter().rev() {
        for &v in &dag[u] {
            rank[v] = rank[v].max(rank[u] + 1);
        }
    }
    rank
}

fn dfs_dag(start: usize, children: &[Vec<usize>], color: &mut [u8], dag: &mut [Vec<usize>], order: &mut Vec<usize>) {
    let mut stack: Vec<(usize, usize)> = vec![(start, 0)];
    color[start] = 1;
    while let Some(frame) = stack.last_mut() {
        let u = frame.0;
        if frame.1 < children[u].len() {
            let v = children[u][frame.1];
            frame.1 += 1;
            if color[v] == 1 {
                continue;
            }
            dag[u].push(v);
            if color[v] == 0 {
                color[v] = 1;
                stack.push((v, 0));
            }
        } else {
            color[u] = 2;
            order.push(u);
            stack.pop();
        }
    }
}

const SEQ_GAP: usize = 5;
const SEQ_OPS: &[(&str, bool, SeqHead)] = &[
    ("-->>", true, SeqHead::Arrow),
    ("->>", false, SeqHead::Arrow),
    ("--x", true, SeqHead::Cross),
    ("-x", false, SeqHead::Cross),
    ("--)", true, SeqHead::Arrow),
    ("-)", false, SeqHead::Arrow),
    ("-->", true, SeqHead::Arrow),
    ("->", false, SeqHead::Arrow),
];

#[derive(Clone, Copy, PartialEq)]
enum SeqHead {
    Arrow,
    Cross,
}

enum NoteAnchor {
    Over(usize, usize),
    Left(usize),
    Right(usize),
}

enum SeqItem {
    Message {
        from: usize,
        to: usize,
        text: Option<String>,
        dashed: bool,
        head: SeqHead,
    },
    Note {
        anchor: NoteAnchor,
        text: String,
    },
    Divider {
        text: String,
    },
}

struct Sequence {
    exceeded: std::rc::Rc<std::cell::Cell<bool>>,
    labels: Vec<String>,
    index: HashMap<String, usize>,
    items: Vec<SeqItem>,
}

impl Sequence {
    fn ensure_item_capacity(&self) -> Option<()> {
        if self.items.len() >= MAX_EDGES {
            self.exceeded.set(true);
            return None;
        }
        Some(())
    }

    fn participant(&mut self, id: &str, label: Option<&str>) -> Option<usize> {
        if let Some(&i) = self.index.get(id) {
            if let Some(label) = label {
                self.labels[i] = label.to_string();
            }
            return Some(i);
        }
        if self.labels.len() >= MAX_NODES {
            self.exceeded.set(true);
            return None;
        }
        self.index.insert(id.to_string(), self.labels.len());
        self.labels.push(label.unwrap_or(id).to_string());
        Some(self.labels.len() - 1)
    }
}

const SEQUENCE_IGNORED_COMMANDS: &[&str] = &[
    "activate",
    "deactivate",
    "create",
    "destroy",
    "title",
    "acctitle",
    "accdescr",
    "links",
    "link",
    "properties",
];

fn parse_sequence(src: &str, exceeded: &std::rc::Rc<std::cell::Cell<bool>>) -> Option<Sequence> {
    let mut statements: Vec<String> = Vec::new();
    for raw_line in src.lines() {
        split_statements(raw_line, &mut statements);
    }
    let header = statements.first()?;
    if !header
        .split_whitespace()
        .next()?
        .eq_ignore_ascii_case("sequencediagram")
    {
        return None;
    }

    let mut seq = Sequence {
        exceeded: exceeded.clone(),
        labels: Vec::new(),
        index: HashMap::new(),
        items: Vec::new(),
    };
    let mut autonumber = false;
    let mut msg_count = 0usize;
    let mut blocks: Vec<bool> = Vec::new();

    for st in &statements[1..] {
        let first = st.split_whitespace().next().unwrap_or("");
        match first.to_ascii_lowercase().as_str() {
            "participant" | "actor" => {
                register_sequence_participant(&mut seq, st[first.len()..].trim())?;
            }
            "autonumber" => autonumber = true,
            command if SEQUENCE_IGNORED_COMMANDS.contains(&command) => {}
            "note" => {
                let rest = st[first.len()..].trim();
                let (text_part, anchor) = parse_note_anchor(rest, &mut seq)?;
                seq.ensure_item_capacity()?;
                seq.items.push(SeqItem::Note {
                    anchor,
                    text: text_part,
                });
            }
            command if apply_sequence_block(&mut seq, &mut blocks, command, st)? => {}
            _ => append_sequence_message(&mut seq, st, autonumber, &mut msg_count)?,
        }
    }

    if seq.labels.is_empty() {
        return None;
    }
    Some(seq)
}

fn apply_sequence_block(seq: &mut Sequence, blocks: &mut Vec<bool>, command: &str, st: &str) -> Option<bool> {
    match command {
        "loop" | "alt" | "opt" | "par" | "critical" | "break" => {
            blocks.push(true);
            append_sequence_divider(seq, st)?;
        }
        "else" | "and" | "option" => {
            if blocks.last() == Some(&true) {
                append_sequence_divider(seq, st)?;
            }
        }
        "rect" | "box" => blocks.push(false),
        "end" => {
            if blocks.pop() == Some(true) {
                append_sequence_divider(seq, "end")?;
            }
        }
        _ => return Some(false),
    }
    Some(true)
}

fn register_sequence_participant(seq: &mut Sequence, rest: &str) -> Option<()> {
    if rest.is_empty() {
        return None;
    }
    let (id, label) = match rest.split_once(" as ") {
        Some((id, label)) => (id.trim(), Some(clean_label(label))),
        None => (rest, None),
    };
    seq.participant(id, label.as_deref())?;
    Some(())
}

fn append_sequence_divider(seq: &mut Sequence, text: &str) -> Option<()> {
    seq.ensure_item_capacity()?;
    seq.items.push(SeqItem::Divider {
        text: decode_html_entities(text),
    });
    Some(())
}

fn append_sequence_message(seq: &mut Sequence, statement: &str, autonumber: bool, msg_count: &mut usize) -> Option<()> {
    let (from, to, mut text, dashed, head) = parse_seq_message(statement, seq)?;
    if autonumber {
        *msg_count += 1;
        text = Some(match text {
            Some(t) => format!("{msg_count}. {t}"),
            None => format!("{msg_count}."),
        });
    }
    seq.ensure_item_capacity()?;
    seq.items.push(SeqItem::Message {
        from,
        to,
        text,
        dashed,
        head,
    });
    Some(())
}

fn parse_note_anchor(rest: &str, seq: &mut Sequence) -> Option<(String, NoteAnchor)> {
    let lower = rest.to_ascii_lowercase();
    let (ids_and_text, kind) = if let Some(r) = lower.strip_prefix("over ") {
        (&rest[rest.len() - r.len()..], 0u8)
    } else if let Some(r) = lower.strip_prefix("left of ") {
        (&rest[rest.len() - r.len()..], 1)
    } else {
        let r = lower.strip_prefix("right of ")?;
        (&rest[rest.len() - r.len()..], 2)
    };
    let (ids, text) = ids_and_text.split_once(':')?;
    let text = decode_html_entities(text.trim());
    let mut parts = ids.split(',').map(str::trim).filter(|s| !s.is_empty());
    let a = seq.participant(parts.next()?, None)?;
    let anchor = match kind {
        0 => {
            let b = match parts.next() {
                Some(id) => seq.participant(id, None)?,
                None => a,
            };
            NoteAnchor::Over(a.min(b), a.max(b))
        }
        1 => NoteAnchor::Left(a),
        _ => NoteAnchor::Right(a),
    };
    Some((text, anchor))
}

fn parse_seq_message(st: &str, seq: &mut Sequence) -> Option<(usize, usize, Option<String>, bool, SeqHead)> {
    let mut found: Option<(usize, &str, bool, SeqHead)> = None;
    for (pos, _) in st.char_indices() {
        for &(op, dashed, head) in SEQ_OPS {
            if st[pos..].starts_with(op) {
                found = Some((pos, op, dashed, head));
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    let (pos, op, dashed, head) = found?;
    let from_id = st[..pos].trim();
    if from_id.is_empty() {
        return None;
    }
    let rest = st[pos + op.len()..].trim_start().trim_start_matches(['+', '-']);
    let (to_id, text) = match rest.split_once(':') {
        Some((to, text)) => (to.trim(), non_empty(decode_html_entities(text.trim()))),
        None => (rest.trim(), None),
    };
    if to_id.is_empty() {
        return None;
    }
    let from = seq.participant(from_id, None)?;
    let to = seq.participant(to_id, None)?;
    Some((from, to, text, dashed, head))
}

fn note_geometry(xs: &[usize], anchor: &NoteAnchor, text_w: usize) -> (usize, usize) {
    match *anchor {
        NoteAnchor::Over(l, r) => {
            let center = (xs[l] + xs[r]) / 2;
            let w = (xs[r] - xs[l] + 5).max(text_w + 2 * PAD + 2);
            (center.saturating_sub(w / 2), w)
        }
        NoteAnchor::Left(i) => {
            let w = text_w + 2 * PAD + 2;
            (xs[i].saturating_sub(2 + w - 1), w)
        }
        NoteAnchor::Right(i) => (xs[i] + 2, text_w + 2 * PAD + 2),
    }
}

fn layout_sequence(seq: &Sequence, styles: &MermaidStyles, max_width: Option<usize>) -> Result<MermaidArt, Oversize> {
    let labels: Vec<String> = seq.labels.iter().map(|l| fit_label(l, WRAP_WIDTH)).collect();
    let box_w: Vec<usize> = labels.iter().map(|l| l.width().max(1) + 2 * PAD + 2).collect();
    let box_h = 3usize;

    let xs = sequence_positions(seq, &box_w);
    let canvas_w = measure_sequence_width(seq, &xs, &box_w);
    let (rows, bottom_top) = sequence_item_rows(seq, box_h);
    let canvas_h = bottom_top + box_h;
    check_sequence_canvas_size(canvas_w, canvas_h, max_width)?;

    let mut canvas = Canvas::new(canvas_w, canvas_h);
    draw_sequence_participants(&mut canvas, &labels, &xs, &box_w, box_h, bottom_top);
    draw_sequence_notes(&mut canvas, seq, &xs, &rows);
    draw_sequence_lifelines(&mut canvas, &xs, box_h, bottom_top);
    draw_sequence_items(&mut canvas, seq, &xs, &rows);

    canvas.finalize_mask();
    let (styled_lines, plain_lines) = canvas.to_lines(styles);
    Ok(MermaidArt {
        styled_lines,
        plain_lines,
        warnings: Some(Vec::new()),
        width: 0,
    })
}

fn check_sequence_canvas_size(canvas_w: usize, canvas_h: usize, max_width: Option<usize>) -> Result<(), Oversize> {
    if let Some(mw) = max_width
        && canvas_w > mw
    {
        return Err(Oversize::Width);
    }
    if canvas_w.saturating_mul(canvas_h) > MAX_CANVAS_CELLS {
        return Err(Oversize::Cells);
    }
    Ok(())
}

fn measure_sequence_width(seq: &Sequence, xs: &[usize], box_w: &[usize]) -> usize {
    let n = seq.labels.len();
    let mut canvas_w = xs[n - 1] + box_w[n - 1].div_ceil(2) + 1;
    for item in &seq.items {
        match item {
            SeqItem::Message { from, to, text, .. } if from == to => {
                canvas_w = canvas_w.max(xs[*from] + 5 + sequence_item_text_width(text.as_deref()) + 1);
            }
            SeqItem::Note { anchor, text } => {
                let (x, w) = note_geometry(xs, anchor, text.width());
                canvas_w = canvas_w.max(x + w + 1);
            }
            SeqItem::Divider { text } => {
                canvas_w = canvas_w.max(text.width() + 4);
            }
            _ => {}
        }
    }
    canvas_w
}

fn sequence_item_rows(seq: &Sequence, box_h: usize) -> (Vec<usize>, usize) {
    let mut rows = Vec::with_capacity(seq.items.len());
    let mut y = box_h + 1;
    for item in &seq.items {
        rows.push(y);
        y += sequence_item_height(item);
    }
    (rows, y)
}

fn sequence_item_height(item: &SeqItem) -> usize {
    match item {
        SeqItem::Message { from, to, .. } if from == to => 4,
        SeqItem::Message { text, .. } if text.is_some() => 3,
        SeqItem::Message { .. } => 2,
        SeqItem::Note { .. } => 4,
        SeqItem::Divider { .. } => 2,
    }
}

fn draw_sequence_participants(
    canvas: &mut Canvas,
    labels: &[String],
    xs: &[usize],
    box_w: &[usize],
    box_h: usize,
    bottom_top: usize,
) {
    for (i, label) in labels.iter().enumerate() {
        for by in [0, bottom_top] {
            let p = Placed {
                x: xs[i].saturating_sub(box_w[i] / 2),
                y: by,
                w: box_w[i],
                h: box_h,
                cx: xs[i],
                cy: by + 1,
                rank: 0,
            };
            draw_box(canvas, &p, std::slice::from_ref(label), Shape::Rect);
        }
    }
}

fn draw_sequence_notes(canvas: &mut Canvas, seq: &Sequence, xs: &[usize], rows: &[usize]) {
    for (item, &r) in seq.items.iter().zip(rows) {
        if let SeqItem::Note { anchor, text } = item {
            let (x, w) = note_geometry(xs, anchor, text.width());
            let p = Placed {
                x,
                y: r,
                w,
                h: 3,
                cx: x + w / 2,
                cy: r + 1,
                rank: 0,
            };
            draw_box(canvas, &p, std::slice::from_ref(text), Shape::Rect);
        }
    }
}

fn draw_sequence_lifelines(canvas: &mut Canvas, xs: &[usize], box_h: usize, bottom_top: usize) {
    for &x in xs {
        canvas.junction(x, box_h - 1, D);
        canvas.seg_v(x, box_h, bottom_top - 1);
        canvas.junction(x, bottom_top, U);
    }
}

fn sequence_item_text_width(text: Option<&str>) -> usize {
    text.map_or(0, unicode_width::UnicodeWidthStr::width)
}

fn sequence_positions(seq: &Sequence, box_w: &[usize]) -> Vec<usize> {
    let n = seq.labels.len();
    let mut gaps: Vec<usize> = (0..n.saturating_sub(1))
        .map(|i| SEQ_GAP.max(box_w[i].div_ceil(2) + box_w[i + 1].div_ceil(2) + 1))
        .collect();

    let mut reqs: Vec<(usize, usize, usize)> = Vec::new();
    for item in &seq.items {
        match item {
            SeqItem::Message { from, to, text, .. } => {
                let tw = sequence_item_text_width(text.as_deref());
                if from != to {
                    let (l, r) = (*from.min(to), *from.max(to));
                    reqs.push((l, r, (tw + 2).max(4)));
                } else if *from + 1 < n {
                    reqs.push((*from, *from + 1, 5 + tw + 2));
                }
            }
            SeqItem::Note { anchor, text } => {
                append_note_gap_requirements(&mut reqs, anchor, text.width(), n);
            }
            SeqItem::Divider { .. } => {}
        }
    }
    reqs.sort_by_key(|&(l, r, _)| r - l);
    for (l, r, need) in reqs {
        let cur: usize = gaps[l..r].iter().sum();
        if cur < need {
            gaps[r - 1] += need - cur;
        }
    }

    let mut xs = vec![0usize; n];
    xs[0] = box_w[0] / 2;
    for i in 1..n {
        xs[i] = xs[i - 1] + gaps[i - 1];
    }

    xs
}

fn append_note_gap_requirements(reqs: &mut Vec<(usize, usize, usize)>, anchor: &NoteAnchor, tw: usize, n: usize) {
    match *anchor {
        NoteAnchor::Over(l, r) if l < r => reqs.push((l, r, tw.saturating_sub(1))),
        NoteAnchor::Over(i, _) => {
            let half = (tw + 4).div_ceil(2) + 2;
            if i > 0 {
                reqs.push((i - 1, i, half));
            }
            if i + 1 < n {
                reqs.push((i, i + 1, half));
            }
        }
        NoteAnchor::Left(i) if i > 0 => reqs.push((i - 1, i, tw + 7)),
        NoteAnchor::Right(i) if i + 1 < n => reqs.push((i, i + 1, tw + 7)),
        _ => {}
    }
}

fn draw_sequence_items(canvas: &mut Canvas, seq: &Sequence, xs: &[usize], rows: &[usize]) {
    for (item, &r) in seq.items.iter().zip(rows) {
        match item {
            SeqItem::Message {
                from,
                to,
                text,
                dashed,
                head,
            } => {
                let line_ch = if *dashed { '╌' } else { '─' };
                if from == to {
                    draw_sequence_self_message(canvas, xs[*from], r, line_ch, head, text.as_deref());
                } else {
                    draw_sequence_arrow(canvas, xs[*from], xs[*to], r, line_ch, head, text.as_deref());
                }
            }
            SeqItem::Note { .. } => {}
            SeqItem::Divider { text } => {
                (0..canvas.w).for_each(|x| canvas.set(x, r, '─', Cls::Edge));
                let label = fit_label(text, canvas.w.saturating_sub(4));
                draw_seq_text(canvas, format!(" {label} ").as_str(), 2, r, Cls::EdgeLabel);
            }
        }
    }
}

fn draw_sequence_self_message(
    canvas: &mut Canvas,
    x: usize,
    row: usize,
    line_ch: char,
    head: &SeqHead,
    text: Option<&str>,
) {
    canvas.junction(x, row, R);
    canvas.set(x + 1, row, line_ch, Cls::Edge);
    canvas.set(x + 2, row, line_ch, Cls::Edge);
    canvas.set(x + 3, row, '╮', Cls::Edge);
    canvas.set(x + 3, row + 1, '│', Cls::Edge);
    let head_ch = if *head == SeqHead::Cross { '×' } else { '◄' };
    canvas.set(x + 1, row + 2, head_ch, Cls::Edge);
    canvas.set(x + 2, row + 2, line_ch, Cls::Edge);
    canvas.set(x + 3, row + 2, '╯', Cls::Edge);
    if let Some(text) = text {
        draw_seq_text(canvas, text, x + 5, row + 1, Cls::Text);
    }
}

fn draw_sequence_arrow(
    canvas: &mut Canvas,
    from: usize,
    to: usize,
    row: usize,
    line_ch: char,
    head: &SeqHead,
    text: Option<&str>,
) {
    let rightward = to > from;
    let arrow_row = if text.is_some() { row + 1 } else { row };
    let (lo, hi) = (from.min(to), from.max(to));
    canvas.junction(from, arrow_row, if rightward { R } else { L });
    for x in (lo + 1)..hi {
        canvas.set(x, arrow_row, line_ch, Cls::Edge);
    }
    let head_ch = match (head, rightward) {
        (SeqHead::Cross, _) => '×',
        (SeqHead::Arrow, true) => '▶',
        (SeqHead::Arrow, false) => '◄',
    };
    let head_x = if rightward { to - 1 } else { to + 1 };
    canvas.set(head_x, arrow_row, head_ch, Cls::Edge);
    if let Some(text) = text {
        let span = hi - lo - 1;
        let label = fit_label(text, span.max(1));
        let text_x = lo + 1 + span.saturating_sub(label.width()) / 2;
        draw_seq_text(canvas, &label, text_x, row, Cls::Text);
    }
}

fn draw_seq_text(canvas: &mut Canvas, text: &str, x: usize, y: usize, cls: Cls) {
    let mut cur = x;
    for grapheme in text.graphemes(true) {
        let cw = grapheme.width();
        if cw == 0 {
            continue;
        }
        for k in 0..cw {
            if cur + k < canvas.w && y < canvas.h {
                let i = canvas.idx(cur + k, y);
                canvas.mask[i] = 0;
            }
            if k == 0 {
                canvas.set_grapheme(cur, y, grapheme, cls);
            } else {
                canvas.set(cur + k, y, CONT, cls);
            }
        }
        cur += cw;
    }
}

#[cfg(test)]
mod parser_tests {
    use super::*;

    #[test]
    fn link_heads_styles_labels_and_end_positions() {
        use Head::{Arrow, Circle, Cross};
        use LineKind::{Dotted, Solid, Thick};
        let cases = [
            ("  -->A", Head::None, Arrow, Solid, None, 5),
            ("o--x A", Circle, Cross, Solid, None, 4),
            ("x==o;", Cross, Circle, Thick, None, 4),
            ("<-.->| yes |B", Arrow, Arrow, Dotted, Some("yes"), 12),
            ("-->|open", Head::None, Arrow, Solid, Some("open"), 8),
            ("--X", Head::None, Head::None, Solid, None, 2),
            ("-->| |B", Head::None, Arrow, Solid, None, 6),
            ("-- text ==>B", Head::None, Arrow, Thick, Some("text"), 11),
            ("-. text --o B", Head::None, Circle, Dotted, Some("text"), 11),
            ("-- label ---B", Head::None, Head::None, Solid, Some("label"), 12),
            ("-- text <B", Head::None, Head::None, Solid, None, 2),
            ("-- >B", Head::None, Head::None, Solid, None, 2),
        ];
        for (input, left, right, line, label, end) in cases {
            let chars: Vec<char> = input.chars().collect();
            let actual = parse_link(&chars, 0).expect(input);
            assert_eq!((actual.0, actual.1), (left, right), "{input}");
            assert!(actual.2 == line, "{input}");
            assert_eq!(actual.3.as_deref(), label, "{input}");
            assert_eq!(actual.4, end, "{input}");
        }
        assert!(parse_link(&['o', 'A'], 0).is_none());
    }

    #[test]
    fn sequence_items_keep_declaration_and_block_order() {
        let exceeded = Default::default();
        let source = "sequenceDiagram\n\
            ACTOR A as \"Alice\"\nparticipant B\nparticipant B as Bob\n\
            A->>B: first\nautonumber\nactivate A\nelse ignored\nend\n\
            ALT choice\nNote over B,A: \"wait &amp; see\"\nA--xB\nELSE other\n\
            rect red\noption ignored\nend\nB->>C: done\nend\n";
        let sequence = parse_sequence(source, &exceeded).expect("valid sequence");
        assert_eq!(sequence.labels, ["Alice", "Bob", "C"]);
        assert!(!exceeded.get());
        let items: Vec<_> = sequence.items.iter().map(describe_sequence_item).collect();
        assert_eq!(
            items,
            [
                "0 -> 1: first",
                "ALT choice",
                "note 0-1: \"wait & see\"",
                "0 --x 1: 1.",
                "ELSE other",
                "1 -> 2: 2. done",
                "end",
            ]
        );
        assert!(parse_sequence("sequenceDiagram\nparticipant", &exceeded).is_none());
        assert!(parse_sequence("sequenceDiagram\nend", &exceeded).is_none());
        assert!(parse_sequence("sequenceDiagram\nA->>", &exceeded).is_none());
    }

    fn describe_sequence_item(item: &SeqItem) -> String {
        match item {
            SeqItem::Message {
                from,
                to,
                text,
                dashed,
                head,
            } => {
                let line = if *dashed { "--" } else { "-" };
                let head = if *head == SeqHead::Cross { 'x' } else { '>' };
                format!("{from} {line}{head} {to}: {}", text.as_deref().unwrap_or(""))
            }
            SeqItem::Note {
                anchor: NoteAnchor::Over(left, right),
                text,
            } => {
                format!("note {left}-{right}: {text}")
            }
            SeqItem::Divider { text } => text.clone(),
            _ => panic!("unexpected note anchor"),
        }
    }

    #[test]
    fn sequence_items_obey_item_capacity() {
        let mut source = String::from("sequenceDiagram\nparticipant A\nloop test\n");
        source.push_str(&"else branch\n".repeat(MAX_EDGES - 1));
        let exceeded = Default::default();
        let sequence = parse_sequence(&source, &exceeded).expect("exactly at capacity");
        assert_eq!(sequence.items.len(), MAX_EDGES);
        assert!(!exceeded.get());
        for overflow in ["loop extra", "else extra", "end", "A->>A: extra"] {
            let exceeded = Default::default();
            assert!(parse_sequence(&format!("{source}{overflow}\n"), &exceeded).is_none());
            assert!(exceeded.get(), "{overflow}");
        }
    }
}
