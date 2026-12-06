//! Actual-source child-process boundaries for the private package-manager methods.

use std::path::Path;

use super::*;
#[path = "../../../../pi-coding-agent/tests/support/executable_script.rs"]
mod executable_script;

fn process_test_manager(directory: &Path) -> DefaultPackageManager {
    process_test_manager_with_settings(directory, Settings::new())
}

fn process_test_manager_with_settings(directory: &Path, settings: Settings) -> DefaultPackageManager {
    let cwd = pi_js_compat::node_fs::decode_node_path(directory.as_os_str());
    let settings = SettingsManager::in_memory(settings, Default::default());
    DefaultPackageManager::new(
        &cwd,
        &node_join(&cwd, "agent"),
        Arc::new(SettingsManagerStore::new(settings)),
    )
    .unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn readonly_npm_directory_reports_node_fs_error() {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let manager = process_test_manager(directory.path());
    let npm_dir = directory.path().join("agent/npm");
    fs::create_dir_all(&npm_dir).unwrap();
    fs::set_permissions(&npm_dir, Permissions::from_mode(0o555)).unwrap();

    let result = manager.install_and_persist(&"npm:example-package".into(), false).await;
    fs::set_permissions(&npm_dir, Permissions::from_mode(0o755)).unwrap();

    let ignore_path = npm_dir.join(".gitignore");
    let expected = JsString::from(format!("EACCES: permission denied, open '{}'", ignore_path.display()));
    assert_eq!(result.unwrap_err().message(), &expected);
    assert!(!ignore_path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn readonly_npm_directory_reports_the_manifest_open_error() {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    let directory = tempfile::tempdir().unwrap();
    let mut settings = Settings::new();
    settings.insert("npmCommand".into(), js_json!([directory.path().join("must-not-spawn")]));
    let manager = process_test_manager_with_settings(directory.path(), settings);
    let npm_dir = directory.path().join("agent/npm");
    fs::create_dir_all(&npm_dir).unwrap();
    fs::write(npm_dir.join(".gitignore"), "*\n!.gitignore\n").unwrap();
    let manifest = npm_dir.join("package.json");
    fs::set_permissions(&npm_dir, Permissions::from_mode(0o555)).unwrap();

    let result = manager.install_and_persist(&"npm:demo".into(), false).await;
    fs::set_permissions(&npm_dir, Permissions::from_mode(0o755)).unwrap();

    let error = result.expect_err("cannot write package.json in a read-only npm directory");
    let path = pi_js_compat::node_fs::decode_node_path(manifest.as_os_str());
    assert_eq!(
        error.message(),
        &js_format!("EACCES: permission denied, open '{}'", path)
    );
    let node_error = error.native_error().expect("Node filesystem error").value();
    assert_eq!(node_error["code"], js_json!("EACCES"));
    assert_eq!(node_error["syscall"], js_json!("open"));
    assert_eq!(node_error["path"], js_json!(path));
    assert!(!manifest.exists());
}

#[test]
fn npm_view_invalid_json_keeps_the_frozen_error_prefix() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("fake-npm");
    executable_script::write_executable_script(&binary, "#!/bin/sh\nprintf '{bad-json'\n");
    let mut values = Settings::new();
    values.insert(
        "npmCommand".into(),
        js_json!([pi_js_compat::node_fs::decode_node_path(binary.as_os_str())]),
    );
    let settings = SettingsManager::in_memory(values, Default::default());
    let cwd = pi_js_compat::node_fs::decode_node_path(directory.path().as_os_str());
    let manager = DefaultPackageManager::new(
        &cwd,
        &node_join(&cwd, "agent"),
        Arc::new(SettingsManagerStore::new(settings)),
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let error = runtime
        .block_on(manager.get_latest_npm_version(&"pi-pkg".into(), None))
        .unwrap_err();
    assert_eq!(
        error.message(),
        "Invalid JSON response from npm view: Expected property name or '}' in JSON at position 1 (line 1 column 2)"
    );
}

#[test]
fn pnpm_global_lookup_ignores_non_array_json() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("pnpm");
    executable_script::write_executable_script(&binary, "#!/bin/sh\nprintf '{\"dependencies\":{}}'\n");
    let mut values = Settings::new();
    values.insert(
        "npmCommand".into(),
        js_json!([pi_js_compat::node_fs::decode_node_path(binary.as_os_str())]),
    );
    let settings = SettingsManager::in_memory(values, Default::default());
    let cwd = pi_js_compat::node_fs::decode_node_path(directory.path().as_os_str());
    let manager = DefaultPackageManager::new(
        &cwd,
        &node_join(&cwd, "agent"),
        Arc::new(SettingsManagerStore::new(settings)),
    )
    .unwrap();
    assert!(
        manager
            .get_pnpm_global_package_path(&"pi-pkg".into())
            .unwrap()
            .is_none()
    );
}

#[test]
fn failed_pnpm_global_list_does_not_use_the_global_root() {
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("pnpm");
    let global_root = directory.path().join("global/node_modules");
    let calls = directory.path().join("pnpm.log");
    std::fs::create_dir_all(global_root.join("demo")).unwrap();
    executable_script::write_executable_script(
        &binary,
        r#"#!/bin/sh
root=$1
log=$2
shift 2
printf '%s\n' "$*" >> "$log"
case "$*" in
    'list -g --depth 0 --json') exit 1;;
    'root -g') printf '%s\n' "$root";;
    *) exit 2;;
esac
"#,
    );
    let mut settings = Settings::new();
    settings.insert("packages".into(), js_json!(["npm:demo"]));
    settings.insert("npmCommand".into(), js_json!([binary, global_root, calls]));
    let manager = process_test_manager_with_settings(directory.path(), settings);

    let configured = manager.list_configured_packages().unwrap();
    assert_eq!(configured.len(), 1);
    assert_eq!(configured[0].source, "npm:demo");
    assert_eq!(configured[0].installed_path, None);
    assert_eq!(std::fs::read_to_string(calls).unwrap(), "list -g --depth 0 --json\n");
}

