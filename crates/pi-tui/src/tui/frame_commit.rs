mod diagnostics;
use diagnostics::{RenderDebug, log_redraw, write_crash_log, write_render_debug};

use super::*;

/// Render-frame state shared by both renderer variants.
#[derive(Debug, Default)]
pub(crate) struct RenderFrameState {
    pub(crate) previous_lines: Vec<JsString>,
    pub(crate) previous_kitty_image_ids: Vec<u32>,
    pub(crate) previous_width: i64,
    pub(crate) previous_height: i64,
    pub(crate) cursor_row: i64,
    pub(crate) hardware_cursor_row: i64,
    pub(crate) max_lines_rendered: usize,
    pub(crate) previous_viewport_top: i64,
}

impl RenderFrameState {
    pub(super) fn reset_for_renderer(&mut self) {
        self.previous_lines.clear();
        self.previous_width = -1;
        self.previous_height = -1;
        self.cursor_row = 0;
        self.hardware_cursor_row = 0;
        self.max_lines_rendered = 0;
        self.previous_viewport_top = 0;
    }
}

/// Terminal cursor state after a frame; the height is part of it because a resize can move the cursor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PlacedCursor {
    /// Row and column, or `None` when the frame has no cursor.
    position: Option<(i64, usize)>,
    visible: bool,
    height: usize,
}

