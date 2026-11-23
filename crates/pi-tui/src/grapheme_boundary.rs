//! Grapheme-boundary helpers shared by text-entry components.

/// Return the start of the grapheme containing `offset`, or `offset` when it is on a boundary or past the end.
///
/// Each item is a `(start, end)` UTF-16 range. Edits can join graphemes around a cursor, so callers use this
/// after changing the text to keep the cursor at a valid boundary.
pub fn grapheme_start_at(segments: impl IntoIterator<Item = (usize, usize)>, offset: usize) -> usize {
    for (start, end) in segments {
        if end > offset {
            return start;
        }
    }
    offset
}
