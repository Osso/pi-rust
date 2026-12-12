use super::*;

/// Default session directory for a cwd.
pub fn get_default_session_dir_path(cwd: &JsString, agent_dir: &JsString) -> Result<JsString, SessionManagerError> {
    let resolved_cwd = resolve(cwd)?;
    let resolved_agent_dir = resolve(agent_dir)?;
    let trimmed = resolved_cwd
        .strip_prefix('/')
        .or_else(|| resolved_cwd.strip_prefix('\\'))
        .unwrap_or(resolved_cwd);
    let safe_path = JsString::from("--") + trimmed.replace("/", "-").replace("\\", "-").replace(":", "-") + "--";
    Ok(node_join(node_join(resolved_agent_dir, "sessions"), safe_path))
}

/// Default session directory for a cwd, created when missing.
pub fn get_default_session_dir(cwd: &JsString, agent_dir: Option<&JsString>) -> Result<JsString, SessionManagerError> {
    let agent_dir = match agent_dir {
        Some(directory) => directory.clone(),
        None => get_agent_dir()?,
    };
    let session_dir = get_default_session_dir_path(cwd, &agent_dir)?;
    if !exists_sync(&session_dir) {
        fs::create_dir_all(encode_node_utf8(&session_dir))
            .map_err(|cause| filesystem_error(&cause, "mkdir", &session_dir))?;
    }
    Ok(session_dir)
}

pub(super) fn parse_session_entry_line(line: &str) -> Option<FileEntry> {
    if line.trim().is_empty() {
        return None;
    }
    parse_session_file_entry(line).ok()
}

/// Offset of the last byte before `end` that matches `matches`, scanning backwards in chunks.
fn rposition_in_file(
    file: &mut File,
    end: u64,
    file_path: &JsString,
    matches: impl Fn(u8) -> bool,
) -> Result<Option<u64>, SessionManagerError> {
    let scan_size = u64::try_from(TRAILING_LINE_SCAN_BYTES)
        .map_err(|_| SessionManagerError::new("trailing-line scan size exceeds file offsets"))?;
    let mut chunk = Vec::new();
    chunk
        .try_reserve_exact(TRAILING_LINE_SCAN_BYTES)
        .map_err(|cause| SessionManagerError::new(cause.to_string()))?;
    chunk.resize(TRAILING_LINE_SCAN_BYTES, 0);
    let mut end = end;
    while end > 0 {
        let start = end.saturating_sub(scan_size);
        let length = usize::try_from(end - start)
            .map_err(|_| SessionManagerError::new("session line length exceeds addressable memory"))?;
        file.seek(SeekFrom::Start(start))
            .map_err(|cause| filesystem_error(&cause, "read", file_path))?;
        file.read_exact(&mut chunk[..length])
            .map_err(|cause| filesystem_error(&cause, "read", file_path))?;
        if let Some(position) = chunk[..length].iter().rposition(|byte| matches(*byte)) {
            let position = u64::try_from(position)
                .map_err(|_| SessionManagerError::new("session line offset exceeds file size"))?;
            return Ok(Some(start + position));
        }
        end = start;
    }
    Ok(None)
}

/// The `(start, end)` byte range of the last line that is not blank, if any.
fn find_last_content_line(
    file: &mut File,
    size: u64,
    file_path: &JsString,
) -> Result<Option<(u64, u64)>, SessionManagerError> {
    let Some(last_content) = rposition_in_file(file, size, file_path, |byte| !byte.is_ascii_whitespace())? else {
        return Ok(None);
    };
    let end = last_content + 1;
    let start = rposition_in_file(file, end, file_path, |byte| byte == b'\n')?.map_or(0, |newline| newline + 1);
    Ok(Some((start, end)))
}

pub(super) fn read_trailing_line(
    file: &mut File,
    line_start: u64,
    size: u64,
    file_path: &JsString,
) -> Result<Vec<u8>, SessionManagerError> {
    let length = usize::try_from(size - line_start)
        .map_err(|_| SessionManagerError::new("session line length exceeds addressable memory"))?;
    let mut trailing = Vec::new();
    trailing
        .try_reserve_exact(length)
        .map_err(|cause| SessionManagerError::new(cause.to_string()))?;
    trailing.resize(length, 0);
    file.seek(SeekFrom::Start(line_start))
        .map_err(|cause| filesystem_error(&cause, "read", file_path))?;
    file.read_exact(&mut trailing)
        .map_err(|cause| filesystem_error(&cause, "read", file_path))?;
    Ok(trailing)
}

