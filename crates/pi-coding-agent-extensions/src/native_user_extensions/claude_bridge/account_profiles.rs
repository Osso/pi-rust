//! Named credential migration and canonical account-local Claude configuration.
use pi_js_compat::{
    callback_error::CallbackError,
    js_json::{self, JsString, JsValue},
};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug)]
enum ProfileError {
    File(io::Error),
    Message(&'static str),
    /// The profile's credential file holds no usable login (e.g. cleared by a failed refresh).
    InvalidCredentials(&'static str),
}

/// `prepareAccountProfile` failure; `InvalidCredentials` is `InvalidCredentialsError`.
#[derive(Debug)]
pub enum PrepareProfileError {
    InvalidCredentials(CallbackError),
    Failed(CallbackError),
}
impl From<PrepareProfileError> for CallbackError {
    fn from(error: PrepareProfileError) -> Self {
        match error {
            PrepareProfileError::InvalidCredentials(error) | PrepareProfileError::Failed(error) => error,
        }
    }
}
impl From<io::Error> for ProfileError {
    fn from(error: io::Error) -> Self {
        Self::File(error)
    }
}
type Result<T> = std::result::Result<T, ProfileError>;

pub fn validate_names(names: &[JsString]) -> std::result::Result<(), CallbackError> {
    let mut unique = HashSet::new();
    for name in names {
        let valid = name
            .units()
            .first()
            .is_some_and(|c| *c <= 127 && (*c as u8).is_ascii_alphanumeric())
            && name
                .units()
                .iter()
                .all(|c| *c <= 127 && ((*c as u8).is_ascii_alphanumeric() || *c == 95 || *c == 45));
        if !valid {
            return Err(CallbackError::new(
                "Invalid profile name: use letters, digits, underscores or hyphens",
            ));
        }
        if !unique.insert(name) {
            return Err(CallbackError::new("Duplicate profile name"));
        }
    }
    Ok(())
}

pub fn configured_names(settings: &JsValue) -> std::result::Result<Option<Vec<JsString>>, CallbackError> {
    let Some(names) = settings.get("accountProfiles") else {
        return Ok(None);
    };
    let names = names
        .as_array()
        .ok_or_else(|| CallbackError::new("provider.accountProfiles must be an ordered list of profile names"))?;
    let names = names
        .iter()
        .map(|name| {
            name.as_string()
                .cloned()
                .ok_or_else(|| CallbackError::new("Invalid profile name: use letters, digits, underscores or hyphens"))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    validate_names(&names)?;
    Ok(Some(names))
}

fn inspect(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(stat) => Ok(Some(stat)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}
fn restrict_directory(path: &Path) -> Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(ProfileError::Message(
            "Account profile path must be a directory, not a symlink",
        ));
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
fn require_regular(path: &Path) -> Result<()> {
    if inspect(path)?.is_some_and(|s| !s.is_file()) {
        return Err(ProfileError::Message(
            "Credentials must be a regular file, not a symlink",
        ));
    }
    Ok(())
}
fn read_credentials(path: &Path) -> Result<(Vec<u8>, JsValue)> {
    require_regular(path)?;
    let content = fs::read(path)?;
    // readFileSync(path, "utf8")
    let text = String::from_utf8_lossy(&content);
    let value = js_json::parse_lossless(text.as_ref())
        .map_err(|_| ProfileError::InvalidCredentials("Invalid credentials: expected a nonempty JSON object"))?;
    if !matches!(&value,JsValue::Object(fields) if !fields.is_empty()) {
        return Err(ProfileError::InvalidCredentials(
            "Invalid credentials: expected a nonempty JSON object",
        ));
    }
    let token = value
        .get("claudeAiOauth")
        .and_then(|oauth| oauth.get("accessToken"))
        .and_then(JsValue::as_string);
    if token.is_none_or(|token| token.trim().is_empty()) {
        return Err(ProfileError::InvalidCredentials(
            "Invalid credentials: expected a nonempty OAuth access token",
        ));
    }
    Ok((text.into_owned().into_bytes(), value))
}
fn has_owner(path: &Path) -> Result<bool> {
    let Some(stat) = inspect(path)? else {
        return Ok(false);
    };
    if !stat.is_file() || fs::read(path)? != b"shared-v1\n" {
        return Err(ProfileError::Message("Invalid credential ownership marker"));
    }
    Ok(true)
}
fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    require_regular(path)?;
    let parent = path.parent().ok_or(ProfileError::Message("Invalid credential path"))?;
    let temp = tempfile::Builder::new()
        .prefix(".bridge-credentials-")
        .tempdir_in(parent)?;
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))?;
    let file = temp.path().join("credentials.json");
    use std::io::Write;
    let mut output = fs::OpenOptions::new().write(true).create_new(true).open(&file)?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    output.write_all(content)?;
    fs::rename(file, path)?;
    Ok(())
}
fn profile_dir(home: &Path, name: &str) -> PathBuf {
    home.join(".config/pi-claude-bridge/profiles").join(name)
}

fn freshest(home: &Path, name: &str, dir: &Path) -> Result<PathBuf> {
    let original = home.join(".claude");
    let saved = original.join(format!("{name}.credentials.json"));
    let isolated = dir.join(".credentials.json");
    let (selected, newest) = newest_credentials([&isolated, &saved], saved.clone())?;
    let live = original.join(".credentials.json");
    let Some(stat) = inspect(&live)? else {
        return Ok(selected);
    };
    let time = stat.modified()?;
    let live_is_older = newest.is_some_and(|newest| time < newest);
    if live_is_older {
        return Ok(selected);
    }
    let active = is_active_profile(&original, name)?;
    let live_wins = selected != isolated || newest.is_none_or(|newest| time > newest);
    if active && live_wins {
        return Ok(live);
    }
    Ok(selected)
}

/// The most recently modified existing candidate, else `fallback`, with its modification time.
fn newest_credentials(candidates: [&PathBuf; 2], fallback: PathBuf) -> Result<(PathBuf, Option<SystemTime>)> {
    let mut selected = fallback;
    let mut newest = None;
    for path in candidates {
        require_regular(path)?;
        let Some(stat) = inspect(path)? else {
            continue;
        };
        let time = stat.modified()?;
        if newest.is_none_or(|newest| time > newest) {
            selected = path.clone();
            newest = Some(time);
        }
    }
    Ok((selected, newest))
}

/// Reads the `.active-profile` marker and reports whether it names `name`.
fn is_active_profile(original: &Path, name: &str) -> Result<bool> {
    let marker = original.join(".active-profile");
    if inspect(&marker)?.is_none() {
        return Ok(false);
    }
    // readFileSync(marker, "utf8")
    let active = String::from_utf8_lossy(&fs::read(marker)?).into_owned();
    Ok(active.trim() == name)
}

const CONFIG_CONFLICT: &str = "Account profile config path conflicts with the original config entry";
/// Files the profile may hold as identical copies; they are replaced by links to the original.
const COPIED_CONFIG_FILES: [&str; 2] = ["policy-limits.json", "remote-settings.json"];
/// Directories a profile may keep as its own.
const PROFILE_OWNED_DIRS: [&str; 3] = ["skills", "plugins", "cache"];

fn share_entry(original: &Path, shared: &Path, name: &str) -> Result<()> {
    let Some(stat) = link_or_inspect_shared(original, shared)? else {
        return Ok(());
    };
    let original_stat = inspect(original)?;
    let both_files = stat.is_file() && original_stat.as_ref().is_some_and(fs::Metadata::is_file);
    let both_dirs = stat.is_dir() && original_stat.as_ref().is_some_and(fs::Metadata::is_dir);
    if COPIED_CONFIG_FILES.contains(&name) && both_files && fs::read(original)? == fs::read(shared)? {
        return replace_with_link(original, shared);
    }
    let profile_owned = (PROFILE_OWNED_DIRS.contains(&name) && both_dirs) || (name == ".claude.json" && both_files);
    if profile_owned {
        return Ok(());
    }
    if !stat.is_symlink() || resolve_link_target(shared)? != original {
        return Err(ProfileError::Message(CONFIG_CONFLICT));
    }
    Ok(())
}

/// Links `shared` to `original` when absent (returning `None`), else returns its metadata.
fn link_or_inspect_shared(original: &Path, shared: &Path) -> Result<Option<fs::Metadata>> {
    if let Some(stat) = inspect(shared)? {
        return Ok(Some(stat));
    }
    match symlink(original, shared) {
        Ok(()) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(Some(fs::symlink_metadata(shared)?)),
        Err(error) => Err(error.into()),
    }
}

/// Atomically replaces `shared` with a symlink to `original`.
fn replace_with_link(original: &Path, shared: &Path) -> Result<()> {
    let parent = shared.parent().ok_or(ProfileError::Message("Invalid config path"))?;
    let temp = tempfile::Builder::new().prefix(".bridge-config-").tempdir_in(parent)?;
    let link = temp.path().join("shared");
    symlink(original, &link)?;
    fs::rename(link, shared)?;
    Ok(())
}

/// Reads the link at `shared` and lexically resolves its target against the link's directory.
fn resolve_link_target(shared: &Path) -> Result<PathBuf> {
    let target = fs::read_link(shared)?;
    let resolved = if target.is_absolute() {
        target
    } else {
        shared
            .parent()
            .ok_or(ProfileError::Message("Invalid config path"))?
            .join(target)
    };
    let mut normalized = PathBuf::new();
    for component in resolved.components() {
        if component == std::path::Component::ParentDir {
            normalized.pop();
        } else {
            normalized.push(component);
        }
    }
    Ok(normalized)
}
fn share_config(home: &Path, dir: &Path) -> Result<()> {
    let original = home.join(".claude");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(original.join("projects"))?;
    for entry in fs::read_dir(&original)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| ProfileError::Message("Invalid config entry"))?;
        if [
            ".credentials.json",
            ".active-profile",
            "policy-limits.json.stamp.json",
            "policy-limits.json.signature.json",
            "policy-limits.json.signature-iat.json",
            "remote-settings.json.signature.json",
            "remote-settings.json.signature-iat.json",
        ]
        .contains(&name.as_str())
            || name.ends_with(".credentials.json")
        {
            continue;
        }
        share_entry(&entry.path(), &dir.join(&name), &name)?;
    }
    Ok(())
}
fn migrate(home: &Path, name: &str, dir: &Path) -> Result<()> {
    let owner = dir.join(".credential-owner");
    let owned = has_owner(&owner)?;
    let lock = dir.join(".credential-migration");
    if inspect(&lock)?.is_some() {
        return Err(ProfileError::Message("migration contention"));
    }
    if owned {
        return Ok(());
    }
    match fs::DirBuilder::new().mode(0o700).create(&lock) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return Err(ProfileError::Message("migration contention"));
        }
        Err(e) => return Err(e.into()),
    }
    let result = copy_freshest_credentials(home, name, dir, &owner);
    let cleanup = fs::remove_dir_all(lock).map_err(ProfileError::from);
    result.and(cleanup)
}

