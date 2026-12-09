//! Table rendering for `Markdown`: cell wrapping, rows, borders and column width allocation.

use super::*;

impl Markdown {
    fn longest_table_word_width(text: &JsString, limit: usize) -> usize {
        let mut widest = 0;
        for word in text
            .units()
            .split(|unit| pi_js_compat::string::is_js_whitespace_unit(*unit))
        {
            if word.is_empty() {
                continue;
            }
            widest = widest.max(visible_width(JsString::from_utf16(word.to_vec())));
            if widest >= limit {
                return limit;
            }
        }
        widest
    }

    fn wrap_cell_text(text: &JsString, max_width: usize, style_prefix: Option<&JsString>) -> Vec<JsString> {
        let mut lines = wrap_text_with_ansi(text, max_width.max(1));
        let last_line = lines.len().saturating_sub(1);
        for (index, line) in lines.iter_mut().enumerate() {
            if index < last_line {
                line.push_str(WRAPPED_CELL_STYLE_RESET);
            }
            if let Some(style_prefix) = style_prefix {
                line.push_str(style_prefix);
            }
        }
        lines
    }

    fn render_table_row(
        &self,
        cells: &[TableCell],
        column_widths: &[usize],
        align: &[Option<Align>],
        style_context: Option<&InlineStyleContext>,
        bold: bool,
        lines: &mut Vec<JsString>,
    ) {
        let row_cell_lines: Vec<Vec<JsString>> = cells
            .iter()
            .enumerate()
            .map(|(index, cell)| {
                let text = self.render_inline_tokens(&cell.tokens, style_context);
                Self::wrap_cell_text(
                    &text,
                    column_widths[index],
                    style_context.map(|context| &context.style_prefix),
                )
            })
            .collect();
        let row_line_count = row_cell_lines.iter().map(Vec::len).max().unwrap_or(0);
        for line_index in 0..row_line_count {
            let parts: Vec<JsString> = row_cell_lines
                .iter()
                .enumerate()
                .map(|(column, cell_lines)| {
                    let text = cell_lines.get(line_index).cloned().unwrap_or_default();
                    let padded = pad_table_cell(&text, column_widths[column], align.get(column).copied().flatten());
                    if bold { self.theme.bold(&padded) } else { padded }
                })
                .collect();
            lines.push(JsString::from("│ ") + JsString::join(parts, " │ ") + JsString::from(" │"));
        }
    }

    /// Per-column natural width, longest unbreakable word (capped) and wide-character presence.
    fn measure_table_columns(
        &self,
        header: &[TableCell],
        rows: &[Vec<TableCell>],
        style_context: Option<&InlineStyleContext>,
    ) -> TableColumnMeasures {
        const MAX_UNBROKEN_WORD_WIDTH: usize = 30;
        let num_cols = header.len();
        let mut measured = TableColumnMeasures {
            natural_widths: vec![0; num_cols],
            min_word_widths: vec![MIN_TABLE_COLUMN_WIDTH; num_cols],
            has_wide_characters: vec![false; num_cols],
        };
        for row in std::iter::once(header).chain(rows.iter().map(Vec::as_slice)) {
            for (index, cell) in row.iter().enumerate() {
                let text = self.render_inline_tokens(&cell.tokens, style_context);
                measured.natural_widths[index] = measured.natural_widths[index].max(visible_width(&text));
                if measured.min_word_widths[index] < MAX_UNBROKEN_WORD_WIDTH {
                    measured.min_word_widths[index] = measured.min_word_widths[index]
                        .max(Self::longest_table_word_width(&text, MAX_UNBROKEN_WORD_WIDTH));
                }
                if !measured.has_wide_characters[index] {
                    measured.has_wide_characters[index] = contains_wide_grapheme(&text);
                }
            }
        }
        measured
    }

    pub(super) fn render_table(
        &self,
        token: &Token,
        available_width: usize,
        next_token_type: Option<&str>,
        style_context: Option<&InlineStyleContext>,
    ) -> Vec<JsString> {
        let Token::Table {
            header,
            align,
            rows,
            raw,
            ..
        } = token
        else {
            unreachable!("render_table requires a table token");
        };
        let mut lines: Vec<JsString> = Vec::new();
        let num_cols = header.len();
        if num_cols == 0 {
            return lines;
        }

        let border_overhead = 3 * num_cols + 1;
        let available_for_cells = available_width as isize - border_overhead as isize;
        if available_for_cells < num_cols as isize {
            let mut fallback_lines = if raw.is_empty() {
                Vec::new()
            } else {
                wrap_text_with_ansi(raw, available_width)
            };
            if next_token_type.is_some_and(|next| next != "space") {
                fallback_lines.push(JsString::default());
            }
            return fallback_lines;
        }
        let available_for_cells = available_for_cells as usize;

        let measured = self.measure_table_columns(header, rows, style_context);
        let column_widths = calculate_table_column_widths(
            &measured.natural_widths,
            &measured.min_word_widths,
            &measured.has_wide_characters,
            available_for_cells,
            available_width,
            border_overhead,
        );

        lines.push(table_border(&column_widths, "┌─", "─┬─", "─┐"));

        self.render_table_row(header, &column_widths, align, style_context, true, &mut lines);

        let separator_line = table_border(&column_widths, "├─", "─┼─", "─┤");
        lines.push(separator_line.clone());

        for (row_index, row) in rows.iter().enumerate() {
            self.render_table_row(row, &column_widths, align, style_context, false, &mut lines);
            if row_index + 1 < rows.len() {
                lines.push(separator_line.clone());
            }
        }

        lines.push(table_border(&column_widths, "└─", "─┴─", "─┘"));

        if next_token_type.is_some_and(|next| next != "space") {
            lines.push(JsString::default());
        }
        lines
    }
}

