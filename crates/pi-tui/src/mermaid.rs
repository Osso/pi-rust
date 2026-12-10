// Adapted from xai-org/grok-build; Apache-2.0. See docs/porting/vendor/grok-mermaid-PROVENANCE.md.
//! Self-contained terminal renderer for Mermaid diagrams.
//!
//! Renders flowchart, sequence, state, class, and ER diagrams as Unicode art.
//! Unsupported input and layouts exceeding the renderer's bounds return `None`.
//! Scalar input is required; callers must preserve non-scalar UTF-16 source.

#[path = "mermaid/canvas.rs"]
mod canvas;
#[path = "mermaid/class_parser.rs"]
mod class_parser;
#[path = "mermaid/drawing.rs"]
mod drawing;
#[path = "mermaid/flow_parser.rs"]
mod flow_parser;
#[path = "mermaid/layout.rs"]
mod layout;
#[path = "mermaid/placement.rs"]
mod placement;
#[path = "mermaid/ranking.rs"]
mod ranking;
#[path = "mermaid/sequence.rs"]
mod sequence;
#[path = "mermaid/state_parser.rs"]
mod state_parser;

use canvas::{Canvas, Cls, D, L, R, STY_DOT, STY_SOLID, STY_THICK, U};
use class_parser::{parse_class, parse_er, render_class};
use drawing::{
    draw_box, fit_label, route_back, route_back_lr, route_forward, route_forward_lr, route_self, wrap_label,
};
use flow_parser::{
    clean_label, decode_html_entities, is_id_char, non_empty, parse_graph, split_statements, statement_direction,
};
use layout::{NodeExtra, NodeSizes, Placed, layout_canvas, layout_flowchart, render_grouped};
use placement::{RoutePlan, place_lr, place_td};
use ranking::{assign_positions, compute_ranks, order_ranks};
use sequence::{draw_seq_text, layout_sequence, parse_sequence};
use state_parser::parse_state;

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
        render_non_flowchart(src, styles, max_width)?
    };
    art.width = art.plain_lines.iter().map(|line| line.width()).max().unwrap_or(0);
    Some(art)
}

fn render_non_flowchart(src: &str, styles: &MermaidStyles, max_width: Option<usize>) -> Option<MermaidArt> {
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
        result.ok()
    } else {
        if exceeded.get() {
            return None;
        }
        let body = src.trim_end();
        let (prefix, dropped) = body.rsplit_once('\n')?;
        let mut art = draw(prefix)?.ok()?;
        art.warnings = Some(vec![format!("dropped, unreadable final line: \"{}\"", dropped.trim())]);
        Some(art)
    }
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

#[cfg(test)]
mod parser_tests {
    use super::flow_parser::parse_link;
    use super::sequence::{NoteAnchor, SeqHead, SeqItem};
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
