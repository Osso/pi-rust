//! Width-limited truncation with ellipsis and optional padding.

use super::*;

/// The kept prefix ends after its last visible grapheme. Codes that follow it
/// are not included unless another grapheme fits.
#[derive(Default)]
struct MeasuredPrefix {
    end: usize,
    width: usize,
    measured_width: usize,
}

fn measure_prefix(text: &JsString, target_width: usize, max_width: usize) -> MeasuredPrefix {
    let mut prefix = MeasuredPrefix::default();
    let mut index = 0;
    while index < text.len() {
        if let Some(end) = ansi_end_at(text.units(), index) {
            index = end;
            continue;
        }
        let end = text_run_end(text.units(), index);
        let units = &text.units()[index..end];
        for (start, stop) in grapheme_ranges(units) {
            prefix.measured_width += grapheme_width(&units[start..stop]);
            if prefix.measured_width > max_width {
                return prefix;
            }
            if prefix.measured_width <= target_width {
                prefix.end = index + stop;
                prefix.width = prefix.measured_width;
            }
        }
        index = end;
    }
    prefix
}

fn truncate_fragment_to_width(text: &JsString, max_width: usize) -> (JsString, usize) {
    if is_printable_ascii(text) {
        let width = max_width.min(text.len());
        return (text.slice(0, width), width);
    }
    let prefix = measure_prefix(text, max_width, max_width);
    (text.slice(0, prefix.end), prefix.width)
}

fn finalize_truncated_result(
    mut prefix: JsString,
    prefix_width: usize,
    ellipsis: &JsString,
    ellipsis_width: usize,
    max_width: usize,
    pad: bool,
) -> JsString {
    let visible = prefix_width + ellipsis_width;
    let hyperlink_start = "\x1b]8;".encode_utf16().collect::<Vec<_>>();
    let active_hyperlink = prefix
        .units()
        .windows(hyperlink_start.len())
        .rposition(|units| units == hyperlink_start.as_slice())
        .and_then(|start| ansi_code_at(&prefix, start))
        .and_then(|ansi| parse_osc8_hyperlink(&ansi.code).flatten());
    if let Some(hyperlink) = active_hyperlink {
        prefix.push_str(format_osc8_close(hyperlink.terminator));
    }
    prefix.push_str("\x1b[0m");
    if !ellipsis.is_empty() {
        prefix.push_str(ellipsis);
        prefix.push_str("\x1b[0m");
    }
    pad_if_requested(prefix, pad, max_width.saturating_sub(visible))
}

fn pad_if_requested(mut text: JsString, pad: bool, spaces: usize) -> JsString {
    if pad && spaces > 0 {
        text.push_str(" ".repeat(spaces));
    }
    text
}

/// Truncate text to `max_width` with the default `"..."` ellipsis and no padding.
pub fn truncate_to_width(text: impl Into<JsString>, max_width: usize) -> JsString {
    truncate_to_width_with(text, max_width, "...", false)
}

/// Truncate text to fit `max_width`, optionally padding to exactly `max_width`.
pub fn truncate_to_width_with(
    text: impl Into<JsString>,
    max_width: usize,
    ellipsis: impl Into<JsString>,
    pad: bool,
) -> JsString {
    let text = text.into();
    let ellipsis = &ellipsis.into();
    if max_width == 0 {
        return JsString::default();
    }
    if text.is_empty() {
        return pad_if_requested(text, pad, max_width);
    }
    let ellipsis_width = visible_width(ellipsis);
    if ellipsis_width >= max_width {
        let text_width = visible_width(&text);
        if text_width <= max_width {
            return pad_if_requested(text, pad, max_width - text_width);
        }

        let (clipped_ellipsis, clipped_width) = truncate_fragment_to_width(ellipsis, max_width);
        if clipped_width == 0 {
            return pad_if_requested(JsString::default(), pad, max_width);
        }
        return finalize_truncated_result(JsString::default(), 0, &clipped_ellipsis, clipped_width, max_width, pad);
    }

    if is_printable_ascii(&text) {
        if text.len() <= max_width {
            let spaces = max_width - text.len();
            return pad_if_requested(text, pad, spaces);
        }
        let target_width = max_width - ellipsis_width;
        return finalize_truncated_result(
            text.slice(0, target_width),
            target_width,
            ellipsis,
            ellipsis_width,
            max_width,
            pad,
        );
    }

    truncate_complex_text(text, max_width, ellipsis, ellipsis_width, pad)
}

fn truncate_complex_text(
    text: JsString,
    max_width: usize,
    ellipsis: &JsString,
    ellipsis_width: usize,
    pad: bool,
) -> JsString {
    let prefix = measure_prefix(&text, max_width - ellipsis_width, max_width);
    if prefix.measured_width <= max_width {
        return pad_if_requested(text, pad, max_width - prefix.measured_width);
    }
    finalize_truncated_result(
        text.slice(0, prefix.end),
        prefix.width,
        ellipsis,
        ellipsis_width,
        max_width,
        pad,
    )
}
