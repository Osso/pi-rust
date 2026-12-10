use super::*;

pub(super) fn parse_state(src: &str, exceeded: &std::rc::Rc<std::cell::Cell<bool>>) -> Option<Graph> {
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
        let (to_id, label, tail) = split_transition_target(rhs);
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

/// Splits the text after `-->` into the target id, its optional `: label` and the remaining
/// chained transitions (starting at the next `-->`).
fn split_transition_target(rhs: &str) -> (&str, Option<String>, &str) {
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
    (to_id, label, tail)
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
