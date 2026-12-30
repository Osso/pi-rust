//! Stage full transcripts outside the checkout; the host helper transfers ownership.
use super::*;
use crate::core::session_control_db::{list_descendant_session_paths, read_session_metadata};
use crate::core::session_delete::MOVED_HISTORY_PREFIX;
use crate::core::session_transcript::read_session_transcript_path;
use pi_js_compat::js_json::parse_lossless;
#[cfg(test)]
use std::collections::HashSet;
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Write};

fn js_string_of(path: &Path) -> JsString {
    path.to_string_lossy().as_ref().into()
}
fn io_error(error: std::io::Error) -> JsString {
    error.to_string().into()
}

pub(super) fn stage(
    source: &Path,
    project_root: &Path,
    sessions: &[Session],
    db: &JsString,
) -> Result<(tempfile::TempDir, PathBuf), JsString> {
    let parent = source.parent().ok_or_else(|| JsString::from("Missing source parent"))?;
    let dir = tempfile::Builder::new()
        .prefix(MOVED_HISTORY_PREFIX)
        .tempdir_in(parent)
        .map_err(io_error)?;
    let virtual_dir = project_root.join(dir.path().file_name().expect("temporary directory name"));
    let mut stage = Stage {
        dir: dir.path(),
        virtual_dir: &virtual_dir,
        files: IndexMap::new(),
    };
    for session in sessions {
        stage.collect(session, db)?;
    }
    for (source, file) in &stage.files {
        stage.copy(source, file)?;
    }
    Ok((dir, virtual_dir))
}

