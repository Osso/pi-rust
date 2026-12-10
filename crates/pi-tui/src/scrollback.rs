use pi_js_compat::js_json::JsString;

use crate::utils::visible_width;

/// Align the previous viewport's text rows with the next rendered rows.
pub(crate) fn viewport_top_after_offscreen_change(
    previous: &[JsString],
    next: &[JsString],
    viewport_top: usize,
) -> usize {
    let previous_viewport = previous.get(viewport_top..).unwrap_or_default();
    let length_shifted_top = next.len() as i128 - previous_viewport.len() as i128;
    let text_rows: Vec<usize> = previous_viewport
        .iter()
        .enumerate()
        .filter_map(|(row, line)| (visible_width(line) > 0).then_some(row))
        .collect();

    if let Ok(shifted_top) = usize::try_from(length_shifted_top)
        && next.get(shifted_top..) == Some(previous_viewport)
    {
        return shifted_top;
    }

    let (best_top, best_matches) =
        best_matching_top(previous_viewport, next, &text_rows, viewport_top, length_shifted_top);
    if best_matches * 2 > text_rows.len() {
        best_top
    } else {
        viewport_top
    }
}

/// The next-frame top row matching the most previous text rows, preferring the top closest to
/// the length shift on ties; returns the top and its match count.
fn best_matching_top(
    previous_viewport: &[JsString],
    next: &[JsString],
    text_rows: &[usize],
    viewport_top: usize,
    length_shifted_top: i128,
) -> (usize, usize) {
    let matches_at = |top: usize| {
        text_rows
            .iter()
            .filter(|row| {
                next.get(top + **row)
                    .is_some_and(|line| line == &previous_viewport[**row])
            })
            .count()
    };
    let distance_from_length_shift = |top: usize| (top as i128 - length_shifted_top).abs();
    let mut best_top = viewport_top;
    let mut best_matches = 0;
    for (top, _) in next.iter().enumerate() {
        let matches = matches_at(top);
        let closer = distance_from_length_shift(top) < distance_from_length_shift(best_top);
        if matches > best_matches || (matches == best_matches && closer) {
            best_top = top;
            best_matches = matches;
        }
    }
    (best_top, best_matches)
}

#[cfg(test)]
mod tests {
    use super::viewport_top_after_offscreen_change;
    use pi_js_compat::js_json::JsString;

    fn rows(values: &[&str]) -> Vec<JsString> {
        values.iter().map(|value| JsString::from(*value)).collect()
    }

    #[test]
    fn follows_inserted_rows_when_a_visible_row_also_changed() {
        let previous = rows(&["old heading", "a", "b", "c", "d", "e"]);
        let next = rows(&["new heading", "x", "y", "a", "b", "c", "d", "e edited"]);
        assert_eq!(viewport_top_after_offscreen_change(&previous, &next, 1), 3);
    }

    #[test]
    fn follows_inserted_rows_when_rows_were_also_appended() {
        let previous = rows(&["old heading", "a", "b", "c", "d", "e"]);
        let next = rows(&["new heading", "x", "a", "b", "c", "d", "e", "f", "g"]);
        assert_eq!(viewport_top_after_offscreen_change(&previous, &next, 1), 2);
    }

    #[test]
    fn keeps_the_old_top_when_most_visible_rows_changed() {
        let previous = rows(&["old heading", "a", "b", "c", "d", "e"]);
        let next = rows(&["new heading", "x", "p", "q", "r", "s", "e"]);
        assert_eq!(viewport_top_after_offscreen_change(&previous, &next, 1), 1);
    }

    #[test]
    fn does_not_anchor_on_repeated_blank_rows() {
        let previous = rows(&["heading", "", "", "", "text"]);
        let next = rows(&["heading 2", "", "", "", "other", "", "", "", "more"]);
        assert_eq!(viewport_top_after_offscreen_change(&previous, &next, 1), 1);
    }
}
