pub use pi_coding_agent_data::cli::*;
pub mod list_extensions;
pub mod list_tools;

use pi_js_compat::js_json::JsString;
use pi_js_compat::string::is_js_whitespace_unit;
use pi_tui::visible_width;

/// Space-padded columns with a dashed rule under the header; trailing whitespace trimmed.
fn format_table<'a, const N: usize>(
    headers: [&JsString; N],
    rows: impl Iterator<Item = [&'a JsString; N]>,
) -> Vec<JsString> {
    let rows: Vec<_> = rows.collect();
    let mut widths = headers.map(visible_width);
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(visible_width(*cell));
        }
    }
    let rule = JsString::join(widths.map(|width| "-".repeat(width)), "  ");
    let mut lines = vec![format_row(headers, &widths), rule];
    lines.extend(rows.into_iter().map(|row| format_row(row, &widths)));
    lines
}

fn format_row<const N: usize>(cells: [&JsString; N], widths: &[usize; N]) -> JsString {
    let mut line = Vec::new();
    for (index, cell) in cells.into_iter().enumerate() {
        line.extend_from_slice(cell.units());
        if index + 1 < N {
            let padding = widths[index] - visible_width(cell);
            line.extend(std::iter::repeat_n(u16::from(b' '), padding + 2));
        }
    }
    while line.last().is_some_and(|&unit| is_js_whitespace_unit(unit)) {
        line.pop();
    }
    JsString::from_utf16(line)
}
