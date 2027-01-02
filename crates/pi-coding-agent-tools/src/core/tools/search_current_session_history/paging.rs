//! Search execution: indexing entries, matching, page selection with context entries, and the result payload.

use super::line_filter::LineFilter;
use super::*;

#[cfg(test)]
mod tests;

struct SearchIndex<'a> {
    entries: Vec<IndexedEntry>,
    reader: HistoryPageReader<'a>,
}

fn encode_bounded_cursor(options: &HistorySearchOptions, remaining_matches: usize) -> JsString {
    let value = Value::Array(vec![
        Value::String(cursor_scope(options).into()),
        Value::Number(remaining_matches as f64),
    ]);
    let json = pi_js_compat::js_json::stringify_lossless(&value);
    let base64 = pi_js_compat::base64::buffer_to_base64(json.as_bytes());
    base64.replace('+', "-").replace('/', "_").trim_end_matches('=').into()
}

fn index_searchable_entries<'a>(
    source: &'a HistorySearchSource,
    options: &HistorySearchOptions,
) -> Result<SearchIndex<'a>, ToolError> {
    let matches = options.normalized_query.lowercase_field_matcher();
    let line_filter = LineFilter::new(&options.normalized_query);
    let context = usize::try_from(options.context_entries).unwrap_or(0);
    let mut entries = Vec::new();
    let reader = source
        .session
        .scan_reverse(
            options.since,
            options.until,
            |line| line_filter.may_match(line),
            |position, entry| {
                let (id, matched) = match entry {
                    ScannedEntry::Skipped { id, entry_type } => {
                        if !entry_type.is_some_and(|kind| entry_text::is_searchable_type(&kind)) {
                            return;
                        }
                        (id, false)
                    }
                    ScannedEntry::Decoded(entry) => {
                        let object = entry.object();
                        let Some(searchable) = entry_text::searchable_entry(&object) else {
                            return;
                        };
                        (entry.id().cloned(), searchable.matches(&matches))
                    }
                };
                push_near_match(&mut entries, IndexedEntry { matched, id, position }, context);
            },
        )
        .map_err(|cause| ToolError::new(cause.message()))?;
    if !options.newest_first {
        entries.reverse();
    }
    Ok(SearchIndex { entries, reader })
}

/// Keeps a match and `context` entries on each side of it, so that a page finds its neighbors by index.
/// A record for each entry of a large transcript takes tens of megabytes, which glibc then keeps
/// for every thread that ran a search.
fn push_near_match(entries: &mut Vec<IndexedEntry>, entry: IndexedEntry, context: usize) {
    entries.push(entry);
    // Only now are all later neighbors of this entry known.
    let Some(settled) = entries.len().checked_sub(context + 1) else {
        return;
    };
    if !entries[settled.saturating_sub(context)..]
        .iter()
        .any(|entry| entry.matched)
    {
        entries.remove(settled);
    }
}

fn find_match_indexes(entries: &[IndexedEntry]) -> Vec<usize> {
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.matched)
        .map(|(index, _)| index)
        .collect()
}

fn select_page(match_indexes: &[usize], options: &HistorySearchOptions, has_cursor: bool) -> SearchPage {
    let offset = if options.newest_first && has_cursor {
        match_indexes.len().saturating_sub(options.cursor_offset)
    } else {
        options.cursor_offset
    };
    let page_end = offset.saturating_add(options.limit).min(match_indexes.len());
    let match_indexes = match_indexes
        .get(offset.min(match_indexes.len())..page_end)
        .unwrap_or_default()
        .to_vec();
    SearchPage { offset, match_indexes }
}

fn read_page_entries(
    source: &HistorySearchSource,
    mut indexed: SearchIndex<'_>,
    options: &HistorySearchOptions,
    page: &SearchPage,
) -> Result<Vec<SessionHistorySearchEntry>, ToolError> {
    let included = selected_indexes(&page.match_indexes, options.context_entries, indexed.entries.len());
    included
        .into_iter()
        .map(|index| {
            let expected = &indexed.entries[index];
            let matched = page.match_indexes.binary_search(&index).is_ok();
            indexed
                .reader
                .read(expected.position)
                .map_err(|cause| ToolError::new(cause.message()))?
                .filter(|entry| entry.id() == expected.id.as_ref())
                .and_then(|entry| build_search_entry(source, &entry, matched))
                .ok_or_else(|| {
                    ToolError::new(format!(
                        "{} entries disappeared from history during the search",
                        source.kind.name()
                    ))
                })
        })
        .collect()
}

fn build_search_entry(
    source: &HistorySearchSource,
    entry: &SessionEntry,
    matched: bool,
) -> Option<SessionHistorySearchEntry> {
    let (role, content) = entry_text::searchable_entry(&entry.object())?.result_fields();
    let entry_id = entry.id().cloned().unwrap_or_default();
    let compacted = source
        .context_entry_ids
        .as_ref()
        .map(|context_entry_ids| !context_entry_ids.contains(&entry_id));
    Some(SessionHistorySearchEntry {
        id: entry_id,
        timestamp: entry.timestamp().cloned().unwrap_or_default(),
        entry_type: entry.entry_type(),
        role,
        content,
        matched,
        compacted,
    })
}

fn next_cursor(options: &HistorySearchOptions, total_matches: usize, page: &SearchPage) -> Option<JsString> {
    let next_offset = page.offset.saturating_add(page.match_indexes.len());
    if next_offset >= total_matches {
        return None;
    }
    if options.newest_first {
        Some(encode_bounded_cursor(options, total_matches - next_offset))
    } else {
        Some(next_offset.to_string().into())
    }
}

fn build_search_result(
    source: &HistorySearchSource,
    normalized_query: &JsString,
    details: &SearchCurrentSessionHistoryDetails,
) -> Result<AgentToolResult, ToolError> {
    let (details_value, page_text) = excerpt::render_fitting(details, normalized_query)?;
    let text = if details.total_matches == 0 {
        source.kind.no_match_text().to_owned()
    } else {
        page_text
    };
    Ok(text_result(text, details_value))
}

pub(super) fn execute_search(
    source: &HistorySearchSource,
    params: &SearchCurrentSessionHistoryParams,
) -> Result<AgentToolResult, ToolError> {
    let query = params.query.trim();
    if query.is_empty() {
        return Err(ToolError::new(format!(
            "{} query must not be empty",
            source.kind.name()
        )));
    }
    let options = parse_search_options(source.kind.name(), params)?;
    let indexed = index_searchable_entries(source, &options)?;
    let match_indexes = find_match_indexes(&indexed.entries);
    let page = select_page(&match_indexes, &options, params.cursor.is_some());
    let entries = read_page_entries(source, indexed, &options, &page)?;
    let cursor = next_cursor(&options, match_indexes.len(), &page);
    build_search_result(
        source,
        &options.normalized_query,
        &SearchCurrentSessionHistoryDetails {
            query,
            total_matches: match_indexes.len(),
            returned_matches: page.match_indexes.len(),
            next_cursor: cursor,
            entries,
        },
    )
}