pub(super) fn append_trailing_newline(file_path: &JsString) -> Result<(), SessionManagerError> {
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(encode_node_utf8(file_path))
        .map_err(|cause| filesystem_error(&cause, "open", file_path))?;
    file.write_all(b"\n")
        .map_err(|cause| filesystem_error(&cause, "write", file_path))?;
    Ok(())
}

pub(super) fn truncate_trailing_line(file_path: &JsString, line_start: u64) -> Result<(), SessionManagerError> {
    let file = OpenOptions::new()
        .write(true)
        .open(encode_node_utf8(file_path))
        .map_err(|cause| filesystem_error(&cause, "open", file_path))?;
    file.set_len(line_start)
        .map_err(|cause| filesystem_error(&cause, "truncate", file_path))
}

/// Repairs the end of a loaded transcript before the first append, matching what the reader
/// accepted: an unparsable last record (torn write or stray text, with or without a newline) is
/// truncated, and a complete last record without a newline gets one. Otherwise the append would
/// land after a bad line and the reader would then reject the file.
pub(super) fn terminate_trailing_line(file_path: &JsString) -> Result<(), SessionManagerError> {
    let encoded_path = encode_node_utf8(file_path);
    let size = fs::metadata(&encoded_path)
        .map_err(|cause| filesystem_error(&cause, "stat", file_path))?
        .len();
    let mut file = File::open(encoded_path).map_err(|cause| filesystem_error(&cause, "open", file_path))?;
    let Some((line_start, line_end)) = find_last_content_line(&mut file, size, file_path)? else {
        return Ok(());
    };
    let trailing = read_trailing_line(&mut file, line_start, line_end, file_path)?;
    let ends_with_newline =
        rposition_in_file(&mut file, size, file_path, |byte| byte == b'\n')?.is_some_and(|newline| newline + 1 == size);
    drop(file);

    if parse_session_entry_line(&decode_utf8_lossy(&trailing)).is_none() {
        truncate_trailing_line(file_path, line_start)
    } else if ends_with_newline {
        Ok(())
    } else {
        append_trailing_newline(file_path)
    }
}

/// Parse JSONL without projecting message content through scalar-only JSON.
pub(crate) fn parse_session_file_entry(line: impl Into<JsString>) -> Result<FileEntry, SessionManagerError> {
    pi_js_compat::js_json::parse_lossless(line)
        .map_err(|cause| error(cause.into_message()))
        .and_then(|value| pi_js_compat::js_json::from_value(&value).map_err(format_session_error))
}

/// The fields that classify an entry line and link it to its parent, read without building the
/// lossless value. `None` sends the line to the full parse: not a JSON object, or serde rejects it
/// (invalid UTF-8, duplicate or non-string fields, lone surrogates, deep nesting). A line accepted
/// here is valid JSON, so the full parse accepts it too.
#[derive(serde::Deserialize)]
pub(crate) struct EntrySkeleton<'a> {
    #[serde(rename = "type", borrow, default)]
    pub(crate) entry_type: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub(crate) id: Option<Cow<'a, str>>,
    #[serde(rename = "parentId", borrow, default)]
    pub(crate) parent_id: Option<Cow<'a, str>>,
    #[serde(rename = "customType", borrow, default)]
    pub(crate) custom_type: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    pub(crate) timestamp: Option<Cow<'a, str>>,
}

pub(crate) fn parse_entry_skeleton(line: &[u8]) -> Option<EntrySkeleton<'_>> {
    // Derived struct deserializers also accept arrays positionally; only objects are entries.
    let is_object = line.iter().find(|byte| !matches!(byte, b' ' | b'\t' | b'\n' | b'\r')) == Some(&b'{');
    is_object.then(|| serde_json::from_slice(line).ok()).flatten()
}

pub(super) fn decode_utf8_lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Load every entry from a session file, skipping malformed lines.
pub fn load_entries_from_file(file_path: &JsString) -> Result<Vec<FileEntry>, SessionManagerError> {
    let mut entries = Vec::new();
    for_each_entry_in_file(file_path, |entry| entries.push(entry))?;
    Ok(entries)
}

