use super::*;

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
pub(super) struct ClassInfo {
    annotation: Option<String>,
    attrs: Vec<String>,
    methods: Vec<String>,
}

pub(super) fn parse_class(src: &str, exceeded: &std::rc::Rc<std::cell::Cell<bool>>) -> Option<(Graph, Vec<ClassInfo>)> {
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
        return push_class_annotation(graph, infos, ann);
    }
    if let Some(relation) = parse_class_relation(st) {
        return push_class_relation(graph, infos, relation);
    }
    if let Some((id, member)) = st.split_once(':') {
        return push_class_member(graph, infos, id.trim(), member.trim());
    }
    None
}

/// `<<annotation>> Name`; `ann` is the text after `<<`.
fn push_class_annotation(graph: &mut Graph, infos: &mut Vec<ClassInfo>, ann: &str) -> Option<()> {
    let (ann, rest) = ann.split_once(">>")?;
    let name = rest.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    let idx = graph.node_index(name, None, Shape::Rect)?;
    sync_infos(graph, infos);
    infos[idx].annotation = Some(ann.trim().to_string());
    Some(())
}

/// `Name : member`.
fn push_class_member(graph: &mut Graph, infos: &mut Vec<ClassInfo>, id: &str, member: &str) -> Option<()> {
    if id.is_empty() || id.contains(char::is_whitespace) || member.is_empty() {
        return None;
    }
    let idx = graph.node_index(id, None, Shape::Rect)?;
    sync_infos(graph, infos);
    push_member(&mut infos[idx], member);
    Some(())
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

pub(super) fn parse_er(src: &str, exceeded: &std::rc::Rc<std::cell::Cell<bool>>) -> Option<(Graph, Vec<ClassInfo>)> {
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

pub(super) fn render_class(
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
