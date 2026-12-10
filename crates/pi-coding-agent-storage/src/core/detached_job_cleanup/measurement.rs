use super::*;

pub(super) fn read_directory_byte_size(directory: &JsString, errors: &mut Vec<JsString>) -> Option<i64> {
    let mut bytes = 0_i64;
    let mut pending = vec![PathBuf::from(encode_node_utf8(directory))];
    while let Some(current) = pending.pop() {
        let entries = match fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(error) => {
                let current_path = filesystem_path_text(&current);
                let message = node_fs_error(&error, "scandir", &current_path);
                errors.push(js_format!(
                    "Could not measure detached artifact directory {}: {}",
                    directory,
                    message
                ));
                return None;
            }
        };
        for entry in entries {
            let (path, metadata) = read_artifact_entry_metadata(entry, directory, errors)?;
            if metadata.is_dir() {
                pending.push(path);
            } else {
                bytes += metadata.len() as i64;
            }
        }
    }
    Some(bytes)
}

fn read_artifact_entry_metadata(
    entry: io::Result<fs::DirEntry>,
    directory: &JsString,
    errors: &mut Vec<JsString>,
) -> Option<(PathBuf, fs::Metadata)> {
    let entry = entry
        .map_err(|error| report_artifact_measure_error(directory, errors, &error))
        .ok()?;
    let path = entry.path();
    match fs::symlink_metadata(&path) {
        Ok(metadata) => Some((path, metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            report_artifact_measure_error(directory, errors, &error);
            None
        }
    }
}

fn report_artifact_measure_error(directory: &JsString, errors: &mut Vec<JsString>, error: &io::Error) {
    errors.push(js_format!(
        "Could not measure detached artifact directory {}: {}",
        directory,
        error.to_string()
    ));
}
