use super::*;

/// `new Date().toISOString()` for the debug/crash log headers.
fn log_timestamp() -> String {
    pi_js_compat::date::to_iso_string(pi_js_compat::date::js_now_millis() as i64)
}

pub(super) fn log_redraw(base: &TuiBase, reason: &str, previous: usize, new: usize, height: usize) {
    if !base.debug_redraw() {
        return;
    }
    let timestamp = log_timestamp();
    let message = format!("[{timestamp}] fullRender: {reason} (prev={previous}, new={new}, height={height})\n");
    let path = base.log_directory().join("pi-debug.log");
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open TUI redraw log");
    file.write_all(message.as_bytes()).expect("append TUI redraw log");
}

pub(super) fn write_crash_log(
    base: &TuiBase,
    width: usize,
    line_index: usize,
    new_lines: &[JsString],
) -> Result<PathBuf, CallbackError> {
    let path = base.log_directory().join("pi-crash.log");
    let timestamp = log_timestamp();
    let mut data = JsString::from(format!(
        "Crash at {timestamp}\nTerminal width: {width}\nLine {line_index} visible width: {}\n\n=== All rendered lines ===\n",
        visible_width(&new_lines[line_index])
    ));
    for (index, line) in new_lines.iter().enumerate() {
        data.push_str(JsString::from(format!("[{index}] (w={}) ", visible_width(line))) + line + "\n");
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            CallbackError::from(pi_js_compat::node_error::NativeNodeError::from(
                pi_js_compat::node_fs::node_fs_error_record(
                    &error,
                    "mkdir",
                    &pi_js_compat::node_fs::decode_node_path(parent.as_os_str()),
                ),
            ))
        })?;
    }
    std::fs::write(&path, pi_js_compat::js_json::encode_node_utf8(&data)).map_err(|error| {
        CallbackError::from(pi_js_compat::node_error::NativeNodeError::from(
            pi_js_compat::node_fs::node_fs_error_record(
                &error,
                "open",
                &pi_js_compat::node_fs::decode_node_path(path.as_os_str()),
            ),
        ))
    })?;
    Ok(path)
}

pub(super) struct RenderDebug {
    pub(super) first_changed: i64,
    pub(super) viewport_top: i64,
    pub(super) line_diff: i64,
    pub(super) hardware_cursor_row: i64,
    pub(super) render_end: i64,
    pub(super) final_cursor_row: i64,
}

fn random_debug_suffix() -> String {
    use std::io::Read;
    let mut bytes = [0; 8];
    std::fs::File::open("/dev/urandom")
        .expect("open debug filename entropy")
        .read_exact(&mut bytes)
        .expect("read debug filename entropy");
    let mut value = u64::from_ne_bytes(bytes) >> 11;
    let mut suffix = Vec::new();
    loop {
        let digit = (value % 36) as u32;
        suffix.push(char::from_digit(digit, 36).expect("base-36 digit"));
        value /= 36;
        if value == 0 {
            break;
        }
    }
    suffix.into_iter().rev().collect()
}

fn format_render_debug(
    state: &RenderFrameState,
    frame: &CommitFrame<'_>,
    diff: &RenderDebug,
    buffer: &JsString,
) -> String {
    let cursor = serde_json::to_string(&frame.cursor_pos).expect("serialize cursor position");
    let next = serde_json::to_string_pretty(frame.new_lines).expect("serialize next debug lines");
    let previous = serde_json::to_string_pretty(&state.previous_lines).expect("serialize previous debug lines");
    let output = serde_json::to_string(buffer).expect("serialize terminal debug output");
    let header = format!(
        "firstChanged: {}\nviewportTop: {}\ncursorRow: {}\nheight: {}\nlineDiff: {}\nhardwareCursorRow: {}\nrenderEnd: {}\nfinalCursorRow: {}\ncursorPos: {cursor}\nnewLines.length: {}\npreviousLines.length: {}",
        diff.first_changed,
        diff.viewport_top,
        state.cursor_row,
        frame.height,
        diff.line_diff,
        diff.hardware_cursor_row,
        diff.render_end,
        diff.final_cursor_row,
        frame.new_lines.len(),
        state.previous_lines.len()
    );
    format!("{header}\n\n=== newLines ===\n{next}\n\n=== previousLines ===\n{previous}\n\n=== buffer ===\n{output}")
}

pub(super) fn write_render_debug(
    state: &RenderFrameState,
    frame: &CommitFrame<'_>,
    diff: RenderDebug,
    buffer: &JsString,
) {
    if !environment_flag("PI_TUI_DEBUG") {
        return;
    }
    let directory = PathBuf::from("/tmp/tui");
    std::fs::create_dir_all(&directory).expect("create /tmp/tui debug directory");
    let millis = pi_js_compat::date::js_now_millis() as i64;
    let suffix = random_debug_suffix();
    let path = directory.join(format!("render-{millis}-{suffix}.log"));
    let data = format_render_debug(state, frame, &diff, buffer);
    std::fs::write(path, data).expect("write TUI debug dump");
}