/// Visit `load_entries_from_file` entries in order without holding the whole transcript in memory.
pub(super) fn for_each_entry_in_file(
    file_path: &JsString,
    mut visit: impl FnMut(FileEntry),
) -> Result<(), SessionManagerError> {
    let source = read_session_transcript_path(&normalize(file_path)?);
    if !exists_sync(&source) {
        return Ok(());
    }
    super::super::session_transcript_spool::with_seekable_session_transcript(&source, |plain| {
        let file = File::open(encode_node_utf8(plain)).map_err(|cause| filesystem_error(&cause, "open", plain))?;
        let mut has_valid_header = None;
        for line in BufReader::with_capacity(SESSION_READ_BUFFER_SIZE, file).split(b'\n') {
            let line = line.map_err(|cause| filesystem_error(&cause, "read", plain))?;
            let Some(entry) = parse_session_entry_line(&decode_utf8_lossy(&line)) else {
                continue;
            };
            // Require the first entry to have type `session` and a string `id`; otherwise return no entries.
            if *has_valid_header.get_or_insert_with(|| is_valid_session_header(&entry)) {
                visit(entry);
            }
        }
        Ok(())
    })
    .map_err(SessionManagerError::from)
}

pub(super) fn is_valid_session_header(entry: &FileEntry) -> bool {
    matches!(entry, FileEntry::Header(header) if header.fields.get("id").and_then(JsValue::as_string).is_some())
}

pub struct LoadedSessionContextEntries {
    pub header: SessionHeader,
    pub entries: Vec<SessionEntry>,
}
/// Current context projection; source requires an existing actual filename here.
pub fn load_session_context_entries(file_path: &JsString) -> Result<LoadedSessionContextEntries, SessionManagerError> {
    let source = read_session_transcript_path(&resolve(file_path)?);
    if !exists_sync(&source) {
        return Err(error(JsString::from("Session file does not exist: ") + source));
    }
    let mut loaded = load_session_file_entries(&source, false)?.file_entries;
    if !matches!(loaded.first(), Some(FileEntry::Header(_))) {
        return Err(error(JsString::from("Session file has no valid header: ") + source));
    }
    migrate_to_current_version(&mut loaded)?;
    let FileEntry::Header(header) = loaded.remove(0) else {
        unreachable!("validated header");
    };
    let entries = loaded
        .into_iter()
        .filter_map(|e| match e {
            FileEntry::Entry(entry) => Some(entry),
            _ => None,
        })
        .collect::<Vec<_>>();
    Ok(LoadedSessionContextEntries {
        header,
        entries: build_context_entries(&entries, LeafSelection::Last),
    })
}

/// Read only the session header.
pub fn read_session_header(file_path: &JsString) -> Option<SessionHeader> {
    super::super::session_transcript_spool::with_seekable_session_transcript(file_path, |plain| {
        Ok(read_plain_session_header(plain))
    })
    .ok()
    .flatten()
}

pub(super) fn read_plain_session_header(file_path: &JsString) -> Option<SessionHeader> {
    let file = File::open(encode_node_utf8(file_path)).ok()?;
    let reader = BufReader::with_capacity(HEADER_READ_BUFFER_SIZE, file);
    let line = reader.split(b'\n').next()?.ok()?;
    let header: SessionHeader = serde_json::from_str(&String::from_utf8_lossy(&line)).ok()?;
    header.fields.get("id").and_then(JsValue::as_string)?;
    Some(header)
}

pub(super) fn session_cwd_matches(cwd: Option<&JsString>, resolved_cwd: &JsString) -> bool {
    cwd.is_some_and(|cwd| !cwd.is_empty() && resolve(cwd).is_ok_and(|resolved| resolved == *resolved_cwd))
}

