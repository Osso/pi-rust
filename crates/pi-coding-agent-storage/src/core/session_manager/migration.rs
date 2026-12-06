use super::*;

pub(super) fn generate_id(by_id: &HashMap<JsString, usize>) -> Result<JsString, SessionManagerError> {
    generate_id_with(|id| by_id.contains_key(id), &mut random_uuid).map_err(|error| Box::new(error).into())
}

pub(super) fn generate_id_for_ids(ids: &HashMap<JsString, ()>) -> Result<JsString, SessionManagerError> {
    generate_id_with(|id| ids.contains_key(id), &mut random_uuid).map_err(|error| Box::new(error).into())
}

pub(super) fn generate_id_with(
    contains: impl Fn(&JsString) -> bool,
    random: &mut impl FnMut() -> Result<String, pi_js_compat::node_error::NativeNodeError>,
) -> Result<JsString, pi_js_compat::node_error::NativeNodeError> {
    for _ in 0..100 {
        let candidate: JsString = random()?.chars().take(8).collect::<String>().into();
        if !contains(&candidate) {
            return Ok(candidate);
        }
    }
    Ok(random()?.into())
}

pub(super) fn is_ascii_id_unit(unit: u16) -> bool {
    unit <= 127 && (unit as u8).is_ascii_alphanumeric()
}

pub(super) fn has_ascii_suffix(units: &[u16], suffix: &[u8]) -> bool {
    units.len() >= suffix.len()
        && units[units.len() - suffix.len()..]
            .iter()
            .zip(suffix)
            .all(|(unit, byte)| *unit == u16::from(*byte))
}

pub(super) fn invalid_session_id_error() -> SessionManagerError {
    error(
        "Session id must be non-empty, contain only alphanumeric characters, '-', '_', and '.', start and end with an alphanumeric character, and not end in '.jsonl' or '.jsonl.zst' (those name transcript files)",
    )
}

/// Validate a caller-provided session id.
pub fn assert_valid_session_id(id: &JsString) -> Result<(), SessionManagerError> {
    let units = id.units();
    let Some(first) = units.first() else {
        return Err(invalid_session_id_error());
    };
    let Some(last) = units.last() else {
        return Err(invalid_session_id_error());
    };
    if !is_ascii_id_unit(*first) || !is_ascii_id_unit(*last) {
        return Err(invalid_session_id_error());
    }
    if units
        .iter()
        .any(|unit| !is_ascii_id_unit(*unit) && !matches!(*unit, 45 | 95 | 46))
    {
        return Err(invalid_session_id_error());
    }
    if has_ascii_suffix(units, b".jsonl") || has_ascii_suffix(units, b".jsonl.zst") {
        return Err(invalid_session_id_error());
    }
    Ok(())
}

pub(super) fn migrate_v1_to_v2(entries: &mut [FileEntry]) -> Result<(), SessionManagerError> {
    migrate_v1_to_v2_with(entries, random_uuid).map_err(|error| Box::new(error).into())
}

pub(super) fn migrate_v1_to_v2_with(
    entries: &mut [FileEntry],
    mut random: impl FnMut() -> Result<String, pi_js_compat::node_error::NativeNodeError>,
) -> Result<(), pi_js_compat::node_error::NativeNodeError> {
    let mut ids = HashMap::new();
    let mut previous_id = None;
    for position in 0..entries.len() {
        let first_kept_index = match &mut entries[position] {
            FileEntry::Header(header) => {
                header.set_version(2.0);
                continue;
            }
            FileEntry::Json(_) => continue,
            FileEntry::Entry(entry) => {
                let id = generate_id_with(|id| ids.contains_key(id), &mut random)?;
                ids.insert(id.clone(), ());
                entry.set_id_parent(id.clone(), previous_id);
                previous_id = Some(id);
                if entry.entry_type() != "compaction" {
                    continue;
                }
                entry.object_mut().get("firstKeptEntryIndex").and_then(JsValue::as_f64)
            }
        };
        if let Some(index) = first_kept_index {
            migrate_first_kept_entry(entries, position, index);
        }
    }
    Ok(())
}

