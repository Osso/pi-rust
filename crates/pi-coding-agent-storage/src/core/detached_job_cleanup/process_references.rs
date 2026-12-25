use super::*;

const DELETED_PATH_SUFFIX: &str = " (deleted)";
pub fn read_linux_process_references() -> Result<Option<BTreeSet<JsString>>, JsString> {
    if !cfg!(target_os = "linux") || !Path::new("/proc").exists() {
        return Ok(None);
    }
    let mut references = BTreeSet::new();
    let entries = match fs::read_dir("/proc") {
        Ok(entries) => entries,
        Err(error) if is_expected_process_read_error(&error) => return Ok(Some(references)),
        Err(error) => return Err(error.to_string().into()),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if is_expected_process_read_error(&error) => continue,
            Err(error) => return Err(error.to_string().into()),
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        let directory = Path::new("/proc").join(name.as_ref());
        add_link_reference(&mut references, &directory.join("cwd"))?;
        add_link_reference(&mut references, &directory.join("exe"))?;
        add_descriptor_references(&mut references, &directory.join("fd"))?;
    }
    Ok(Some(references))
}

fn add_link_reference(references: &mut BTreeSet<JsString>, path: &Path) -> Result<(), JsString> {
    match fs::read_link(path) {
        Ok(target) => add_absolute_reference(references, &filesystem_path_text(&target)),
        Err(error) if is_expected_process_read_error(&error) => Ok(()),
        Err(error) => Err(error.to_string().into()),
    }
}

fn add_descriptor_references(references: &mut BTreeSet<JsString>, directory: &Path) -> Result<(), JsString> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if is_expected_process_read_error(&error) => return Ok(()),
        Err(error) => return Err(error.to_string().into()),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if is_expected_process_read_error(&error) => continue,
            Err(error) => return Err(error.to_string().into()),
        };
        add_link_reference(references, &entry.path())?;
    }
    Ok(())
}

fn add_absolute_reference(references: &mut BTreeSet<JsString>, value: &JsString) -> Result<(), JsString> {
    let path = value.strip_suffix(DELETED_PATH_SUFFIX).unwrap_or_else(|| value.clone());
    if !path.starts_with("/") {
        return Ok(());
    }
    match fs::canonicalize(encode_node_utf8(&path)) {
        Ok(canonical) => {
            references.insert(filesystem_path_text(&canonical));
            Ok(())
        }
        Err(error) if error.raw_os_error() == Some(36) => Ok(()),
        Err(error) if is_expected_reference_resolution_error(&error) => {
            references.insert(resolve_path(&path)?);
            Ok(())
        }
        Err(error) => Err(error.to_string().into()),
    }
}

pub(super) fn directory_has_live_reference(directory: &JsString, references: &BTreeSet<JsString>) -> bool {
    let prefix = directory.clone() + "/";
    references.contains(directory)
        || references
            .range(&prefix..)
            .next()
            .is_some_and(|reference| reference.starts_with(&prefix))
}

fn is_expected_reference_resolution_error(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(13 | 2 | 20 | 1))
}
fn is_expected_process_read_error(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(13 | 2 | 1 | 3))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_protects_only_the_directory_that_contains_it() {
        let references = ["/jobs/a-1/output.log", "/jobs/b", "/jobs/c.old/x"]
            .map(JsString::from)
            .into_iter()
            .collect();
        for (directory, live) in [
            ("/jobs/a-1", true),
            ("/jobs/a", false),
            ("/jobs/b", true),
            ("/jobs/c", false),
            ("/jobs", true),
        ] {
            assert_eq!(
                directory_has_live_reference(&directory.into(), &references),
                live,
                "{directory}"
            );
        }
    }

    /// aso, 2026-12-25: a VM held 431,967 files open while 15,128 job directories existed, and a
    /// session start compared every pair for two minutes.
    #[test]
    fn many_open_files_and_job_directories_are_not_compared_pairwise() {
        let references = (0..100_000)
            .map(|index| js_format!("/vm/store/file-{}", index))
            .collect();
        let started = std::time::Instant::now();
        for index in 0..15_000 {
            assert!(!directory_has_live_reference(
                &js_format!("/jobs/session/bash_{}", index),
                &references
            ));
        }
        let elapsed = started.elapsed();
        assert!(elapsed.as_secs() < 5, "{elapsed:?}");
    }
}
