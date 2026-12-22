//! Private socket paths: `mkdirSync(..., {mode: 0o700, recursive: true})`,
//! `chmodSync(socket, 0o600)`, and exit-time socket removal.

use std::path::Path;

#[cfg(windows)]
pub fn create_private_directory(path: &Path) -> Result<(), String> {
    // State directories inherit the user's profile ACL on Windows.
    std::fs::create_dir_all(path).map_err(|error| error.to_string())
}

#[cfg(unix)]
pub fn create_private_directory(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let mut current = std::path::PathBuf::new();
    for component in path.components() {
        current.push(component);
        if current.is_dir() {
            continue;
        }
        match std::fs::create_dir(&current) {
            Ok(()) => std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o700))
                .map_err(|error| error.to_string())?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

#[cfg(unix)]
pub fn set_private_socket_mode(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|error| error.to_string())
}

pub fn remove_socket_file_if_present(path: &Path) {
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
}

/// Creates or empties a file that only the owner can read. Windows files inherit the directory ACL.
pub fn create_private_file(path: impl AsRef<Path>) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}