/// Copies the freshest credentials into the profile and claims ownership, unless already owned.
fn copy_freshest_credentials(home: &Path, name: &str, dir: &Path, owner: &Path) -> Result<()> {
    if has_owner(owner)? {
        return Ok(());
    }
    let source = freshest(home, name, dir)?;
    let (content, _) = read_credentials(&source)?;
    let source_kind = if source == dir.join(".credentials.json") {
        "isolated"
    } else if source == home.join(".claude").join(format!("{name}.credentials.json")) {
        "named"
    } else {
        "active"
    };
    super::auth_trace::record(
        &super::auth_trace::AuthProfile {
            home: home.into(),
            name: name.into(),
        },
        "prepare",
        Some(source_kind),
    );
    atomic_write(&dir.join(".credentials.json"), &content)?;
    atomic_write(owner, b"shared-v1\n")
}
fn report<T>(operation: &str, name: &str, result: Result<T>) -> std::result::Result<T, CallbackError> {
    result.map_err(|error| match error {
        ProfileError::File(error) => CallbackError::new(format!(
            "Cannot {operation} credentials for profile {name}: {}",
            pi_js_compat::node_fs::node_error_code(&error)
        )),
        ProfileError::Message("migration contention") => {
            CallbackError::new(format!("Credential migration already in progress for profile {name}"))
        }
        ProfileError::Message(message) | ProfileError::InvalidCredentials(message) => CallbackError::new(message),
    })
}
fn validate_home_name(home: &Path, name: &str) -> std::result::Result<(), CallbackError> {
    validate_names(&[name.into()])?;
    if !home.is_absolute() {
        return Err(CallbackError::new(
            "Account profiles require an absolute home directory",
        ));
    }
    Ok(())
}
pub fn prepare_profile(home: &Path, name: &str) -> std::result::Result<PathBuf, PrepareProfileError> {
    validate_home_name(home, name).map_err(PrepareProfileError::Failed)?;
    let dir = profile_dir(home, name);
    let prepared = (|| {
        for path in [
            home.join(".config/pi-claude-bridge"),
            home.join(".config/pi-claude-bridge/profiles"),
            dir.clone(),
        ] {
            restrict_directory(&path)?;
        }
        share_config(home, &dir)?;
        migrate(home, name, &dir)?;
        read_credentials(&dir.join(".credentials.json"))?;
        fs::set_permissions(dir.join(".credentials.json"), fs::Permissions::from_mode(0o600))?;
        super::auth_trace::record(
            &super::auth_trace::AuthProfile {
                home: home.into(),
                name: name.into(),
            },
            "prepared",
            Some("isolated"),
        );
        Ok(dir)
    })();
    match prepared {
        Err(ProfileError::InvalidCredentials(message)) => {
            Err(PrepareProfileError::InvalidCredentials(CallbackError::new(message)))
        }
        prepared => report("read/prepare", name, prepared).map_err(PrepareProfileError::Failed),
    }
}
pub fn read_active_profile(
    home: &Path,
    config_dir: Option<&Path>,
) -> std::result::Result<Option<String>, CallbackError> {
    let dir = config_dir.map_or_else(|| home.join(".claude"), Path::to_path_buf);
    // readFileSync(join(configDir, ".active-profile"), "utf8")
    match fs::read(dir.join(".active-profile")) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).trim().into())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(CallbackError::new("Cannot read Claude active profile marker")),
    }
}
pub fn read_usage_credentials(
    home: &Path,
    profile: Option<&str>,
    config_dir: Option<&Path>,
) -> std::result::Result<JsValue, CallbackError> {
    let read = || -> Result<JsValue> {
        let source = if let Some(name) = profile {
            validate_home_name(home, name).map_err(|_| ProfileError::Message("Invalid profile"))?;
            let dir = profile_dir(home, name);
            if has_owner(&dir.join(".credential-owner"))? {
                dir.join(".credentials.json")
            } else {
                freshest(home, name, &dir)?
            }
        } else {
            config_dir
                .map_or_else(|| home.join(".claude"), Path::to_path_buf)
                .join(".credentials.json")
        };
        Ok(read_credentials(&source)?.1)
    };
    read().map_err(|error| match error {
        ProfileError::File(e) if e.kind() == io::ErrorKind::NotFound => {
            CallbackError::new("Missing Claude credentials for current account")
        }
        _ => CallbackError::new("Invalid or unreadable Claude credentials for current account"),
    })
}

