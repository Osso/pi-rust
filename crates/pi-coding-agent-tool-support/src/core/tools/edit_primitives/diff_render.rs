//! Unified patch and numbered display diff generation with context lines and skipped-line markers.

use super::*;

/// Generates a standard unified patch with file headers only.
pub fn generate_unified_patch(
    path: impl Into<JsString>,
    old_content: impl Into<JsString>,
    new_content: impl Into<JsString>,
    context_lines: usize,
) -> JsString {
    let path = path.into();
    let path = &path;
    let old_content = old_content.into();
    let old_content = &old_content;
    let new_content = new_content.into();
    let new_content = &new_content;

    jsdiff::create_two_files_patch(path, old_content, new_content, context_lines)
}

/// Generates a display-oriented diff string with line numbers and context.
pub fn generate_diff_string(
    old_content: impl Into<JsString>,
    new_content: impl Into<JsString>,
    context_lines: usize,
) -> DiffStringResult {
    let old_content = old_content.into();
    let old_content = &old_content;
    let new_content = new_content.into();
    let new_content = &new_content;

    let parts = jsdiff::diff_lines(old_content, new_content);
    let old_lines = old_content.split('\n').collect::<Vec<_>>();
    let new_lines = new_content.split('\n').collect::<Vec<_>>();
    let line_num_width = old_lines.len().max(new_lines.len()).to_string().len();

    let mut renderer = DiffRenderer {
        output: Vec::new(),
        old_line_num: 1,
        new_line_num: 1,
        line_num_width,
        first_changed_line: None,
    };
    let mut last_was_change = false;
    for (index, part) in parts.iter().enumerate() {
        if part.added || part.removed {
            renderer.push_change(part);
            last_was_change = true;
            continue;
        }
        let next_part_is_change = parts.get(index + 1).is_some_and(|next| next.added || next.removed);
        renderer.push_context(part, context_lines, last_was_change, next_part_is_change);
        last_was_change = false;
    }

    DiffStringResult {
        diff: JsString::join(renderer.output, "\n"),
        first_changed_line: renderer.first_changed_line,
    }
}

struct DiffRenderer {
    output: Vec<JsString>,
    old_line_num: usize,
    new_line_num: usize,
    line_num_width: usize,
    first_changed_line: Option<usize>,
}

impl DiffRenderer {
    fn push_change(&mut self, part: &Part) {
        self.first_changed_line.get_or_insert(self.new_line_num);
        for line in split_part_lines(&part.value) {
            if part.added {
                self.output.push(
                    JsString::from(format!("+{:>width$} ", self.new_line_num, width = self.line_num_width)) + line,
                );
                self.new_line_num += 1;
            } else {
                self.output.push(
                    JsString::from(format!("-{:>width$} ", self.old_line_num, width = self.line_num_width)) + line,
                );
                self.old_line_num += 1;
            }
        }
    }

    fn push_context(&mut self, part: &Part, context_lines: usize, has_leading_change: bool, has_trailing_change: bool) {
        let raw = split_part_lines(&part.value);
        if has_leading_change && has_trailing_change {
            self.push_surrounded_context(&raw, context_lines);
        } else if has_leading_change {
            self.push_trailing_context(&raw, context_lines);
        } else if has_trailing_change {
            self.push_leading_context(&raw, context_lines);
        } else {
            self.skip_lines(raw.len());
        }
    }

    fn push_surrounded_context(&mut self, raw: &[JsString], context_lines: usize) {
        if raw.len() <= context_lines * 2 {
            self.push_context_lines(raw);
            return;
        }
        self.push_context_lines(&raw[..context_lines]);
        let skipped = raw.len() - context_lines * 2;
        self.push_skipped(skipped);
        self.push_context_lines(&raw[raw.len() - context_lines..]);
    }

    fn push_trailing_context(&mut self, raw: &[JsString], context_lines: usize) {
        let shown = context_lines.min(raw.len());
        self.push_context_lines(&raw[..shown]);
        let skipped = raw.len() - shown;
        if skipped > 0 {
            self.push_skipped(skipped);
        }
    }

    fn push_leading_context(&mut self, raw: &[JsString], context_lines: usize) {
        let skipped = raw.len().saturating_sub(context_lines);
        if skipped > 0 {
            self.push_skipped(skipped);
        }
        self.push_context_lines(&raw[skipped..]);
    }

    fn push_context_lines(&mut self, lines: &[JsString]) {
        for line in lines {
            self.output
                .push(JsString::from(format!(" {:>width$} ", self.old_line_num, width = self.line_num_width)) + line);
            self.old_line_num += 1;
            self.new_line_num += 1;
        }
    }

    fn push_skipped(&mut self, skipped: usize) {
        self.output
            .push(format!(" {} ...", " ".repeat(self.line_num_width)).into());
        self.skip_lines(skipped);
    }

    fn skip_lines(&mut self, skipped: usize) {
        self.old_line_num += skipped;
        self.new_line_num += skipped;
    }
}

fn split_part_lines(value: &JsString) -> Vec<JsString> {
    let mut raw = value.split('\n').collect::<Vec<_>>();
    if raw.last().is_some_and(JsString::is_empty) {
        raw.pop();
    }
    raw
}
