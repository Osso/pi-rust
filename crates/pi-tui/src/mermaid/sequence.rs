use super::*;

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
pub(super) enum SeqHead {
    Arrow,
    Cross,
}

pub(super) enum NoteAnchor {
    Over(usize, usize),
    Left(usize),
    Right(usize),
}

pub(super) enum SeqItem {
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

pub(super) struct Sequence {
    exceeded: std::rc::Rc<std::cell::Cell<bool>>,
    pub(super) labels: Vec<String>,
    index: HashMap<String, usize>,
    pub(super) items: Vec<SeqItem>,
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

pub(super) fn parse_sequence(src: &str, exceeded: &std::rc::Rc<std::cell::Cell<bool>>) -> Option<Sequence> {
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

pub(super) fn layout_sequence(
    seq: &Sequence,
    styles: &MermaidStyles,
    max_width: Option<usize>,
) -> Result<MermaidArt, Oversize> {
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

pub(super) fn draw_seq_text(canvas: &mut Canvas, text: &str, x: usize, y: usize, cls: Cls) {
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
