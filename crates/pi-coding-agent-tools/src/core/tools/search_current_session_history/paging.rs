//! Search execution: indexing entries, matching, page selection with context entries, and the result payload.

use super::*;

/// Streams in-bounds searchable entries newest first; `visit` returns false to stop.
fn read_searchable_entries(
    source: &HistorySearchSource,
    options: &HistorySearchOptions,
    mut visit: impl FnMut(SearchableSessionEntry) -> bool,
) -> Result<(), ToolError> {
    for entry in source.session.entries_reverse(options.since, options.until) {
        let entry = entry.map_err(|cause| ToolError::new(cause.message()))?;
        if let Some(searchable) = searchable_entry(&entry)
            && !visit(searchable)
        {
            break;
        }
    }
    Ok(())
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

/// First pass: remember only each entry's ID and match flag, in result order.
fn index_searchable_entries(
    source: &HistorySearchSource,
    options: &HistorySearchOptions,
) -> Result<Vec<IndexedEntry>, ToolError> {
    let mut entries = Vec::new();
    read_searchable_entries(source, options, |searchable| {
        let matched = searchable
            .search_texts
            .iter()
            .any(|text| text.to_lowercase().contains(&options.normalized_query));
        let location = match searchable.entry.id().cloned() {
            Some(id) => EntryLocation::Id(id),
            None => EntryLocation::Retained(Some(Box::new(searchable))),
        };
        entries.push(IndexedEntry { matched, location });
        true
    })?;
    if !options.newest_first {
        entries.reverse();
    }
    Ok(entries)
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

/// Second pass: re-read history and keep only the page's entries and their context.
fn read_page_entries(
    source: &HistorySearchSource,
    indexed: &mut [IndexedEntry],
    options: &HistorySearchOptions,
    page: &SearchPage,
) -> Result<Vec<SessionHistorySearchEntry>, ToolError> {
    let included_indexes = selected_indexes(&page.match_indexes, options.context_entries, indexed.len());
    let matched_indexes: HashSet<usize> = page.match_indexes.iter().copied().collect();
    let mut selected = BTreeMap::new();
    let mut wanted = HashMap::new();
    for &index in &included_indexes {
        match &mut indexed[index].location {
            EntryLocation::Id(id) => {
                wanted.insert(id.clone(), index);
            }
            EntryLocation::Retained(searchable) => {
                let Some(searchable) = searchable.take() else {
                    continue;
                };
                selected.insert(index, *searchable);
            }
        }
    }
    if !wanted.is_empty() {
        read_searchable_entries(source, options, |searchable| {
            let found = searchable.entry.id().and_then(|id| wanted.remove(id));
            if let Some(index) = found {
                selected.insert(index, searchable);
            }
            !wanted.is_empty()
        })?;
    }
    if !wanted.is_empty() {
        return Err(ToolError::new(format!(
            "{} entries disappeared from history during the search",
            source.kind.name()
        )));
    }
    let entries = selected
        .into_iter()
        .map(|(index, searchable)| build_search_entry(source, searchable, matched_indexes.contains(&index)))
        .collect();
    Ok(entries)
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
    let mut indexed = index_searchable_entries(source, &options)?;
    let match_indexes = find_match_indexes(&indexed);
    let page = select_page(&match_indexes, &options, params.cursor.is_some());
    let entries = read_page_entries(source, &mut indexed, &options, &page)?;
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
