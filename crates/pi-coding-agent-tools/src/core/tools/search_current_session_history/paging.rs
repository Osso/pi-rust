//! Search execution: indexing entries, matching, page selection with context entries, and the result payload.

use super::*;

#[cfg(all(test, target_os = "linux"))]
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
    let mut entries = Vec::new();
    let reader = source
        .session
        .scan_reverse(options.since, options.until, |position, entry| {
            let Some(searchable) = searchable_entry(entry) else {
                return;
            };
            let matched = searchable
                .search_texts
                .iter()
                .any(|text| text.to_lowercase().contains(&options.normalized_query));
            entries.push(IndexedEntry {
                matched,
                id: entry.id().cloned(),
                position,
            });
        })
        .map_err(|cause| ToolError::new(cause.message()))?;
    if !options.newest_first {
        entries.reverse();
    }
    Ok(SearchIndex { entries, reader })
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
            let searchable = indexed
                .reader
                .read(expected.position)
                .map_err(|cause| ToolError::new(cause.message()))?
                .filter(|entry| entry.id() == expected.id.as_ref())
                .as_ref()
                .and_then(searchable_entry)
                .ok_or_else(|| {
                    ToolError::new(format!(
                        "{} entries disappeared from history during the search",
                        source.kind.name()
                    ))
                })?;
            let matched = page.match_indexes.binary_search(&index).is_ok();
            Ok(build_search_entry(source, searchable, matched))
        })
        .collect()
}

fn build_search_entry(
    source: &HistorySearchSource,
    searchable: SearchableSessionEntry,
    matched: bool,
) -> SessionHistorySearchEntry {
    let entry_id = searchable.entry.id().cloned().unwrap_or_default();
    let compacted = source
        .context_entry_ids
        .as_ref()
        .map(|context_entry_ids| !context_entry_ids.contains(&entry_id));
    SessionHistorySearchEntry {
        id: entry_id,
        timestamp: searchable.entry.timestamp().cloned().unwrap_or_default(),
        entry_type: searchable.entry.entry_type(),
        role: searchable.role,
        content: entry_text::summarize_hosted_tool_blocks(searchable.content),
        matched,
        compacted,
    }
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
    details: SearchCurrentSessionHistoryDetails,
) -> Result<AgentToolResult, ToolError> {
    let total_matches = details.total_matches;
    let details_value = pi_js_compat::js_json::to_value(&details).map_err(|error| ToolError::new(error.to_string()))?;
    let text = if total_matches == 0 {
        source.kind.no_match_text().to_owned()
    } else {
        pi_js_compat::js_json::stringify_lossless_pretty(&details_value)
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
        SearchCurrentSessionHistoryDetails {
            query,
            total_matches: match_indexes.len(),
            returned_matches: page.match_indexes.len(),
            next_cursor: cursor,
            entries,
        },
    )
}
