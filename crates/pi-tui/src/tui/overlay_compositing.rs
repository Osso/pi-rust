use super::*;

impl TuiBase {
    pub(crate) fn composite_overlays(
        &self,
        lines: Vec<JsString>,
        term_width: usize,
        term_height: usize,
    ) -> Vec<JsString> {
        if self.inner.overlay_stack.borrow().is_empty() {
            return lines;
        }
        let mut result = lines;
        let mut rendered: Vec<(Vec<JsString>, i64, i64, usize)> = Vec::new();
        let mut min_lines_needed = result.len();
        for entry in self.visible_overlays_by_focus() {
            let overlay = Self::render_overlay(&entry, term_width, term_height);
            min_lines_needed = min_lines_needed.max((overlay.1 as usize) + overlay.0.len());
            rendered.push(overlay);
        }
        let working_height = result.len().max(term_height).max(min_lines_needed);
        result.resize(working_height, JsString::default());
        let viewport_start = working_height.saturating_sub(term_height);
        for overlay in rendered {
            Self::composite_overlay_rows(&mut result, overlay, viewport_start, term_width);
        }
        result
    }

    fn visible_overlays_by_focus(&self) -> Vec<OverlayEntryRef> {
        let mut visible_entries: Vec<OverlayEntryRef> = self
            .inner
            .overlay_stack
            .borrow()
            .iter()
            .filter(|entry| self.is_overlay_visible(entry))
            .cloned()
            .collect();
        visible_entries.sort_by_key(|entry| entry.borrow().focus_order);
        visible_entries
    }

    /// Renders an overlay at its layout width, capped at its max height; returns its lines, row,
    /// column and render width.
    fn render_overlay(
        entry: &OverlayEntryRef,
        term_width: usize,
        term_height: usize,
    ) -> (Vec<JsString>, i64, i64, usize) {
        let (component, options) = {
            let entry = entry.borrow();
            (entry.component.clone(), entry.options.clone())
        };
        let first = Self::resolve_overlay_layout(options.as_ref(), 0, term_width, term_height);
        let mut overlay_lines = component.borrow_mut().render(first.width);
        if overlay_lines.len() > first.max_height {
            overlay_lines.truncate(first.max_height);
        }
        let layout = Self::resolve_overlay_layout(options.as_ref(), overlay_lines.len(), term_width, term_height);
        (overlay_lines, layout.row, layout.col, first.width)
    }

    fn composite_overlay_rows(
        result: &mut [JsString],
        overlay: (Vec<JsString>, i64, i64, usize),
        viewport_start: usize,
        term_width: usize,
    ) {
        let (overlay_lines, row, col, width) = overlay;
        for (index, line) in overlay_lines.into_iter().enumerate() {
            let target = viewport_start as i64 + row + index as i64;
            if target < 0 || target as usize >= result.len() {
                continue;
            }
            let truncated = if visible_width(&line) > width {
                slice_by_column(&line, 0, width, true)
            } else {
                line
            };
            let target = target as usize;
            result[target] = composite_tui_line(&result[target], &truncated, col as usize, width, term_width);
        }
    }

