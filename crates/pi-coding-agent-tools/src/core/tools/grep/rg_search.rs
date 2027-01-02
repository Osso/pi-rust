//! Runs `rg --json` for one search: builds its arguments, spawns it, parses match events into a
//! bounded match collection, and stops it at the match limit or on abort.

use super::*;

/// A fixed-text search of a 92 GB folder ran for minutes. Outside that project 99 % of searches ended within 4 s.
pub(super) const SEARCH_TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

pub(super) struct MatchEntry {
    pub(super) file_path: JsString,
    pub(super) line_number: f64,
    pub(super) is_match: bool,
    pub(super) line_text: Option<GrepText>,
    pub(super) first_submatch_bytes: Option<Range<usize>>,
}

#[derive(Default)]
pub(super) struct MatchCollection {
    pub(super) entries: Vec<MatchEntry>,
    pub(super) match_count: f64,
    pub(super) match_limit_reached: bool,
    pub(super) time_limit_reached: bool,
    killed_due_to_limit: bool,
    trailing_context: Option<(JsString, f64)>,
    pub(super) search_errors: Vec<JsString>,
}

impl MatchCollection {
    fn add(&mut self, entry: MatchEntry, limit: f64, context: f64) -> bool {
        let Some((file, end_line)) = &self.trailing_context else {
            if entry.is_match {
                self.match_count += 1.0;
                if self.match_count >= limit {
                    self.trailing_context = Some((entry.file_path.clone(), entry.line_number + context));
                }
            }
            self.entries.push(entry);
            return false;
        };

        let in_window = file == &entry.file_path && entry.line_number <= *end_line;
        if in_window {
            self.entries.push(MatchEntry {
                is_match: false,
                ..entry
            });
        }
        if entry.is_match && !in_window {
            self.match_limit_reached = true;
        }
        self.match_limit_reached && !(in_window && entry.line_number < *end_line)
    }
}

fn decode_rg_text(data: Option<&JsValue>) -> Option<GrepText> {
    let data = data?;
    if let Some(text) = data.get("text").and_then(Value::as_string) {
        return Some(GrepText::Text(text.clone()));
    }
    let bytes = data.get("bytes").and_then(Value::as_string)?;
    Some(GrepText::Bytes(pi_js_compat::base64::buffer_from_base64(bytes.clone())))
}

fn decode_rg_line(data: &JsValue) -> Option<GrepText> {
    let line = data.get("lines")?;
    let omitted = line.get("omitted").is_some_and(pi_js_compat::js_json::is_truthy);
    if omitted {
        return None;
    }
    decode_rg_text(Some(line))
}

fn first_submatch_bytes(data: &JsValue) -> Option<Range<usize>> {
    let submatch = data.get("submatches")?.as_array()?.first()?;
    let start = usize::try_from(submatch.get("start")?.as_u64()?).ok()?;
    let end = usize::try_from(submatch.get("end")?.as_u64()?).ok()?;
    (start <= end).then_some(start..end)
}

fn parse_rg_event(line: &str) -> Option<JsValue> {
    if line
        .trim_matches(pi_js_compat::string::is_js_whitespace_char)
        .is_empty()
    {
        return None;
    }
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        return None;
    };
    if event.is_null() {
        crate::utils::uncaught::throw_native_uncaught(NativeNodeError::from_constructor(
            NativeErrorClass::TypeError,
            "Cannot read properties of null (reading 'type')",
        ));
    }
    Some(event)
}

fn match_entry_from_rg_event(event: &JsValue, search: &GrepSearch) -> Option<MatchEntry> {
    let event_type = event.get("type").and_then(Value::as_string);
    let is_match = event_type == Some(&JsString::from("match"));
    if !is_match && event_type != Some(&JsString::from("context")) {
        return None;
    }
    let data = event.get("data")?;
    let path = decode_rg_text(data.get("path"))?;
    let file_path = match path {
        GrepText::Text(text) => text,
        bytes => bytes.text().into_owned(),
    };
    if file_path.is_empty() {
        return None;
    }
    let line_number = data.get("line_number").and_then(Value::as_f64)?;
    if search.is_directory
        && let Some(glob) = search.input.glob.as_ref().filter(|glob| !glob.is_empty())
        && !matches_grep_glob(&format_path(&search.search_path, search.is_directory, &file_path), glob)
    {
        return None;
    }
    Some(MatchEntry {
        file_path,
        line_number,
        is_match,
        line_text: decode_rg_line(data),
        first_submatch_bytes: if is_match { first_submatch_bytes(data) } else { None },
    })
}