#[cfg(unix)]
#[test]
fn temporary_extension_folders_use_private_creation_modes() {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    const CHILD: &str = "PI_PACKAGE_TEMP_MODES_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "core::package_manager::process_tests::temporary_extension_folders_use_private_creation_modes",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed; 0 failed"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let directory = tempfile::tempdir().unwrap();
    let agent_dir = pi_js_compat::node_fs::decode_node_path(directory.path().as_os_str());
    let parent = directory.path().join("tmp");
    let extensions = parent.join("extensions");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

    get_extension_temp_folder(&agent_dir).unwrap();
    assert_eq!(mode(&parent), 0o700, "new parent directory");
    assert_eq!(mode(&extensions), 0o700, "new extensions directory");

    fs::set_permissions(&parent, Permissions::from_mode(0o750)).unwrap();
    fs::set_permissions(&extensions, Permissions::from_mode(0o755)).unwrap();
    get_extension_temp_folder(&agent_dir).unwrap();
    assert_eq!(mode(&parent), 0o750, "existing parent directory");
    assert_eq!(mode(&extensions), 0o700, "existing extensions directory");
}

#[test]
fn temporary_git_checkouts_are_keyed_by_pinned_ref() {
    let directory = tempfile::tempdir().unwrap();
    let manager = process_test_manager(directory.path());
    let old_source = "git:github.com/example/repo@aaaaaaa";
    let new_source = "git:github.com/example/repo@bbbbbbb";
    let ParsedSource::Git(old) = manager.parse_source(&old_source.into()) else {
        panic!("old source must be git");
    };
    let ParsedSource::Git(new) = manager.parse_source(&new_source.into()) else {
        panic!("new source must be git");
    };
    let old_path = manager.get_git_install_path(&old, SourceScope::Temporary).unwrap();
    let new_path = manager.get_git_install_path(&new, SourceScope::Temporary).unwrap();
    assert_ne!(old_path, new_path);
    std::fs::create_dir_all(encode_node_utf8(&node_join(&old_path, "extensions"))).unwrap();
    std::fs::create_dir_all(encode_node_utf8(&node_join(&new_path, "extensions"))).unwrap();
    std::fs::write(encode_node_utf8(&node_join(&old_path, "extensions/old.ts")), "old").unwrap();
    std::fs::write(encode_node_utf8(&node_join(&new_path, "extensions/new.ts")), "new").unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let resolved = runtime
        .block_on(manager.resolve_extension_sources(&[new_source.into()], true, true))
        .unwrap();
    assert!(
        resolved
            .extensions
            .iter()
            .any(|resource| resource.path.ends_with("extensions/new.ts") && resource.enabled)
    );
    assert!(
        !resolved
            .extensions
            .iter()
            .any(|resource| resource.path.ends_with("extensions/old.ts"))
    );
}
