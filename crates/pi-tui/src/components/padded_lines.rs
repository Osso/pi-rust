//! Ported from `packages/tui/src/components/padded-lines.ts`.

use pi_js_compat::js_json::JsString;

use crate::utils::slice_with_width;

pub(super) struct PaddedLines {
    pub lines: Vec<JsString>,
    pub left_margin: JsString,
    pub right_margin: JsString,
}

pub(super) fn render_padded_lines(
    width: usize,
    padding: usize,
    mut render_lines: impl FnMut(usize) -> Vec<JsString>,
) -> PaddedLines {
    let left = padding.min(width.saturating_sub(1) / 2);
    let columns = (width - 2 * left).max(1);
    let left_margin = JsString::from(" ".repeat(left));
    if left > 0 && columns == 1 {
        let lines = render_lines(2);
        if lines.iter().any(|line| slice_with_width(line, 0, 1, false).width == 2) {
            return PaddedLines {
                lines,
                right_margin: left_margin.slice(1, left),
                left_margin,
            };
        }
    }
    PaddedLines {
        lines: render_lines(columns),
        right_margin: left_margin.clone(),
        left_margin,
    }
}
