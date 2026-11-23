use pi_js_compat::js_json::JsString;

/// Find where the previous viewport suffix appears in the next rendered rows.
pub(crate) fn viewport_top_after_offscreen_change(
    previous: &[JsString],
    next: &[JsString],
    viewport_top: usize,
) -> usize {
    let previous_viewport = previous.get(viewport_top..).unwrap_or_default();
    let Some(shifted_top) = next.len().checked_sub(previous_viewport.len()) else {
        return viewport_top;
    };
    if next.get(shifted_top..) == Some(previous_viewport) {
        shifted_top
    } else {
        viewport_top
    }
}