#[cfg(test)]
mod utf8_tests {
    use super::*;
    #[test]
    fn credentials_replace_invalid_utf8_in_values_and_copy_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let bytes = b"{\"claudeAiOauth\":{\"accessToken\":\"kept\"},\"note\":\"before\xe2\x82after\xff\"}";
        fs::write(&path, bytes).unwrap();
        let (stored, parsed) = read_credentials(&path).unwrap();
        assert_eq!(
            stored,
            "{\"claudeAiOauth\":{\"accessToken\":\"kept\"},\"note\":\"before\u{fffd}after\u{fffd}\"}".as_bytes()
        );
        assert_eq!(
            parsed["note"].as_string(),
            Some(&JsString::from("before\u{fffd}after\u{fffd}"))
        );
        assert_eq!(
            parsed["claudeAiOauth"]["accessToken"].as_string(),
            Some(&JsString::from("kept"))
        );
    }
    #[test]
    fn active_profile_replaces_invalid_utf8() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".claude")).unwrap();
        fs::write(
            dir.path().join(".claude/.active-profile"),
            b" before\xe2\x82after\xff \n",
        )
        .unwrap();
        assert_eq!(
            read_active_profile(dir.path(), None).unwrap(),
            Some("before\u{fffd}after\u{fffd}".into())
        );
    }
    #[test]
    fn freshest_ignores_a_nonmatching_invalid_utf8_marker() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join(".claude");
        fs::create_dir(&original).unwrap();
        fs::write(original.join(".credentials.json"), "live").unwrap();
        fs::write(original.join(".active-profile"), b"wrong\xff").unwrap();
        assert_eq!(
            freshest(dir.path(), "work", &dir.path().join("isolated")).unwrap(),
            original.join("work.credentials.json")
        );
    }
}
