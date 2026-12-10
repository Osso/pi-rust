use super::*;

pub(super) const U: u8 = 1;
pub(super) const D: u8 = 2;
pub(super) const L: u8 = 4;
pub(super) const R: u8 = 8;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Cls {
    Empty,
    Border,
    Text,
    Edge,
    EdgeLabel,
}

pub(super) const STY_DOT: u8 = 1;
pub(super) const STY_THICK: u8 = 2;
pub(super) const STY_SOLID: u8 = 4;

pub(super) struct Canvas {
    pub(super) w: usize,
    pub(super) h: usize,
    pub(super) ch: Vec<char>,
    suffix: Vec<String>,
    pub(super) cls: Vec<Cls>,
    pub(super) mask: Vec<u8>,
    style: Vec<u8>,
    pub(super) occupied: Vec<bool>,
    pub(super) cur_style: u8,
}

impl Canvas {
    pub(super) fn new(w: usize, h: usize) -> Self {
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

    pub(super) fn idx(&self, x: usize, y: usize) -> usize {
        y * self.w + x
    }

    pub(super) fn set(&mut self, x: usize, y: usize, c: char, cls: Cls) {
        if x >= self.w || y >= self.h {
            return;
        }
        let i = self.idx(x, y);
        self.ch[i] = c;
        self.suffix[i].clear();
        self.cls[i] = cls;
    }

    pub(super) fn set_grapheme(&mut self, x: usize, y: usize, grapheme: &str, cls: Cls) {
        let Some(first) = grapheme.chars().next() else { return };
        if x >= self.w || y >= self.h {
            return;
        }
        self.set(x, y, first, cls);
        let i = self.idx(x, y);
        self.suffix[i].push_str(&grapheme[first.len_utf8()..]);
    }

    pub(super) fn add_bits(&mut self, x: usize, y: usize, bits: u8) {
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

    pub(super) fn blit(&mut self, sub: &Canvas, ox: usize, oy: usize) {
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

    pub(super) fn junction(&mut self, x: usize, y: usize, bits: u8) {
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

    pub(super) fn seg_v(&mut self, x: usize, y0: usize, y1: usize) {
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

    pub(super) fn seg_h(&mut self, y: usize, x0: usize, x1: usize) {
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

    pub(super) fn finalize_mask(&mut self) {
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
    pub(super) fn flip_vertical(&mut self) {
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
    pub(super) fn flip_horizontal(&mut self) {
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

    pub(super) fn to_lines(&self, styles: &MermaidStyles) -> (Vec<Line>, Vec<String>) {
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