impl PlacedCursor {
    fn for_frame(base: &TuiBase, cursor_pos: Option<CursorPosition>, total_lines: usize, height: usize) -> Self {
        let position = cursor_pos
            .filter(|_| total_lines > 0)
            .map(|cursor| (cursor.row.min(total_lines - 1) as i64, cursor.col));
        Self {
            position,
            visible: position.is_some() && base.get_show_hardware_cursor(),
            height,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CommitVariant {
    pub(crate) check_upward_shrink: bool,
    pub(crate) check_deleted_viewport: bool,
}

fn full_render(
    base: &TuiBase,
    state: &mut RenderFrameState,
    new_lines: &[JsString],
    cursor_pos: Option<CursorPosition>,
    width: usize,
    height: usize,
    clear: bool,
) {
    base.increment_full_redraws();
    let mut buffer = JsString::from("\x1b[?2026h");
    if clear {
        buffer.push_str(delete_kitty_images(&state.previous_kitty_image_ids));
        buffer.push_str("\x1b[2J\x1b[H\x1b[3J");
    }
    buffer.push_str(render_rows_with_prefix(new_lines, "", height));
    buffer.push_str("\x1b[?2026l");
    base.terminal().borrow_mut().write(&buffer);
    state.cursor_row = (new_lines.len() as i64 - 1).max(0);
    state.hardware_cursor_row = state.cursor_row;
    if clear {
        state.max_lines_rendered = new_lines.len();
    } else {
        state.max_lines_rendered = state.max_lines_rendered.max(new_lines.len());
    }
    let buffer_length = height.max(new_lines.len());
    state.previous_viewport_top = (buffer_length as i64 - height as i64).max(0);
    position_hardware_cursor(
        base,
        state,
        PlacedCursor::for_frame(base, cursor_pos, new_lines.len(), height),
    );
    state.previous_lines = new_lines.to_vec();
    state.previous_kitty_image_ids = collect_kitty_image_ids(new_lines);
    state.previous_width = width as i64;
    state.previous_height = height as i64;
}

fn render_rows_with_prefix(lines: &[JsString], row_prefix: &str, max_rows: usize) -> JsString {
    let mut output = JsString::default();
    let mut index = 0;
    while index < lines.len() {
        if index > 0 {
            output.push_str("\r\n");
        }
        let line = &lines[index];
        let reserved_rows = if has_image_sequence(line.units()) {
            get_kitty_image_reserved_rows(lines, index, lines.len() - 1)
        } else {
            1
        };
        if reserved_rows > 1 && reserved_rows <= max_rows {
            output.push_str(row_prefix);
            for _ in 1..reserved_rows {
                output.push_str("\r\n");
                output.push_str(row_prefix);
            }
            output.push_str(format!("\x1b[{}A", reserved_rows - 1));
            output.push_str(line);
            output.push_str(format!("\x1b[{}B", reserved_rows - 1));
            index += reserved_rows;
            continue;
        }
        output.push_str(row_prefix);
        output.push_str(line);
        index += 1;
    }
    output
}

fn repaint_viewport_from(base: &TuiBase, state: &mut RenderFrameState, frame: &CommitFrame<'_>, start_row: usize) {
    let visible = frame.new_lines.get(start_row..).unwrap_or_default();
    let deleted_images = if start_row < state.previous_lines.len() {
        delete_changed_kitty_images(start_row, state.previous_lines.len() - 1, &state.previous_lines)
    } else {
        JsString::default()
    };
    let lines = render_rows_with_prefix(visible, "\x1b[2K", frame.height);
    let mut buffer = JsString::from("\x1b[?2026h");
    buffer.push_str(deleted_images);
    buffer.push_str("\x1b[H");
    buffer.push_str(lines);
    buffer.push_str("\x1b[J\x1b[?2026l");
    base.terminal().borrow_mut().write(&buffer);
    state.cursor_row = (frame.new_lines.len() as i64 - 1).max(0);
    state.hardware_cursor_row = start_row as i64 + (visible.len() as i64 - 1).max(0);
    state.max_lines_rendered = frame.new_lines.len();
    state.previous_viewport_top = start_row.max(frame.new_lines.len().saturating_sub(frame.height)) as i64;
    position_hardware_cursor(
        base,
        state,
        PlacedCursor::for_frame(base, frame.cursor_pos, frame.new_lines.len(), frame.height),
    );
    state.previous_lines = frame.new_lines.to_vec();
    state.previous_kitty_image_ids = collect_kitty_image_ids(frame.new_lines);
    state.previous_width = frame.width as i64;
    state.previous_height = frame.height as i64;
}

pub(crate) struct CommitFrame<'a> {
    pub(crate) variant: CommitVariant,
    pub(crate) new_lines: &'a [JsString],
    pub(crate) cursor_pos: Option<CursorPosition>,
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) allow_full_render: bool,
    pub(crate) repaint_viewport: bool,
    pub(crate) update_scrollback: bool,
}

pub(crate) fn commit_rendered_frame(
    base: &TuiBase,
    frame_state: &RefCell<RenderFrameState>,
    frame: &CommitFrame<'_>,
) -> Result<bool, CallbackError> {
    let mut state = frame_state.borrow_mut();
    let CommitFrame { width, height, .. } = *frame;
    let width_changed = state.previous_width != 0 && state.previous_width != width as i64;
    let height_changed = state.previous_height != 0 && state.previous_height != height as i64;
    let prev_viewport_top = previous_viewport_top(&state, height, height_changed);
    let hardware_cursor_row = state.hardware_cursor_row;
    if let Some(committed) = commit_full_or_repaint(
        base,
        &mut state,
        frame,
        width_changed,
        height_changed,
        prev_viewport_top,
    ) {
        return Ok(committed);
    }

    commit_incremental_frame(base, state, frame, prev_viewport_top, hardware_cursor_row)
}

fn commit_incremental_frame(
    base: &TuiBase,
    mut state: std::cell::RefMut<'_, RenderFrameState>,
    frame: &CommitFrame<'_>,
    prev_viewport_top: i64,
    hardware_cursor_row: i64,
) -> Result<bool, CallbackError> {
    let new_lines = frame.new_lines;
    let changes = find_changed_frame_lines(&state.previous_lines, new_lines);
    let (first_changed, last_changed, _) = changes;
    if first_changed == -1 {
        commit_unchanged_frame(base, &mut state, frame, prev_viewport_top);
        return Ok(true);
    }

    if first_changed >= new_lines.len() as i64 {
        return Ok(commit_deleted_lines(
            base,
            &mut state,
            frame,
            first_changed,
            last_changed,
            prev_viewport_top,
            hardware_cursor_row,
        ));
    }
    if first_changed < prev_viewport_top {
        return Ok(commit_offscreen_change(
            base,
            &mut state,
            frame,
            first_changed,
            prev_viewport_top,
        ));
    }
    commit_changed_lines(base, state, frame, changes, prev_viewport_top, hardware_cursor_row)
}

/// No line changed: only the hardware cursor and viewport bookkeeping move.
fn commit_unchanged_frame(
    base: &TuiBase,
    state: &mut RenderFrameState,
    frame: &CommitFrame<'_>,
    prev_viewport_top: i64,
) {
    let cursor = PlacedCursor::for_frame(base, frame.cursor_pos, frame.new_lines.len(), frame.height);
    if base.placed_cursor() != Some(cursor) {
        position_hardware_cursor(base, state, cursor);
    }
    state.previous_viewport_top = prev_viewport_top;
    state.previous_height = frame.height as i64;
}

fn previous_viewport_top(state: &RenderFrameState, height: usize, height_changed: bool) -> i64 {
    let previous_buffer_length = if state.previous_height > 0 {
        state.previous_viewport_top + state.previous_height
    } else {
        height as i64
    };
    if height_changed {
        (previous_buffer_length - height as i64).max(0)
    } else {
        state.previous_viewport_top
    }
}

fn commit_full_or_repaint(
    base: &TuiBase,
    state: &mut RenderFrameState,
    frame: &CommitFrame<'_>,
    width_changed: bool,
    height_changed: bool,
    prev_viewport_top: i64,
) -> Option<bool> {
    if state.previous_lines.is_empty() && !width_changed && !height_changed {
        return Some(commit_logged_full_render(base, state, frame, "first render", false));
    }
    if let Some(reason) = full_rebuild_reason(base, state, frame, width_changed, height_changed, prev_viewport_top) {
        return Some(commit_logged_full_render(base, state, frame, reason, true));
    }
    if frame.repaint_viewport {
        repaint_viewport_from(base, state, frame, frame.new_lines.len().saturating_sub(frame.height));
        return Some(true);
    }
    if base.get_clear_on_shrink() && frame.new_lines.len() < state.max_lines_rendered && !base.has_overlay_entries() {
        let reason = format!("clearOnShrink (maxLinesRendered={})", state.max_lines_rendered);
        return Some(commit_logged_full_render(base, state, frame, reason, true));
    }
    commit_upward_shrink(base, state, frame, prev_viewport_top)
}

fn commit_logged_full_render(
    base: &TuiBase,
    state: &mut RenderFrameState,
    frame: &CommitFrame<'_>,
    reason: impl AsRef<str>,
    clear: bool,
) -> bool {
    log_redraw(
        base,
        reason.as_ref(),
        state.previous_lines.len(),
        frame.new_lines.len(),
        frame.height,
    );
    if !frame.allow_full_render {
        return false;
    }
    full_render(
        base,
        state,
        frame.new_lines,
        frame.cursor_pos,
        frame.width,
        frame.height,
        clear,
    );
    true
}

fn commit_upward_shrink(
    base: &TuiBase,
    state: &mut RenderFrameState,
    frame: &CommitFrame<'_>,
    prev_viewport_top: i64,
) -> Option<bool> {
    if !frame.variant.check_upward_shrink {
        return None;
    }
    let upward = find_upward_viewport_top_after_shrink(
        state.previous_lines.len(),
        frame.new_lines.len(),
        frame.height,
        prev_viewport_top,
    )?;
    let visible_end = (upward as usize + frame.height).min(frame.new_lines.len());
    let has_images = frame.new_lines[upward as usize..visible_end]
        .iter()
        .any(|line| has_image_sequence(line.units()));
    if has_images {
        let reason = format!("content shrink moved viewport up ({prev_viewport_top} -> {upward})");
        return Some(commit_logged_full_render(base, state, frame, reason, true));
    }
    repaint_viewport_from(base, state, frame, upward as usize);
    Some(true)
}

/// Why the whole frame, scrollback included, must be redrawn; `None` keeps the incremental paths.
fn full_rebuild_reason(
    base: &TuiBase,
    state: &RenderFrameState,
    frame: &CommitFrame<'_>,
    width_changed: bool,
    height_changed: bool,
    prev_viewport_top: i64,
) -> Option<String> {
    let (width, height) = (frame.width, frame.height);
    if width_changed {
        return Some(format!("terminal width changed ({} -> {width})", state.previous_width));
    }
    if height_changed && !base.is_termux_session() {
        return Some(format!(
            "terminal height changed ({} -> {height})",
            state.previous_height
        ));
    }
    let viewport_top = usize::try_from(prev_viewport_top).unwrap_or(0);
    (frame.update_scrollback && scrollback_rows_changed(&state.previous_lines, frame.new_lines, viewport_top))
        .then(|| "scrollback update requested".to_owned())
}

fn scrollback_rows_changed(previous: &[JsString], next: &[JsString], viewport_top: usize) -> bool {
    let scrollback_end = viewport_top.min(previous.len());
    next.get(..scrollback_end) != Some(&previous[..scrollback_end])
}

fn find_changed_frame_lines(previous_lines: &[JsString], new_lines: &[JsString]) -> (i64, i64, bool) {
    let mut first_changed: i64 = -1;
    let mut last_changed: i64 = -1;
    let max_lines = new_lines.len().max(previous_lines.len());
    for index in 0..max_lines {
        let old_line = previous_lines.get(index).cloned().unwrap_or_default();
        let new_line = new_lines.get(index).cloned().unwrap_or_default();
        if old_line != new_line {
            if first_changed == -1 {
                first_changed = index as i64;
            }
            last_changed = index as i64;
        }
    }
    let appended_lines = new_lines.len() > previous_lines.len();
    if appended_lines {
        if first_changed == -1 {
            first_changed = previous_lines.len() as i64;
        }
        last_changed = new_lines.len() as i64 - 1;
    }
    if first_changed != -1 {
        let (expanded_first, expanded_last) = expand_changed_range_for_kitty_images(
            first_changed as usize,
            last_changed as usize,
            previous_lines,
            new_lines,
        );
        first_changed = expanded_first as i64;
        last_changed = expanded_last as i64;
    }
    let append_start = appended_lines && first_changed == previous_lines.len() as i64 && first_changed > 0;
    (first_changed, last_changed, append_start)
}

fn commit_deleted_lines(
    base: &TuiBase,
    state: &mut RenderFrameState,
    frame: &CommitFrame<'_>,
    first_changed: i64,
    last_changed: i64,
    prev_viewport_top: i64,
    hardware_cursor_row: i64,
) -> bool {
    let new_len = frame.new_lines.len();
    if state.previous_lines.len() > new_len {
        let target_row = (new_len as i64 - 1).max(0);
        let extra_lines = state.previous_lines.len() - new_len;
        if let Some(reason) = deleted_tail_rebuild_reason(frame, target_row, prev_viewport_top, extra_lines) {
            return frame.allow_full_render && commit_logged_full_render(base, state, frame, reason, true);
        }
        let mut buffer = begin_changed_frame(state, first_changed, last_changed);
        let line_diff = compute_line_diff(hardware_cursor_row, prev_viewport_top, prev_viewport_top, target_row);
        append_vertical_move(&mut buffer, line_diff);
        buffer.push_str("\r");
        append_deleted_tail_clears(&mut buffer, extra_lines, new_len);
        buffer.push_str("\x1b[?2026l");
        base.terminal().borrow_mut().write(&buffer);
        state.cursor_row = target_row;
        state.hardware_cursor_row = target_row;
    }
    position_hardware_cursor(
        base,
        state,
        PlacedCursor::for_frame(base, frame.cursor_pos, new_len, frame.height),
    );
    remember_frame(state, frame);
    state.previous_viewport_top = prev_viewport_top;
    true
}

fn deleted_tail_rebuild_reason(
    frame: &CommitFrame<'_>,
    target_row: i64,
    prev_viewport_top: i64,
    extra_lines: usize,
) -> Option<String> {
    if frame.variant.check_deleted_viewport && target_row < prev_viewport_top {
        return Some(format!(
            "deleted lines moved viewport up ({target_row} < {prev_viewport_top})"
        ));
    }
    let height = frame.height;
    (extra_lines > height).then(|| format!("extraLines > height ({extra_lines} > {height})"))
}

fn begin_changed_frame(state: &RenderFrameState, first_changed: i64, last_changed: i64) -> JsString {
    let mut buffer = JsString::from("\x1b[?2026h");
    buffer.push_str(delete_changed_kitty_images(
        first_changed as usize,
        last_changed as usize,
        &state.previous_lines,
    ));
    buffer
}

fn append_deleted_tail_clears(buffer: &mut JsString, extra_lines: usize, new_len: usize) {
    let clear_start_offset = usize::from(new_len != 0);
    append_vertical_move(buffer, clear_start_offset as i64);
    buffer.push_str("\r\x1b[2K");
    for _ in 1..extra_lines {
        buffer.push_str("\x1b[1B\r\x1b[2K");
    }
    let move_back = (extra_lines as i64 - 1 + clear_start_offset as i64).max(0);
    append_vertical_move(buffer, -move_back);
}

fn commit_offscreen_change(
    base: &TuiBase,
    state: &mut RenderFrameState,
    frame: &CommitFrame<'_>,
    first_changed: i64,
    prev_viewport_top: i64,
) -> bool {
    let CommitFrame {
        new_lines,
        cursor_pos,
        width,
        height,
        allow_full_render,
        ..
    } = *frame;
    let viewport_start = prev_viewport_top as usize;
    let viewport_has_images = new_lines
        .get(viewport_start..)
        .unwrap_or_default()
        .iter()
        .any(|line| has_image_sequence(line.units()));
    if viewport_has_images {
        if !allow_full_render {
            return false;
        }
        log_redraw(
            base,
            &format!("firstChanged < viewportTop ({first_changed} < {prev_viewport_top})"),
            state.previous_lines.len(),
            new_lines.len(),
            height,
        );
        full_render(base, state, new_lines, cursor_pos, width, height, true);
    } else {
        let start_row = viewport_top_after_offscreen_change(&state.previous_lines, new_lines, viewport_start);
        repaint_viewport_from(base, state, frame, start_row);
    }
    true
}

fn commit_changed_lines(
    base: &TuiBase,
    mut state: std::cell::RefMut<'_, RenderFrameState>,
    frame: &CommitFrame<'_>,
    changes: (i64, i64, bool),
    prev_viewport_top: i64,
    hardware_cursor_row: i64,
) -> Result<bool, CallbackError> {
    let (first_changed, last_changed, append_start) = changes;
    let mut buffer = begin_changed_frame(&state, first_changed, last_changed);
    let move_target_row = if append_start { first_changed - 1 } else { first_changed };
    let cursor_move = move_cursor_to_row(
        &mut buffer,
        move_target_row,
        prev_viewport_top,
        hardware_cursor_row,
        frame.height,
    );
    buffer.push_str(if append_start { "\r\n" } else { "\r" });
    let render_end = last_changed.min(frame.new_lines.len() as i64 - 1);
    if let Err(issue) = append_changed_frame_rows(&mut buffer, frame, first_changed, render_end) {
        return resolve_frame_row_issue(base, state, frame, issue);
    }
    commit_changed_buffer(base, &mut state, frame, buffer, cursor_move, first_changed, render_end);
    Ok(true)
}

fn resolve_frame_row_issue(
    base: &TuiBase,
    mut state: std::cell::RefMut<'_, RenderFrameState>,
    frame: &CommitFrame<'_>,
    issue: FrameRowIssue,
) -> Result<bool, CallbackError> {
    match issue {
        FrameRowIssue::ImageTooTall(image_reserved_rows) => {
            let height = frame.height;
            let reason = format!("kitty image taller than screen ({image_reserved_rows} > {height})");
            Ok(frame.allow_full_render && commit_logged_full_render(base, &mut state, frame, reason, true))
        }
        FrameRowIssue::LineTooWide(index) => stop_for_wide_line(base, state, frame, index),
    }
}

fn stop_for_wide_line(
    base: &TuiBase,
    state: std::cell::RefMut<'_, RenderFrameState>,
    frame: &CommitFrame<'_>,
    index: i64,
) -> Result<bool, CallbackError> {
    let line = &frame.new_lines[index as usize];
    let width = frame.width;
    let crash_path = write_crash_log(base, width, index as usize, frame.new_lines)?;
    drop(state);
    base.stop()?;
    Err(CallbackError::new(format!(
        "Rendered line {index} exceeds terminal width ({} > {width}).\n\nThis is likely caused by a custom TUI component not truncating its output.\nUse visibleWidth() to measure and truncateToWidth() to truncate lines.\n\nDebug log written to: {}",
        visible_width(line),
        crash_path.display()
    )))
}

fn commit_changed_buffer(
    base: &TuiBase,
    state: &mut RenderFrameState,
    frame: &CommitFrame<'_>,
    mut buffer: JsString,
    cursor_move: CursorMove,
    first_changed: i64,
    render_end: i64,
) {
    let new_len = frame.new_lines.len();
    let final_cursor_row = append_trailing_line_clears(&mut buffer, state.previous_lines.len(), new_len, render_end);
    buffer.push_str("\x1b[?2026l");
    write_render_debug(
        state,
        frame,
        RenderDebug {
            first_changed,
            viewport_top: cursor_move.viewport_top,
            line_diff: cursor_move.line_diff,
            hardware_cursor_row: cursor_move.hardware_cursor_row,
            render_end,
            final_cursor_row,
        },
        &buffer,
    );
    base.terminal().borrow_mut().write(&buffer);
    state.cursor_row = (new_len as i64 - 1).max(0);
    state.hardware_cursor_row = final_cursor_row;
    state.max_lines_rendered = state.max_lines_rendered.max(new_len);
    state.previous_viewport_top = cursor_move
        .prev_viewport_top
        .max(final_cursor_row - frame.height as i64 + 1);
    position_hardware_cursor(
        base,
        state,
        PlacedCursor::for_frame(base, frame.cursor_pos, new_len, frame.height),
    );
    remember_frame(state, frame);
}

struct CursorMove {
    prev_viewport_top: i64,
    viewport_top: i64,
    hardware_cursor_row: i64,
    line_diff: i64,
}

/// Writes the moves that bring the hardware cursor to `target_row`, first scrolling the viewport
/// down when the row lies below it.
fn move_cursor_to_row(
    buffer: &mut JsString,
    target_row: i64,
    mut prev_viewport_top: i64,
    mut hardware_cursor_row: i64,
    height: usize,
) -> CursorMove {
    let mut viewport_top = prev_viewport_top;
    let prev_viewport_bottom = prev_viewport_top + height as i64 - 1;
    if target_row > prev_viewport_bottom {
        let current_screen_row = (hardware_cursor_row - prev_viewport_top).max(0).min(height as i64 - 1);
        let move_to_bottom = height as i64 - 1 - current_screen_row;
        if move_to_bottom > 0 {
            buffer.push_str(format!("\x1b[{move_to_bottom}B"));
        }
        let scroll = target_row - prev_viewport_bottom;
        buffer.push_str("\r\n".repeat(scroll as usize));
        prev_viewport_top += scroll;
        viewport_top += scroll;
        hardware_cursor_row = target_row;
    }
    let line_diff = compute_line_diff(hardware_cursor_row, prev_viewport_top, viewport_top, target_row);
    append_vertical_move(buffer, line_diff);
    CursorMove {
        prev_viewport_top,
        viewport_top,
        hardware_cursor_row,
        line_diff,
    }
}

fn append_vertical_move(buffer: &mut JsString, row_delta: i64) {
    if row_delta > 0 {
        buffer.push_str(format!("\x1b[{row_delta}B"));
    } else if row_delta < 0 {
        buffer.push_str(format!("\x1b[{}A", -row_delta));
    }
}

fn compute_line_diff(hardware: i64, prev_top: i64, viewport: i64, target: i64) -> i64 {
    let current_screen_row = hardware - prev_top;
    let target_screen_row = target - viewport;
    target_screen_row - current_screen_row
}

enum FrameRowIssue {
    ImageTooTall(usize),
    LineTooWide(i64),
}

fn append_changed_frame_rows(
    buffer: &mut JsString,
    frame: &CommitFrame<'_>,
    first_changed: i64,
    render_end: i64,
) -> Result<(), FrameRowIssue> {
    let CommitFrame {
        new_lines,
        width,
        height,
        ..
    } = *frame;
    let mut index = first_changed;
    while index <= render_end {
        if index > first_changed {
            buffer.push_str("\r\n");
        }
        let line = &new_lines[index as usize];
        let image = has_image_sequence(line.units());
        let image_reserved_rows = if image {
            get_kitty_image_reserved_rows(new_lines, index as usize, render_end as usize)
        } else {
            1
        };
        if image_reserved_rows > 1 {
            append_reserved_image_rows(buffer, line, image_reserved_rows, height)?;
            index += image_reserved_rows as i64;
            continue;
        }
        buffer.push_str("\x1b[2K");
        if !image && visible_width(line) > width {
            return Err(FrameRowIssue::LineTooWide(index));
        }
        buffer.push_str(line);
        index += 1;
    }
    Ok(())
}

fn append_reserved_image_rows(
    buffer: &mut JsString,
    line: &JsString,
    image_reserved_rows: usize,
    height: usize,
) -> Result<(), FrameRowIssue> {
    if image_reserved_rows > height {
        return Err(FrameRowIssue::ImageTooTall(image_reserved_rows));
    }
    buffer.push_str("\x1b[2K");
    for _ in 1..image_reserved_rows {
        buffer.push_str("\r\n\x1b[2K");
    }
    buffer.push_str(format!("\x1b[{}A", image_reserved_rows - 1));
    buffer.push_str(line);
    buffer.push_str(format!("\x1b[{}B", image_reserved_rows - 1));
    Ok(())
}

fn append_trailing_line_clears(buffer: &mut JsString, previous_len: usize, new_len: usize, render_end: i64) -> i64 {
    let mut final_cursor_row = render_end;
    if previous_len > new_len {
        if render_end < new_len as i64 - 1 {
            let move_down = new_len as i64 - 1 - render_end;
            buffer.push_str(format!("\x1b[{move_down}B"));
            final_cursor_row = new_len as i64 - 1;
        }
        let extra_lines = previous_len - new_len;
        for _ in new_len..previous_len {
            buffer.push_str("\r\n\x1b[2K");
        }
        buffer.push_str(format!("\x1b[{extra_lines}A"));
    }
    final_cursor_row
}

fn remember_frame(state: &mut RenderFrameState, frame: &CommitFrame<'_>) {
    state.previous_lines = frame.new_lines.to_vec();
    state.previous_kitty_image_ids = collect_kitty_image_ids(frame.new_lines);
    state.previous_width = frame.width as i64;
    state.previous_height = frame.height as i64;
}

fn position_hardware_cursor(base: &TuiBase, state: &mut RenderFrameState, cursor: PlacedCursor) {
    if let Some((row, col)) = cursor.position {
        let mut buffer = JsString::default();
        append_vertical_move(&mut buffer, row - state.hardware_cursor_row);
        buffer.push_str(format!("\x1b[{}G", col + 1));
        base.terminal().borrow_mut().write(&buffer);
        state.hardware_cursor_row = row;
    }
    if cursor.visible {
        base.terminal().borrow_mut().show_cursor();
    } else {
        base.terminal().borrow_mut().hide_cursor();
    }
    base.set_placed_cursor(cursor);
}