fn record_match_line(matches: &mut MatchCollection, line: &str, search: &GrepSearch) -> bool {
    let Some(event) = parse_rg_event(line) else {
        return false;
    };
    let Some(entry) = match_entry_from_rg_event(&event, search) else {
        return false;
    };
    matches.add(entry, search.effective_limit, search.context)
}

/// ripgrep refuses a pattern with a NUL byte unless it treats binary files as text.
fn has_nul_escape(pattern: &JsString) -> bool {
    [r"\x00", r"\x{0}", r"\x{00}", r"\u0000"]
        .iter()
        .any(|escape| pattern.contains(*escape))
}

fn rg_arguments(search: &GrepSearch) -> Vec<JsString> {
    let input = &search.input;
    let mut args = vec![
        "--no-config".into(),
        "--json".into(),
        "--max-columns".into(),
        DEFAULT_MAX_BYTES.to_string().into(),
        "--line-number".into(),
        "--color=never".into(),
        "--hidden".into(),
    ];
    if !search.inside_git_repo {
        args.push("--no-require-git".into());
    }
    if input.ignore_case {
        args.push("--ignore-case".into());
    }
    if input.literal {
        args.push("--fixed-strings".into());
    } else if has_nul_escape(&input.pattern) {
        args.push("--text".into());
    }
    if let Some(glob) = input.glob.as_ref().filter(|glob| !glob.is_empty()) {
        args.extend(grep_glob_args(glob));
    }
    if search.context > 0.0 {
        args.push("--context".into());
        args.push(pi_js_compat::number::js_number_to_string(search.context).into());
    }
    args.push("--".into());
    args.push(input.pattern.clone());
    args.push(search.search_path.clone());
    args
}

fn spawn_rg(rg_path: &JsString, args: &[JsString]) -> Result<tokio::process::Child, ToolError> {
    pi_js_compat::node_child_process::validate_spawn_arguments(rg_path, args)
        .map_err(|error| ToolError::new(error.message.clone()))?;
    let mut command = tokio::process::Command::new(encode_node_utf8(rg_path));
    command
        .args(args.iter().map(encode_node_utf8))
        .env_clear()
        .envs(pi_js_compat::process_env::vars())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    command.spawn().map_err(|error| {
        ToolError::new(js_format!(
            "Failed to run ripgrep: spawn {} {}",
            rg_path,
            node_error_code(&error)
        ))
    })
}

pub(super) async fn collect_matches(
    rg_path: &JsString,
    search: &GrepSearch,
    signal: Option<&AbortSignal>,
) -> Result<MatchCollection, ToolError> {
    // ripgrep blocks reading an explicitly named pipe; it already skips pipes inside directories.
    if let Some(message) =
        super::super::node_fs::named_pipe_error(std::path::Path::new(&encode_node_utf8(&search.search_path)))
    {
        return Err(ToolError::new(message));
    }
    let args = rg_arguments(search);
    let mut child = spawn_rg(rg_path, &args)?;
    let (mut matches, status, stderr) = drain_rg_child(&mut child, search, signal).await?;
    check_aborted(signal)?;
    matches.search_errors = check_rg_exit(
        status,
        &stderr,
        matches.killed_due_to_limit || matches.time_limit_reached,
        matches.match_count,
    )?;
    Ok(matches)
}

async fn drain_rg_child(
    child: &mut tokio::process::Child,
    search: &GrepSearch,
    mut signal: Option<&AbortSignal>,
) -> Result<(MatchCollection, std::process::ExitStatus, String), ToolError> {
    let mut stdout = child.stdout.take().expect("rg stdout");
    let stderr = child.stderr.take().expect("rg stderr");
    let stderr_read = read_utf8_chunks(stderr);
    tokio::pin!(stderr_read);
    let time_limit = tokio::time::sleep(search.time_limit);
    tokio::pin!(time_limit);
    let mut matches = MatchCollection::default();
    let mut reader = LineBuffer::default();
    let mut bytes = [0; RG_READ_BUFFER_BYTES];
    let mut stdout_open = true;
    let mut status = None;
    let mut stderr = None;
    let mut stop_requested = false;
    while stdout_open || status.is_none() || stderr.is_none() {
        tokio::select! {
            count = stdout.read(&mut bytes), if stdout_open => {
                let count = count.unwrap_or_else(|error| throw_rg_pipe_error(&error));
                stdout_open = count != 0;
                if record_rg_chunk(&mut matches, &mut reader, &bytes[..count], search) {
                    stop_rg_child(child, &mut stop_requested)?;
                }
            }
            result = &mut stderr_read, if stderr.is_none() => stderr = Some(result.unwrap_or_else(|error| throw_rg_pipe_error(&error))),
            result = child.wait(), if status.is_none() => status = Some(result.map_err(|error| ToolError::new(error.to_string()))?),
            () = &mut time_limit, if status.is_none() && !stop_requested => {
                matches.time_limit_reached = true;
                stop_rg_child(child, &mut stop_requested)?;
            }
            () = crate::core::tools::wait_for_abort(signal) => {
                signal = None;
                stop_rg_child(child, &mut stop_requested)?;
            }
        }
    }
    Ok((
        matches,
        status.expect("rg process exited"),
        stderr.expect("rg stderr closed"),
    ))
}

