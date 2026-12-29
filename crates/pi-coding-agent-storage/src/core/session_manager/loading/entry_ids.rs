use super::{FileEntry, HashMap, JsString, JsValue, SessionEntry};

const LEGACY_ALIAS_PREFIX: &str = "~pi-legacy-";

struct Occurrences {
    first: usize,
    remaining: usize,
    previous_alias: Option<JsString>,
}

type EntryIds<'a> = HashMap<&'a JsString, Occurrences>;
type Rewrite = (usize, &'static str, JsString);

pub(in crate::core::session_manager) fn is_legacy_alias(id: &JsString) -> bool {
    id.starts_with(LEGACY_ALIAS_PREFIX)
}

pub(in crate::core::session_manager) fn normalize_entry_ids(entries: &mut [FileEntry], sliced: bool) {
    for (index, field, id) in plan_id_rewrites(entries, sliced) {
        if let FileEntry::Entry(entry) = &mut entries[index] {
            entry.object_mut().insert(field.into(), JsValue::String(id));
        }
    }
}

fn index_occurrences(entries: &[FileEntry]) -> EntryIds<'_> {
    let mut ids = EntryIds::new();
    for (index, record) in entries.iter().enumerate() {
        let Some(id) = record.entry().and_then(SessionEntry::id) else {
            continue;
        };
        ids.entry(id)
            .and_modify(|seen| seen.remaining += 1)
            .or_insert(Occurrences {
                first: index,
                remaining: 1,
                previous_alias: None,
            });
    }
    ids
}

fn plan_id_rewrites(entries: &[FileEntry], sliced: bool) -> Vec<Rewrite> {
    let mut ids = index_occurrences(entries);
    if !sliced && ids.values().all(|seen| seen.remaining == 1) {
        return Vec::new();
    }
    let mut rewrites = Vec::new();
    for (index, record) in entries.iter().enumerate() {
        // The reader keeps imported objects as-is, including fields unknown to the typed records.
        let FileEntry::Entry(SessionEntry::Unknown(object)) = record else {
            continue;
        };
        let object = &object.0;
        let kind = object.get("type").and_then(JsValue::as_string);
        for &field in reference_fields(kind) {
            let target = object.get(field).and_then(JsValue::as_string);
            if let Some(id) = target.and_then(|id| resolve_reference(&ids, id, index, sliced)) {
                rewrites.push((index, field, id));
            }
        }
        if let Some(id) = object.get("id").and_then(JsValue::as_string)
            && let Some(alias) = advance_occurrence(&mut ids, id)
        {
            rewrites.push((index, "id", alias));
        }
    }
    rewrites
}

fn reference_fields(kind: Option<&JsString>) -> &'static [&'static str] {
    match kind {
        Some(kind) if kind == "label" => &["parentId", "targetId"],
        Some(kind) if kind == "compaction" => &["parentId", "firstKeptEntryId"],
        Some(kind) if kind == "branch_summary" => &["parentId", "fromId"],
        _ => &["parentId"],
    }
}

fn resolve_reference(ids: &EntryIds<'_>, id: &JsString, index: usize, sliced: bool) -> Option<JsString> {
    let seen = ids.get(id)?;
    // A sliced reference can point into the omitted prefix. Do not bind it to a later entry
    // with the same ID and create a cycle or attach a label to the wrong entry.
    if index <= seen.first && (sliced || seen.remaining > 1) {
        return Some(unused_alias(ids, "~pi-before-", 0, id));
    }
    seen.previous_alias.clone()
}

fn advance_occurrence(ids: &mut EntryIds<'_>, id: &JsString) -> Option<JsString> {
    // Counting from the newest occurrence keeps aliases stable when adding earlier ancestry.
    let ordinal = ids[id].remaining - 1;
    let alias = (ordinal > 0).then(|| unused_alias(ids, LEGACY_ALIAS_PREFIX, ordinal, id));
    let seen = ids.get_mut(id).expect("indexed entry ID");
    seen.remaining = ordinal;
    seen.previous_alias = alias.clone();
    alias
}

fn unused_alias(ids: &EntryIds<'_>, prefix: &str, ordinal: usize, id: &JsString) -> JsString {
    let stem = format!("{prefix}{ordinal}");
    let candidate = |suffix| JsString::from(format!("{stem}{suffix}:")) + id;
    let first = candidate(String::new());
    if !ids.contains_key(&first) {
        return first;
    }
    for suffix in 1.. {
        let next = candidate(format!("-{suffix}"));
        if !ids.contains_key(&next) {
            return next;
        }
    }
    unreachable!("unbounded alias candidates")
}