fn calculate_table_column_widths(
    natural_widths: &[usize],
    min_word_widths: &[usize],
    has_wide_characters: &[bool],
    available_for_cells: usize,
    available_width: usize,
    border_overhead: usize,
) -> Vec<usize> {
    let min_column_widths = allocate_minimum_column_widths(min_word_widths, has_wide_characters, available_for_cells);
    let min_cells_width: usize = min_column_widths.iter().sum();
    let fitted_widths: Vec<usize> = natural_widths
        .iter()
        .zip(&min_column_widths)
        .map(|(natural, minimum)| (*natural).max(*minimum))
        .collect();
    if fitted_widths.iter().sum::<usize>() + border_overhead <= available_width {
        return fitted_widths;
    }

    let extra_width = available_for_cells.saturating_sub(min_cells_width);
    let mut column_widths = proportionally_grow_table_columns(&min_column_widths, natural_widths, extra_width);

    let allocated: usize = column_widths.iter().sum();
    distribute_remaining_column_growth(
        &mut column_widths,
        natural_widths,
        available_for_cells.saturating_sub(allocated),
    );
    column_widths
}

fn proportionally_grow_table_columns(
    min_column_widths: &[usize],
    natural_widths: &[usize],
    extra_width: usize,
) -> Vec<usize> {
    let total_growth: usize = natural_widths
        .iter()
        .zip(min_column_widths)
        .map(|(natural, minimum)| natural.saturating_sub(*minimum))
        .sum();
    min_column_widths
        .iter()
        .zip(natural_widths)
        .map(|(minimum, natural)| {
            let delta = natural.saturating_sub(*minimum);
            let growth = if total_growth == 0 {
                0
            } else {
                ((delta as f64 / total_growth as f64) * extra_width as f64).floor() as usize
            };
            *minimum + growth
        })
        .collect()
}

fn allocate_minimum_column_widths(
    min_word_widths: &[usize],
    has_wide_characters: &[bool],
    available_for_cells: usize,
) -> Vec<usize> {
    if min_word_widths.iter().sum::<usize>() <= available_for_cells {
        return min_word_widths.to_vec();
    }

    let wide_floors: Vec<usize> = min_word_widths
        .iter()
        .zip(has_wide_characters)
        .map(|(width, has_wide)| {
            if *has_wide {
                (*width).min(WIDE_TABLE_COLUMN_WIDTH)
            } else {
                MIN_TABLE_COLUMN_WIDTH
            }
        })
        .collect();
    let mut column_widths = if wide_floors.iter().sum::<usize>() <= available_for_cells {
        wide_floors
    } else {
        vec![MIN_TABLE_COLUMN_WIDTH; min_word_widths.len()]
    };
    let minimum_width: usize = column_widths.iter().sum();
    let remaining = available_for_cells - minimum_width;
    distribute_minimum_column_growth(&mut column_widths, min_word_widths, remaining);
    column_widths
}

fn distribute_minimum_column_growth(column_widths: &mut [usize], min_word_widths: &[usize], remaining: usize) {
    if remaining == 0 {
        return;
    }
    let weights: Vec<usize> = min_word_widths
        .iter()
        .zip(column_widths.iter())
        .map(|(word_width, column_width)| word_width.saturating_sub(*column_width))
        .collect();
    let total_weight: usize = weights.iter().sum();
    let growth: Vec<usize> = weights
        .iter()
        .map(|weight| {
            if total_weight == 0 {
                0
            } else {
                ((*weight as f64 / total_weight as f64) * remaining as f64).floor() as usize
            }
        })
        .collect();
    for (column_width, growth) in column_widths.iter_mut().zip(&growth) {
        *column_width += growth;
    }
    let allocated: usize = growth.iter().sum();
    for column_width in column_widths.iter_mut().take(remaining.saturating_sub(allocated)) {
        *column_width += 1;
    }
}

fn distribute_remaining_column_growth(column_widths: &mut [usize], natural_widths: &[usize], mut remaining: usize) {
    while remaining > 0 {
        let mut grew = false;
        for (column_width, natural_width) in column_widths.iter_mut().zip(natural_widths) {
            if remaining == 0 {
                break;
            }
            if *column_width < *natural_width {
                *column_width += 1;
                remaining -= 1;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
}

struct TableColumnMeasures {
    natural_widths: Vec<usize>,
    min_word_widths: Vec<usize>,
    has_wide_characters: Vec<bool>,
}

/// A horizontal table rule: `left`, one `─` run per column joined by `junction`, then `right`.
fn table_border(column_widths: &[usize], left: &str, junction: &str, right: &str) -> JsString {
    let cells: Vec<JsString> = column_widths
        .iter()
        .map(|width| JsString::from("─".repeat(*width)))
        .collect();
    JsString::from(left) + JsString::join(cells, junction) + JsString::from(right)
}