fn record_rg_chunk(matches: &mut MatchCollection, reader: &mut LineBuffer, bytes: &[u8], search: &GrepSearch) -> bool {
    let lines = if bytes.is_empty() {
        std::mem::take(reader).finish()
    } else {
        reader.feed(bytes, None);
        reader.take_completed_lines()
    };
    if search.file_excluded || matches.killed_due_to_limit {
        return false;
    }
    for line in lines {
        if record_match_line(matches, &line, search) {
            matches.killed_due_to_limit = true;
            return true;
        }
    }
    false
}

fn stop_rg_child(child: &mut tokio::process::Child, stop_requested: &mut bool) -> Result<(), ToolError> {
    if *stop_requested {
        return Ok(());
    }
    *stop_requested = true;
    crate::utils::child_process::send_child_sigterm(child)
        .map_err(|error| ToolError::new(format!("Failed to run ripgrep: kill {}", node_error_code(&error))))
}

fn check_rg_exit(
    status: std::process::ExitStatus,
    stderr: &str,
    killed_due_to_limit: bool,
    match_count: f64,
) -> Result<Vec<JsString>, ToolError> {
    let code = status.code();
    // Pinned grep.ts:372-375: a limit stop keeps search errors rg wrote before it was stopped.
    let search_errors = if (code == Some(2) || killed_due_to_limit) && match_count > 0.0 {
        let trimmed = stderr.trim_matches(pi_js_compat::string::is_js_whitespace_char);
        if trimmed.is_empty() {
            Vec::new()
        } else {
            trimmed.split('\n').map(JsString::from).collect()
        }
    } else {
        Vec::new()
    };
    if !killed_due_to_limit && code != Some(0) && code != Some(1) && search_errors.is_empty() {
        let message = stderr.trim_matches(pi_js_compat::string::is_js_whitespace_char);
        let message = if message.is_empty() {
            format!(
                "ripgrep exited with code {}",
                code.map_or("null".to_owned(), |code| code.to_string())
            )
        } else {
            without_pcre2_suggestion(message).to_owned()
        };
        return Err(ToolError::new(message));
    }
    Ok(search_errors)
}

/// The paragraph a PCRE2-enabled ripgrep build appends to a regex parse error. It names `--pcre2`,
/// which the grep tool does not expose, and it makes the error depend on how rg was built.
const PCRE2_SUGGESTION: &str =
    "\n\nConsider enabling PCRE2 with the --pcre2 flag, which can handle backreferences\nand look-around.";

/// A regex parse error reads the same from every ripgrep build: without the PCRE2 suggestion.
fn without_pcre2_suggestion(message: &str) -> &str {
    match message.strip_suffix(PCRE2_SUGGESTION) {
        Some(error) if message.starts_with("rg: regex parse error:") => error,
        _ => message,
    }
}

fn throw_rg_pipe_error(error: &io::Error) -> ! {
    // Readline and stderr stream errors escape the tool as uncaught errors.
    crate::utils::uncaught::throw_native_uncaught(NativeNodeError::from(
        pi_js_compat::node_fs::node_stream_error_record(error, "read"),
    ))
}

pub(super) async fn read_grep_file_lines(operations: &dyn GrepOperations, file_path: &JsString) -> Vec<GrepText> {
    let Ok(content) = operations.read_file(file_path).await else {
        return Vec::new();
    };
    let mut lines: Vec<_> = match content {
        GrepText::Text(text) => text.split('\n').map(GrepText::Text).collect(),
        GrepText::Bytes(bytes) => rg_file_bytes(&bytes)
            .split(|&byte| byte == b'\n')
            .map(|line| GrepText::Bytes(line.to_vec()))
            .collect(),
    };
    if lines.len() > 1 && lines.last().is_some_and(GrepText::is_empty) {
        lines.pop();
    }
    lines
}