    pub(super) fn resolve_overlay_layout(
        options: Option<&OverlayOptions>,
        overlay_height: usize,
        term_width: usize,
        term_height: usize,
    ) -> OverlayLayout {
        let default = OverlayOptions::default();
        let options = options.unwrap_or(&default);
        let margin = options.margin.unwrap_or_default();
        let margin_top = margin.top.unwrap_or(0).max(0);
        let margin_right = margin.right.unwrap_or(0).max(0);
        let margin_bottom = margin.bottom.unwrap_or(0).max(0);
        let margin_left = margin.left.unwrap_or(0).max(0);
        let avail_width = (term_width as i64 - margin_left - margin_right).max(1);
        let avail_height = (term_height as i64 - margin_top - margin_bottom).max(1);

        let mut width = parse_size_value(options.width, term_width).unwrap_or_else(|| 80_f64.min(avail_width as f64));
        if let Some(min_width) = options.min_width {
            width = width.max(min_width as f64);
        }
        width = width.max(1.0).min(avail_width as f64);

        let max_height = parse_size_value(options.max_height, term_height)
            .unwrap_or(avail_height as f64)
            .max(1.0)
            .min(avail_height as f64);
        let effective_height = (overlay_height as f64).min(max_height);

        let row = match options.row {
            Some(SizeValue::Percent(percent)) => {
                let max_row = (avail_height as f64 - effective_height).max(0.0);
                margin_top + (max_row * percent / 100.0).floor() as i64
            }
            Some(SizeValue::Absolute(value)) => value as i64,
            None => resolve_anchor_row(
                options.anchor.unwrap_or(OverlayAnchor::Center),
                effective_height as i64,
                avail_height,
                margin_top,
            ),
        };
        let col = match options.col {
            Some(SizeValue::Percent(percent)) => {
                let max_col = (avail_width as f64 - width).max(0.0);
                margin_left + (max_col * percent / 100.0).floor() as i64
            }
            Some(SizeValue::Absolute(value)) => value as i64,
            None => resolve_anchor_col(
                options.anchor.unwrap_or(OverlayAnchor::Center),
                width as i64,
                avail_width,
                margin_left,
            ),
        };
        let row = row + options.offset_y.unwrap_or(0);
        let col = col + options.offset_x.unwrap_or(0);
        let row = row
            .min(term_height as i64 - margin_bottom - effective_height as i64)
            .max(margin_top);
        let col = col
            .min(term_width as i64 - margin_right - width as i64)
            .max(margin_left);

        OverlayLayout {
            width: width as usize,
            row,
            col,
            max_height: max_height as usize,
        }
    }

    /// Normalize every non-image line and end it with [`SEGMENT_RESET`], dropping cursor markers.
    /// Runs on every line of every frame, so the common line takes one pass and one allocation.
    pub(crate) fn apply_line_resets(lines: &mut [JsString]) {
        for line in lines.iter_mut() {
            let units = line.units();
            if has_image_sequence(units) {
                continue;
            }
            if units_contain_escape_sequence(units, CURSOR_MARKER) {
                let without_cursor_markers = line.replace(CURSOR_MARKER, "");
                *line = normalize_terminal_output(&without_cursor_markers) + SEGMENT_RESET;
                continue;
            }
            let mut normalized = Vec::with_capacity(units.len() + SEGMENT_RESET.len());
            normalize_terminal_units_into(units, &mut normalized);
            normalized.extend(SEGMENT_RESET.encode_utf16());
            *line = JsString::from_utf16(normalized);
        }
    }

    pub(crate) fn extract_cursor_position(lines: &mut [JsString], height: usize) -> Option<CursorPosition> {
        let viewport_top = lines.len().saturating_sub(height);
        for row in (viewport_top..lines.len()).rev() {
            let line = &lines[row];
            let Some(marker_index) = line.find(CURSOR_MARKER) else {
                continue;
            };
            let before_marker = line.slice(0, marker_index);
            let col = visible_width(&before_marker);
            lines[row] = line.replace(CURSOR_MARKER, "");
            return Some(CursorPosition { row, col });
        }
        None
    }

    pub(super) fn apply_fixed_cells(&self, lines: Vec<JsString>) -> Vec<JsString> {
        let mut result = lines;
        for state in self.fixed_cells() {
            let state = state.borrow();
            if state.disposed || state.value.is_empty() {
                continue;
            }
            let (Some(row), Some(col)) = (state.row, state.col) else {
                continue;
            };
            if row < 0 || row as usize >= result.len() {
                continue;
            }
            let row = row as usize;
            if let Some(patched) = patch_fixed_cell_line(&result[row], col, &state.value, false) {
                result[row] = patched;
            }
        }
        result
    }
}