struct File {
    id: JsString,
    old_cwd: JsString,
    cwd: JsString,
    parent: Option<JsString>,
}
struct Stage<'a> {
    dir: &'a Path,
    virtual_dir: &'a Path,
    files: IndexMap<String, File>,
}
fn plain(path: &JsString) -> String {
    encode_node_utf8(path).trim_end_matches(".zst").to_owned()
}
impl Stage<'_> {
    fn collect(&mut self, session: &Session, db: &JsString) -> Result<(), JsString> {
        let cwd = js_string_of(&session.new_cwd);
        self.files.insert(
            plain(&session.path),
            File {
                id: session.id.clone(),
                old_cwd: field(&session.summary, "cwd")?.clone(),
                cwd: cwd.clone(),
                parent: None,
            },
        );
        let children =
            list_descendant_session_paths(db.clone(), session.path.clone()).map_err(|e| e.message().clone())?;
        for child in children {
            let row = read_session_metadata(db.clone(), child.clone())
                .map_err(|e| e.message().clone())?
                .ok_or_else(|| JsString::from("Missing child session metadata"))?;
            self.files.insert(
                plain(&child),
                File {
                    id: row.id,
                    old_cwd: row.cwd,
                    cwd: cwd.clone(),
                    parent: row.parent_session_path,
                },
            );
        }
        Ok(())
    }
    fn copy(&self, source: &str, file: &File) -> Result<(), JsString> {
        let name = filename(&file.id)?;
        let mut out = BufWriter::new(fs::File::create_new(self.dir.join(name)).map_err(io_error)?);
        let mut lines = reader(source)?.lines();
        let first = lines
            .next()
            .ok_or_else(|| JsString::from("Empty transcript"))?
            .map_err(io_error)?;
        let header = self.header(&first, file)?;
        writeln!(out, "{header}").map_err(io_error)?;
        for line in lines {
            let line = line.map_err(io_error)?;
            let line = if line.contains("cwd_changed") {
                remap_cwd(line, &file.old_cwd, &file.cwd)?
            } else {
                line
            };
            writeln!(out, "{line}").map_err(io_error)?;
        }
        out.flush().map_err(io_error)
    }
    fn header(&self, line: &str, file: &File) -> Result<String, JsString> {
        let mut value = parse_lossless(line).map_err(|e| JsString::from(e.to_string()))?;
        let JsValue::Object(ref mut header) = value else {
            return Err("Invalid transcript header".into());
        };
        if field(header, "type")? != "session" || field(header, "id")? != &file.id {
            return Err("Session header mismatch".into());
        }
        header.insert("cwd".into(), JsValue::String(file.cwd.clone()));
        let parent = file
            .parent
            .as_ref()
            .or_else(|| header.get("parentSession").and_then(JsValue::as_string));
        if let Some(parent) = parent.and_then(|p| self.files.get(&plain(p))) {
            let path = self.virtual_dir.join(filename(&parent.id)?);
            header.insert("parentSession".into(), JsValue::String(js_string_of(&path)));
        } else {
            header.shift_remove("parentSession");
        }
        Ok(stringify_lossless(&value))
    }
}
fn filename(id: &JsString) -> Result<String, JsString> {
    let id = id.to_utf8().map_err(|_| JsString::from("Invalid session ID"))?;
    if id.is_empty() || id.contains(['/', char::from(92)]) {
        return Err("Invalid session ID".into());
    }
    Ok(format!("{id}.jsonl"))
}
fn reader(source: &str) -> Result<Box<dyn BufRead>, JsString> {
    let path = encode_node_utf8(&read_session_transcript_path(source));
    let file = fs::File::open(&path).map_err(io_error)?;
    if path.ends_with(".zst") {
        return Ok(Box::new(BufReader::new(zstd::Decoder::new(file).map_err(io_error)?)));
    }
    Ok(Box::new(BufReader::new(file)))
}
/// Renames the notes of the moved directory. A note of an earlier directory keeps its name, because
/// its instructions belong to that directory.
fn remap_cwd(line: String, old_cwd: &JsString, cwd: &JsString) -> Result<String, JsString> {
    let mut value = parse_lossless(&line).map_err(|e| JsString::from(e.to_string()))?;
    let is_note = value.get("customType").and_then(JsValue::as_string) == Some(&"cwd_changed".into());
    let note_cwd = value.get("details").and_then(|details| details.get("cwd"));
    if !is_note || note_cwd.and_then(JsValue::as_string) != Some(old_cwd) {
        return Ok(line);
    }
    if let JsValue::Object(ref mut entry) = value {
        let instructions = entry
            .get("content")
            .and_then(JsValue::as_string)
            .and_then(|content| content.find("\n\n").map(|start| content.slice(start, content.len())))
            .unwrap_or_default();
        entry.insert(
            "content".into(),
            JsValue::String(js_format!("Working directory changed to {}.{}", cwd, instructions)),
        );
        if let Some(JsValue::Object(details)) = entry.get_mut("details") {
            details.insert("cwd".into(), JsValue::String(cwd.clone()));
            details.shift_remove("previousCwd");
        }
    }
    Ok(stringify_lossless(&value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::session_control_db::WritableSessionMetadata;

    fn session(id: &str, path: &Path, old_cwd: &str, new_cwd: &Path) -> Session {
        Session {
            id: id.into(),
            path: js_string_of(path),
            new_cwd: new_cwd.to_path_buf(),
            summary: [("cwd".into(), JsValue::String(old_cwd.into()))].into_iter().collect(),
            running: true,
        }
    }

    fn write_transcript(path: &Path, id: &str, cwd: &str, parent: Option<&str>) -> String {
        let parent_field = parent.map_or_else(String::new, |p| format!(r#","parentSession":"{}""#, p));
        let text = format!(
            "{{\"type\":\"session\",\"version\":3,\"id\":\"{}\",\"timestamp\":\"2026-01-01T00:00:00Z\",\"cwd\":\"{}\"{} }}\n\
             {{\"type\":\"custom_message\",\"id\":\"cwd-1\",\"parentId\":null,\"timestamp\":\"2026-01-01T00:00:01Z\",\"customType\":\"cwd_changed\",\"content\":\"Working directory changed from {} to {}.\",\"details\":{{\"previousCwd\":\"{}\",\"cwd\":\"{}\"}},\"display\":true}}\n\
             {{\"type\":\"message\",\"id\":\"m1\",\"parentId\":\"cwd-1\",\"timestamp\":\"2026-01-01T00:00:02Z\",\"message\":{{\"role\":\"user\",\"content\":\"hi\"}}}}\n",
            id, cwd, parent_field, cwd, cwd, cwd, cwd
        );
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &text).unwrap();
        text
    }

    fn metadata(path: &Path, id: &str, cwd: &str, parent: Option<PathBuf>, subagent: bool) -> WritableSessionMetadata {
        WritableSessionMetadata {
            session_path: js_string_of(path),
            id: id.into(),
            cwd: cwd.into(),
            name: None,
            parent_session_path: parent.map(|p| js_string_of(&p)),
            archived_at: None,
            is_archived: None,
            is_subagent: Some(subagent),
            subagent_name: None,
            model_provider: None,
            model_id: None,
            thinking_level: None,
            created_at: "2026-01-01T00:00:00Z".into(),
            modified_at: "2026-01-01T00:00:00Z".into(),
            message_count: 1,
            first_message: "hi".into(),
        }
    }

    fn header_of(text: &str) -> JsValue {
        parse_lossless(text.lines().next().unwrap()).unwrap()
    }

    #[test]
    fn stages_main_and_descendants_with_remapped_cwd_and_parent() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("checkout");
        let project_root = Path::new("/home/osso/acme");
        let old_cwd = source.display().to_string();
        let new_cwd = project_root.join("src");
        let sessions_dir = root.path().join("sessions");
        let main_path = sessions_dir.join("2026-01-01_main.jsonl");
        let child_path = sessions_dir.join("2026-01-01_child.jsonl");
        let grandchild_path = sessions_dir.join("2026-01-01_grandchild.jsonl");
        let main_text = write_transcript(&main_path, "main-id", &old_cwd, None);
        let child_text = write_transcript(
            &child_path,
            "child-id",
            &old_cwd,
            Some(&main_path.display().to_string()),
        );
        write_transcript(
            &grandchild_path,
            "grandchild-id",
            &old_cwd,
            Some(&child_path.display().to_string()),
        );

        let db_path = root.path().join("control.db");
        let db = js_string_of(&db_path);
        crate::core::session_control_db::write_session_metadata(
            db.clone(),
            &metadata(&main_path, "main-id", &old_cwd, None, false),
        )
        .unwrap();
        crate::core::session_control_db::write_session_metadata(
            db.clone(),
            &metadata(&child_path, "child-id", &old_cwd, Some(main_path.clone()), true),
        )
        .unwrap();
        crate::core::session_control_db::write_session_metadata(
            db.clone(),
            &metadata(
                &grandchild_path,
                "grandchild-id",
                &old_cwd,
                Some(child_path.clone()),
                true,
            ),
        )
        .unwrap();

        let (dir, virtual_dir) = stage(
            &source,
            project_root,
            &[session("main-id", &main_path, &old_cwd, &new_cwd)],
            &db,
        )
        .unwrap();

        assert_eq!(virtual_dir.parent(), Some(project_root));
        assert!(
            virtual_dir
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(MOVED_HISTORY_PREFIX)
        );
        assert_eq!(dir.path().parent(), Some(root.path()));
        assert!(!dir.path().starts_with(&source));

        let staged_main = fs::read_to_string(dir.path().join("main-id.jsonl")).unwrap();
        let staged_child = fs::read_to_string(dir.path().join("child-id.jsonl")).unwrap();
        let staged_grandchild = fs::read_to_string(dir.path().join("grandchild-id.jsonl")).unwrap();

        let main_header = header_of(&staged_main);
        assert_eq!(
            main_header.get("cwd").and_then(JsValue::as_string),
            Some(&js_string_of(&new_cwd))
        );
        assert!(main_header.get("parentSession").is_none());

        let child_header = header_of(&staged_child);
        assert_eq!(
            child_header.get("cwd").and_then(JsValue::as_string),
            Some(&js_string_of(&new_cwd))
        );
        assert_eq!(
            child_header.get("parentSession").and_then(JsValue::as_string),
            Some(&js_string_of(&virtual_dir.join("main-id.jsonl")))
        );
        assert_eq!(
            header_of(&staged_grandchild)
                .get("parentSession")
                .and_then(JsValue::as_string),
            Some(&js_string_of(&virtual_dir.join("child-id.jsonl")))
        );

        for staged in [&staged_main, &staged_child, &staged_grandchild] {
            assert!(staged.contains(&format!("\"cwd\":\"{}\"", new_cwd.display())));
            assert!(!staged.contains(&old_cwd));
            assert!(staged.lines().count() >= 3);
        }

        assert_eq!(fs::read_to_string(&main_path).unwrap(), main_text);
        assert_eq!(fs::read_to_string(&child_path).unwrap(), child_text);
    }

    #[test]
    fn move_renames_only_notes_of_the_moved_directory_and_keeps_their_instructions() {
        let line = serde_json::json!({
            "type": "custom_message",
            "customType": "cwd_changed",
            "content": "Working directory changed from /a to /old.\n\nProject rules:\n\nUse tabs.",
            "details": {"previousCwd": "/a", "cwd": "/old"},
        });

        let moved = remap_cwd(line.to_string(), &"/old".into(), &"/new".into()).unwrap();
        assert_eq!(
            parse_lossless(&moved)
                .unwrap()
                .get("content")
                .and_then(JsValue::as_string),
            Some(&"Working directory changed to /new.\n\nProject rules:\n\nUse tabs.".into())
        );

        let earlier = remap_cwd(line.to_string(), &"/later".into(), &"/new".into()).unwrap();
        assert_eq!(earlier, line.to_string());
    }

    #[test]
    fn stages_archived_descendant_as_plain_jsonl() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("checkout");
        let project_root = Path::new("/home/osso/acme");
        let new_cwd = project_root.to_path_buf();
        let sessions_dir = root.path().join("sessions");
        let main_path = sessions_dir.join("main.jsonl");
        write_transcript(&main_path, "main-id", "/old", None);
        let child_plain = sessions_dir.join("child.jsonl");
        let child_text = write_transcript(&child_plain, "child-id", "/old", Some(&main_path.display().to_string()));
        let archived = sessions_dir.join("child.jsonl.zst");
        fs::write(&archived, zstd::stream::encode_all(child_text.as_bytes(), 0).unwrap()).unwrap();
        fs::remove_file(&child_plain).unwrap();

        let db_path = root.path().join("control.db");
        let db = js_string_of(&db_path);
        crate::core::session_control_db::write_session_metadata(
            db.clone(),
            &metadata(&main_path, "main-id", "/old", None, false),
        )
        .unwrap();
        crate::core::session_control_db::write_session_metadata(
            db.clone(),
            &metadata(&child_plain, "child-id", "/old", Some(main_path.clone()), true),
        )
        .unwrap();

        let (dir, _) = stage(
            &source,
            project_root,
            &[session("main-id", &main_path, "/old", &new_cwd)],
            &db,
        )
        .unwrap();
        let staged = fs::read_to_string(dir.path().join("child-id.jsonl")).unwrap();
        assert!(staged.contains(&format!("\"cwd\":\"{}\"", new_cwd.display())));
        assert!(!staged.contains("/old"));
    }

    #[test]
    fn mismatched_header_id_fails_and_cleans_up() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("checkout");
        let main_path = root.path().join("sessions/main.jsonl");
        write_transcript(&main_path, "other-id", "/old", None);
        let db = js_string_of(&root.path().join("control.db"));
        crate::core::session_control_db::write_session_metadata(
            db.clone(),
            &metadata(&main_path, "main-id", "/old", None, false),
        )
        .unwrap();
        let before: HashSet<_> = fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();

        let result = stage(
            &source,
            Path::new("/home/osso/acme"),
            &[session("main-id", &main_path, "/old", Path::new("/new"))],
            &db,
        );
        assert!(result.is_err());
        let after: HashSet<_> = fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(before, after);
    }

    #[test]
    fn separator_in_session_id_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("checkout");
        let main_path = root.path().join("sessions/main.jsonl");
        write_transcript(&main_path, "a/b", "/old", None);
        let db = js_string_of(&root.path().join("control.db"));

        let result = stage(
            &source,
            Path::new("/home/osso/acme"),
            &[session("a/b", &main_path, "/old", Path::new("/new"))],
            &db,
        );
        assert!(result.is_err());
    }

    #[test]
    fn duplicate_session_id_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("checkout");
        let first = root.path().join("sessions/first.jsonl");
        let second = root.path().join("sessions/second.jsonl");
        write_transcript(&first, "dup-id", "/old", None);
        write_transcript(&second, "dup-id", "/old", None);
        let db = js_string_of(&root.path().join("control.db"));

        let result = stage(
            &source,
            Path::new("/home/osso/acme"),
            &[
                session("dup-id", &first, "/old", Path::new("/new")),
                session("dup-id", &second, "/old", Path::new("/new")),
            ],
            &db,
        );
        assert!(result.is_err());
    }
}