/// Match ripgrep's BOM handling before splitting lines or interpreting byte offsets.
fn rg_file_bytes(bytes: &[u8]) -> Cow<'_, [u8]> {
    match bytes {
        [0xff, 0xfe, utf16 @ ..] => Cow::Owned(utf16_to_utf8(utf16, u16::from_le_bytes)),
        [0xfe, 0xff, utf16 @ ..] => Cow::Owned(utf16_to_utf8(utf16, u16::from_be_bytes)),
        [0xef, 0xbb, 0xbf, utf8 @ ..] => Cow::Borrowed(utf8),
        _ => Cow::Borrowed(bytes),
    }
}

fn utf16_to_utf8(bytes: &[u8], decode_unit: fn([u8; 2]) -> u16) -> Vec<u8> {
    let (pairs, remainder) = bytes.as_chunks::<2>();
    let units: Vec<_> = pairs.iter().copied().map(decode_unit).collect();
    let mut text = String::from_utf16_lossy(&units);
    let ends_with_high_surrogate = units
        .last()
        .copied()
        .is_some_and(pi_js_compat::unicode::is_high_surrogate);
    if !remainder.is_empty() && !ends_with_high_surrogate {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn exit_code_status(code: i32) -> std::process::ExitStatus {
        std::os::unix::process::ExitStatusExt::from_raw(code << 8)
    }

    #[cfg(windows)]
    fn exit_code_status(code: u32) -> std::process::ExitStatus {
        std::os::windows::process::ExitStatusExt::from_raw(code)
    }

    /// An incomplete search must never read as "the text is not there".
    #[cfg(unix)]
    #[tokio::test]
    async fn a_search_over_the_time_limit_keeps_its_matches_and_says_that_it_is_incomplete() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let root: JsString = folder.path().to_str().unwrap().into();
        let rg = folder.path().join("rg");
        let found = r#"{"type":"match","data":{"path":{"text":"a.txt"},"lines":{"text":"needle\\n"},"line_number":7}}"#;
        for (output, expected) in [
            (found, "a.txt:7: needle"),
            ("", "No matches found in the files searched so far"),
        ] {
            std::fs::write(&rg, format!("#!/bin/sh\nprintf '{output}\\n'\nexec sleep 60\n")).unwrap();
            std::fs::set_permissions(&rg, std::fs::Permissions::from_mode(0o755)).unwrap();
            let input = parse_grep_input(&json!({"pattern":"needle"})).unwrap();
            let mut search = prepare_grep_search(input, &root, root.clone(), &LocalGrepOperations)
                .await
                .unwrap();
            search.time_limit = std::time::Duration::from_secs(1);
            let matches = collect_matches(&rg.to_str().unwrap().into(), &search, None)
                .await
                .unwrap();
            let result = format_grep_result(&LocalGrepOperations, &search, &matches).await;
            let result = pi_js_compat::js_json::to_value(&result).unwrap();
            let text = result["content"][0]["text"].as_string().unwrap().to_utf8_lossy();
            assert!(text.contains(expected), "{text}");
            assert!(text.contains("Search stopped after 1 s: INCOMPLETE"), "{text}");
        }
    }

    const LOOK_AROUND_ERROR: &str = "rg: regex parse error:\n    (?:(?<=x)foo)\n       ^^^^\nerror: look-around, including look-ahead and look-behind, is not supported";

    /// QA r147 EEG F7: rg built with PCRE2 appends a `--pcre2` hint to regex errors and rg built
    /// without it does not; the grep error is the same for both builds. Other errors keep their text.
    #[test]
    fn regex_errors_drop_the_pcre2_suggestion_of_pcre2_builds() {
        let exit_2 = exit_code_status(2);
        let pcre2_build = format!("{LOOK_AROUND_ERROR}{PCRE2_SUGGESTION}\n");
        for stderr in [pcre2_build.as_str(), LOOK_AROUND_ERROR] {
            let error = check_rg_exit(exit_2, stderr, false, 0.0).expect_err("regex error");
            assert_eq!(error.message, LOOK_AROUND_ERROR);
        }
        let other = format!("rg: nope: No such file or directory (os error 2){PCRE2_SUGGESTION}");
        let error = check_rg_exit(exit_2, &other, false, 0.0).expect_err("rg error");
        assert_eq!(error.message, other.as_str());
    }
}
