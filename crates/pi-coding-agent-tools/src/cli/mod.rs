pub use pi_coding_agent_data::cli::*;
pub mod list_extensions;
pub mod list_tools;

use pi_js_compat::js_json::JsString;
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
    let rule = widths.map(|width| JsString::from("-".repeat(width)));
    let join = |cells: [&JsString; N]| {
        let padded = cells
            .iter()
            .zip(&widths)
            .map(|(cell, width)| (*cell).clone() + " ".repeat(width - visible_width(*cell)));
        JsString::join(padded, "  ").trim_end()
    };
    let mut lines = vec![join(headers), join(rule.each_ref())];
    lines.extend(rows.into_iter().map(join));
    lines
}