/// Find the most recently modified valid session in a directory.
pub fn find_most_recent_session(
    session_dir: &JsString,
    cwd: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Result<Option<JsString>, SessionManagerError> {
    let resolved_session_dir = resolve(session_dir)?;
    let resolved_cwd = cwd.filter(|cwd| !cwd.is_empty()).map(resolve).transpose()?;
    Ok(scan_most_recent_session(
        &resolved_session_dir,
        resolved_cwd.as_ref(),
        control_db_path,
    ))
}

pub(super) fn scan_most_recent_session(
    resolved_session_dir: &JsString,
    resolved_cwd: Option<&JsString>,
    control_db_path: Option<&JsString>,
) -> Option<JsString> {
    let mut entries = fs::read_dir(encode_node_utf8(resolved_session_dir))
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    let mut newest: Option<(JsString, f64)> = None;
    for entry in entries {
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if !file_name.ends_with(".jsonl") {
            continue;
        }
        let path = node_join(resolved_session_dir, file_name.as_str());
        let Some(header) = read_session_header(&path) else {
            continue;
        };
        if let Some(resolved_cwd) = resolved_cwd {
            let metadata_cwd = read_indexed_session_cwd(control_db_path, &path).ok()?;
            if !session_cwd_matches(metadata_cwd.as_ref().or_else(|| header.cwd()), resolved_cwd) {
                continue;
            }
        }
        // statSync follows symlinks; DirEntry::metadata does not.
        let mtime = system_time_date(fs::metadata(entry.path()).ok()?.modified().ok()?);
        // Keep the first filename when Node rounds two mtimes to the same millisecond.
        if newest.as_ref().is_none_or(|(_, best)| mtime.total_cmp(best).is_gt()) {
            newest = Some((path, mtime));
        }
    }
    newest.map(|(path, _)| path)
}

pub(super) fn read_indexed_session_cwd(
    control_db_path: Option<&JsString>,
    session_path: &JsString,
) -> Result<Option<JsString>, SessionManagerError> {
    let Some(control_db_path) = control_db_path.filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    let metadata = read_session_metadata(control_db_path, session_path).map_err(control_db_error)?;
    Ok(metadata.map(|metadata| metadata.cwd))
}

// =============================================================================
// Reverse scan for current-version sessions
// =============================================================================

pub(super) struct ReverseSessionScan {
    pub(super) has_inactive_entries: bool,
    pub(super) active_path: Vec<SessionEntry>,
    pub(super) is_reading_leaf: bool,
    pub(super) required_parent_id: Option<JsString>,
    pub(super) latest_compaction: Option<(JsString, JsString)>,
    pub(super) found_first_kept_entry: bool,
    pub(super) preceding_cwd: Option<JsString>,
    pub(super) allow_incomplete_trailing_entry: bool,
    pub(super) has_authoritative_cwd: bool,
}

pub(super) struct LoadedSessionEntries {
    pub(super) entries: Vec<SessionEntry>,
    pub(super) preceding_cwd: Option<JsString>,
    pub(super) has_active_slice: bool,
}

pub(super) struct LoadedCurrentVersionSession {
    pub(super) file_entries: Vec<FileEntry>,
    pub(super) preceding_cwd: Option<JsString>,
    pub(super) has_active_slice: bool,
}

impl ReverseSessionScan {
    fn new(has_authoritative_cwd: bool) -> Self {
        Self {
            has_inactive_entries: false,
            active_path: Vec::new(),
            is_reading_leaf: true,
            required_parent_id: None,
            latest_compaction: None,
            found_first_kept_entry: false,
            preceding_cwd: None,
            allow_incomplete_trailing_entry: true,
            has_authoritative_cwd,
        }
    }

    fn loaded_active_slice(&mut self) -> LoadedSessionEntries {
        let mut entries = std::mem::take(&mut self.active_path);
        entries.reverse();
        LoadedSessionEntries {
            entries,
            preceding_cwd: self.preceding_cwd.clone(),
            has_active_slice: self.found_first_kept_entry,
        }
    }
}

pub(super) fn parse_reverse_session_entry(
    scan: &mut ReverseSessionScan,
    line: &str,
    file_path: &JsString,
) -> Result<Option<SessionEntry>, SessionManagerError> {
    if line.trim().is_empty() {
        return Ok(None);
    }
    match parse_session_file_entry(line) {
        Ok(parsed) => {
            scan.allow_incomplete_trailing_entry = false;
            match parsed {
                FileEntry::Header(_) | FileEntry::Json(_) => Ok(None),
                FileEntry::Entry(entry) => Ok(Some(entry)),
            }
        }
        Err(_) if scan.allow_incomplete_trailing_entry => {
            scan.allow_incomplete_trailing_entry = false;
            Ok(None)
        }
        Err(_) => Err(error(
            JsString::from("Session file contains malformed JSONL entry: ") + file_path,
        )),
    }
}

pub(super) fn cwd_from_changed_entry(entry: &SessionEntry) -> Option<JsString> {
    if entry.entry_type() != "custom_message" {
        return None;
    }
    let object = entry.object();
    if object.get("customType").and_then(JsValue::as_string) != Some(&JsString::from("cwd_changed")) {
        return None;
    }
    object.get("details")?.get("cwd")?.as_string().cloned()
}

pub(super) fn scan_session_entry_reverse(scan: &mut ReverseSessionScan, entry: &SessionEntry) -> bool {
    let entry_id = entry.id().unwrap_or_else(|| empty_js_string()).to_owned();
    let parent_id = entry.parent_id().cloned();

    let is_active_entry = scan.is_reading_leaf || scan.required_parent_id.as_ref() == Some(&entry_id);
    if !is_active_entry {
        scan.has_inactive_entries = true;
        return false;
    }

    scan.is_reading_leaf = false;
    if !scan.found_first_kept_entry {
        scan.active_path.push(entry.clone());
    }
    scan.required_parent_id = parent_id;
    if scan.latest_compaction.is_none()
        && entry.entry_type() == "compaction"
        && let Some(first_kept) = entry.object().get("firstKeptEntryId").and_then(JsValue::as_string)
    {
        scan.latest_compaction = Some((entry_id.clone(), first_kept.clone()));
    }
    if !scan.found_first_kept_entry {
        scan.found_first_kept_entry = scan
            .latest_compaction
            .as_ref()
            .is_some_and(|(_, first_kept)| first_kept == &entry_id);
        return scan.found_first_kept_entry && scan.has_authoritative_cwd;
    }

    scan.preceding_cwd = cwd_from_changed_entry(entry);
    scan.preceding_cwd.is_some()
}

/// Past the first kept entry the scan only follows ancestors to a `cwd_changed` entry. Decide a
/// line from its skeleton when that is enough; `false` sends it to the full parse.
pub(super) fn skip_line_past_cutoff(scan: &mut ReverseSessionScan, line: &[u8]) -> bool {
    if !scan.found_first_kept_entry || scan.allow_incomplete_trailing_entry {
        return false;
    }
    let Some(skeleton) = parse_entry_skeleton(line) else {
        return false;
    };
    let entry_type = skeleton.entry_type.as_deref();
    if entry_type == Some("session") {
        return true;
    }
    let id = JsString::from(skeleton.id.as_deref().unwrap_or_default());
    if scan.required_parent_id.as_ref() != Some(&id) {
        scan.has_inactive_entries = true;
        return true;
    }
    if entry_type == Some("custom_message") && skeleton.custom_type.as_deref() == Some("cwd_changed") {
        return false;
    }
    scan.required_parent_id = skeleton.parent_id.as_deref().map(JsString::from);
    scan.preceding_cwd = None;
    true
}

pub(super) fn scan_complete_reverse_lines(
    scan: &mut ReverseSessionScan,
    pending: &[u8],
    file_path: &JsString,
) -> Result<(Vec<u8>, Option<LoadedSessionEntries>), SessionManagerError> {
    let mut line_end = pending.len();
    while let Some(newline_index) = pending[..line_end].iter().rposition(|byte| *byte == b'\n') {
        let bytes = &pending[newline_index + 1..line_end];
        if !skip_line_past_cutoff(scan, bytes)
            && let Some(entry) = parse_reverse_session_entry(scan, &decode_utf8_lossy(bytes), file_path)?
            && scan_session_entry_reverse(scan, &entry)
        {
            return Ok((Vec::new(), Some(scan.loaded_active_slice())));
        }
        line_end = newline_index;
        if line_end == 0 {
            break;
        }
    }
    Ok((pending[..line_end].to_vec(), None))
}

pub(super) fn validate_complete_reverse_scan(
    scan: &ReverseSessionScan,
    file_path: &JsString,
) -> Result<(), SessionManagerError> {
    let has_unresolved_active_parent = !scan.active_path.is_empty() && scan.required_parent_id.is_some();
    if has_unresolved_active_parent && !scan.found_first_kept_entry {
        return Err(error(
            JsString::from("Session file contains a broken active parent chain: ") + file_path,
        ));
    }
    if let Some((id, first_kept)) = &scan.latest_compaction
        && !scan.found_first_kept_entry
    {
        return Err(error(
            JsString::from("Session compaction ")
                + id
                + " references missing firstKeptEntryId "
                + first_kept
                + ": "
                + file_path,
        ));
    }
    Ok(())
}

pub(super) fn read_current_version_session_entries(
    file: &mut File,
    file_size: u64,
    file_path: &JsString,
    has_authoritative_cwd: bool,
) -> Result<Option<LoadedSessionEntries>, SessionManagerError> {
    let mut scan = ReverseSessionScan::new(has_authoritative_cwd);
    let mut position = file_size;
    let mut pending: Vec<u8> = Vec::new();

    while position > 0 {
        let bytes_to_read = (SESSION_READ_BUFFER_SIZE as u64).min(position) as usize;
        position -= bytes_to_read as u64;
        file.seek(SeekFrom::Start(position))
            .map_err(|error| SessionManagerError::new(error.to_string()))?;
        let mut buffer = vec![0_u8; bytes_to_read];
        let bytes_read = file
            .read(&mut buffer)
            .map_err(|error| SessionManagerError::new(error.to_string()))?;
        buffer.truncate(bytes_read);
        buffer.extend_from_slice(&pending);
        pending = buffer;

        let (remaining, loaded) = scan_complete_reverse_lines(&mut scan, &pending, file_path)?;
        if let Some(loaded) = loaded {
            return Ok(Some(loaded));
        }
        pending = remaining;
    }

    if !skip_line_past_cutoff(&mut scan, &pending)
        && let Some(entry) = parse_reverse_session_entry(&mut scan, &decode_utf8_lossy(&pending), file_path)?
        && scan_session_entry_reverse(&mut scan, &entry)
    {
        return Ok(Some(scan.loaded_active_slice()));
    }
    validate_complete_reverse_scan(&scan, file_path)?;
    if scan.found_first_kept_entry || !scan.has_inactive_entries {
        return Ok(Some(scan.loaded_active_slice()));
    }
    Ok(None)
}

pub(super) fn load_current_version_entries_from_file(
    file_path: &JsString,
    header: SessionHeader,
    has_authoritative_cwd: bool,
) -> Result<LoadedCurrentVersionSession, SessionManagerError> {
    super::super::session_transcript_spool::with_seekable_session_transcript(file_path, |plain| {
        let mut file =
            File::open(encode_node_utf8(plain)).map_err(|error| SessionManagerError::new(error.to_string()))?;
        let file_size = file
            .metadata()
            .map_err(|error| SessionManagerError::new(error.to_string()))?
            .len();
        let Some(loaded) =
            read_current_version_session_entries(&mut file, file_size, file_path, has_authoritative_cwd)?
        else {
            return Ok(LoadedCurrentVersionSession {
                file_entries: load_entries_from_file(plain)?,
                preceding_cwd: None,
                has_active_slice: false,
            });
        };
        let mut file_entries = vec![FileEntry::Header(header)];
        file_entries.extend(loaded.entries.into_iter().map(FileEntry::Entry));
        Ok(LoadedCurrentVersionSession {
            file_entries,
            preceding_cwd: loaded.preceding_cwd,
            has_active_slice: loaded.has_active_slice,
        })
    })
    .map_err(SessionManagerError::from)
}

pub(super) fn load_session_file_entries(
    file_path: &JsString,
    has_authoritative_cwd: bool,
) -> Result<LoadedCurrentVersionSession, SessionManagerError> {
    super::super::session_transcript_spool::with_seekable_session_transcript(file_path, |plain| {
        if let Some(header) = read_session_header(plain)
            && header.version() == Some(CURRENT_SESSION_VERSION)
        {
            return load_current_version_entries_from_file(plain, header, has_authoritative_cwd)
                .map_err(pi_js_compat::callback_error::CallbackError::from);
        }
        Ok(LoadedCurrentVersionSession {
            file_entries: load_entries_from_file(plain)?,
            preceding_cwd: None,
            has_active_slice: false,
        })
    })
    .map_err(SessionManagerError::from)
}

// =============================================================================
// Session info
// =============================================================================