pub(super) fn migrate_first_kept_entry(entries: &mut [FileEntry], position: usize, index: f64) {
    // JS array property access does not truncate fractional/negative indices.
    let target = (index >= 0.0 && index.fract() == 0.0 && index < entries.len() as f64)
        .then(|| entries[index as usize].entry())
        .flatten();
    let target_id = target.map(|entry| entry.id().cloned());
    let FileEntry::Entry(entry) = &mut entries[position] else {
        unreachable!("compaction entry")
    };
    let object = entry.object_mut();
    if let Some(target_id) = target_id {
        match target_id {
            Some(id) => {
                object.insert("firstKeptEntryId".into(), JsValue::String(id));
            }
            None => {
                object.shift_remove("firstKeptEntryId");
            }
        }
    }
    object.shift_remove("firstKeptEntryIndex");
}

pub(super) fn migrate_v2_to_v3(entries: &mut [FileEntry]) {
    for entry in entries.iter_mut() {
        match entry {
            FileEntry::Json(_) => {}
            FileEntry::Header(header) => header.set_version(3.0),
            FileEntry::Entry(entry) => entry.set_hook_role_to_custom(),
        }
    }
}

/// Run all migrations to the current version. Returns whether anything changed.
pub fn migrate_to_current_version(entries: &mut [FileEntry]) -> Result<bool, SessionManagerError> {
    let version = entries
        .iter()
        .find_map(|entry| match entry {
            FileEntry::Header(header) => Some(header.version().unwrap_or(1.0)),
            FileEntry::Entry(_) | FileEntry::Json(_) => None,
        })
        .unwrap_or(1.0);

    if version >= CURRENT_SESSION_VERSION {
        return Ok(false);
    }
    if version < 2.0 {
        migrate_v1_to_v2(entries)?;
    }
    if version < 3.0 {
        migrate_v2_to_v3(entries);
    }
    Ok(true)
}

/// Migrate session entries in place (exported for tests).
pub fn migrate_session_entries(entries: &mut [FileEntry]) -> Result<(), SessionManagerError> {
    migrate_to_current_version(entries)?;
    Ok(())
}

/// Parse JSONL content, skipping malformed lines.
pub fn parse_session_entries(content: impl Into<JsString>) -> Vec<FileEntry> {
    content
        .into()
        .trim()
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| parse_session_file_entry(line).ok())
        .collect()
}

#[cfg(test)]
mod record_identity_tests {
    use super::*;

    #[test]
    fn migration_retries_generated_id_collision_and_preserves_raw_payload() {
        let content = concat!(
            "{\"type\":\"session\",\"version\":1,\"id\":\"s\",\"timestamp\":\"t\"}\n",
            "{\"type\":\"custom\",\"customType\":\"first\",\"data\":{\"\\ud800\":\"\\udfff\"}}\n",
            "{\"type\":\"custom\",\"customType\":\"second\",\"data\":null}"
        );
        let mut entries = parse_session_entries(content);
        let mut samples = [
            "aaaaaaaa-0000-4000-8000-000000000001",
            "aaaaaaaa-0000-4000-8000-000000000002",
            "bbbbbbbb-0000-4000-8000-000000000003",
        ]
        .into_iter();
        migrate_v1_to_v2_with(&mut entries, || {
            Ok(samples.next().expect("collision samples").to_owned())
        })
        .unwrap();
        migrate_v2_to_v3(&mut entries);
        assert_eq!(samples.next(), None);
        let actual: Vec<_> = entries
            .iter()
            .map(|entry| pi_js_compat::js_json::to_value(entry).unwrap())
            .collect();
        let expected = [
            r#"{"type":"session","version":3,"id":"s","timestamp":"t"}"#,
            r#"{"type":"custom","customType":"first","data":{"\ud800":"\udfff"},"id":"aaaaaaaa","parentId":null}"#,
            r#"{"type":"custom","customType":"second","data":null,"id":"bbbbbbbb","parentId":"aaaaaaaa"}"#,
        ]
        .map(|record| pi_js_compat::js_json::parse_lossless(record).unwrap());
        assert_eq!(actual, expected);
    }
}
