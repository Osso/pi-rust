//! Worker launch and stale socket handling for `coding-agent/src/cli/server-launch.ts`.

use pi_js_compat::js_json::{JsString, encode_node_utf8};

/// Prefixes source-runtime worker arguments; compiled binaries need no runtime entry point.
pub fn worker_launch_prefix(
    is_bun_binary: bool,
    argv: &[JsString],
    exec_argv: &[JsString],
) -> Result<Vec<JsString>, JsString> {
    if is_bun_binary {
        return Ok(Vec::new());
    }
    let entrypoint = argv
        .get(1)
        .ok_or_else(|| JsString::from("Cannot locate Pi CLI entry point"))?;
    Ok(exec_argv
        .iter()
        .cloned()
        .chain(std::iter::once(entrypoint.clone()))
        .collect())
}

/// Removes a crashed server's Unix socket without replacing a live listener or another file.
#[cfg(unix)]
pub async fn remove_stale_socket(path: &std::path::Path) -> Result<(), JsString> {
    use std::os::unix::fs::FileTypeExt;

    let path_text = pi_js_compat::node_fs::decode_node_path(path.as_os_str());
    let encoded_path = encode_node_utf8(&path_text);
    let metadata = match std::fs::metadata(&encoded_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(pi_js_compat::node_fs::node_fs_error(&error, "stat", &path_text)),
    };
    if !metadata.file_type().is_socket() {
        return Err(format!("Refusing to replace non-socket at {}", encode_node_utf8(&path_text)).into());
    }
    if tokio::net::UnixStream::connect(&encoded_path).await.is_ok() {
        return Err(format!("A pi server is already running on {}", encode_node_utf8(&path_text)).into());
    }
    std::fs::remove_file(&encoded_path)
        .map_err(|error| pi_js_compat::node_fs::node_fs_error(&error, "unlink", &path_text))
}
