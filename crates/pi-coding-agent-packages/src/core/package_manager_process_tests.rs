//! Actual-source child-process boundaries for the private package-manager methods.

use std::path::Path;

use super::*;
#[path = "../../../pi-coding-agent/tests/support/executable_script.rs"]
mod executable_script;
use crate::test_oracle as oracle;

const PROCESS_SCRIPT: &str = r#"#!/usr/bin/python3
import os,signal,sys,time
mode=sys.argv[1]
if mode=='bom': os.write(1,' \ufeffhello\ufeff \n'.encode())
elif mode=='nel': os.write(1,'\u0085hello\u0085'.encode())
elif mode=='invalid': os.write(1,b'\xff\xc0\xaf\xe0\x80\xa0')
elif mode=='split':
    os.write(1,b'\xf0\x9f')
    time.sleep(0.15)
    os.write(1,b'\x98\x80')
elif mode=='stderr-success': os.write(2,b' stderr-only \n')
elif mode=='stdout-failure':
    os.write(1,b'stdout\r\n')
    sys.exit(7)
elif mode=='stderr-failure':
    os.write(1,b'stdout')
    os.write(2,' stderr\u0085 '.encode())
    sys.exit(7)
elif mode=='signal': os.kill(os.getpid(),signal.SIGTERM)
elif mode=='wait': time.sleep(0.4)
elif mode=='descendant':
    if os.fork()==0:
        time.sleep(0.4)
        os.write(1,b'late')
        os._exit(0)
    os._exit(0)
"#;

fn normalize_result(result: Result<JsString, PackageManagerError>) -> JsValue {
    match result {
        Ok(stdout) => js_json!({"ok":true,"output":{"stdout":stdout}}),
        Err(error) => {
            let name = error
                .native_error()
                .map_or_else(|| JsString::from("Error"), |native| native.name.clone());
            let mut snapshot = js_json!({"name":name,"message":error.message()});
            if let Some(native) = error.native_error() {
                let value = native.value();
                for key in ["code", "errno", "syscall", "path", "spawnargs"] {
                    if let Some(property) = value.get(key) {
                        snapshot.as_object_mut().unwrap().insert(key.into(), property.clone());
                    }
                }
            }
            js_json!({"ok":false,"error":snapshot})
        }
    }
}

#[tokio::test]
async fn capture_and_sync_output_boundaries_match_frozen() {
    let directory = tempfile::tempdir().unwrap();
    let cwd: JsString = directory.path().to_str().unwrap().into();
    let agent = node_join(&cwd, "agent");
    let binary = directory.path().join("process");
    executable_script::write_executable_script(&binary, PROCESS_SCRIPT);
    let command: JsString = binary.to_str().unwrap().into();
    let settings = SettingsManager::in_memory(Settings::new(), Default::default());
    let manager = DefaultPackageManager::new(&cwd, &agent, Arc::new(SettingsManagerStore::new(settings))).unwrap();
    let mut source = oracle::TsOracle::spawn(
        "package-manager-oracle.ts",
        "packages/coding-agent/src/core/package-manager.ts",
    );
    let mut mismatches = Vec::new();
    let cases = [
        ("run_capture", "bom", None),
        ("run_capture", "nel", None),
        ("run_capture", "invalid", None),
        ("run_capture", "split", None),
        ("run_capture", "stderr-success", None),
        ("run_capture", "stdout-failure", None),
        ("run_capture", "stderr-failure", None),
        ("run_capture", "signal", None),
        ("run_capture", "wait", Some(80)),
        ("run_capture", "descendant", Some(80)),
        ("run_capture", "descendant", None),
        ("run_sync", "bom", None),
        ("run_sync", "nel", None),
        ("run_sync", "invalid", None),
        ("run_sync", "split", None),
        ("run_sync", "stderr-success", None),
        ("run_sync", "stdout-failure", None),
        ("run_sync", "stderr-failure", None),
    ];
    for (operation, mode, timeout_ms) in cases {
        let args: Vec<JsString> = vec![mode.into()];
        let mut options = js_json!({"cwd":cwd});
        if let Some(timeout) = timeout_ms {
            options["timeoutMs"] = js_json!(timeout);
        }
        let request = js_json!({"id":mode,"operation":operation,"command":command,"args":args,"options":options,
            "scenario":{"cwd":cwd,"agentDir":agent,"trusted":false}});
        let expected = source.request(&request);
        if mode == "descendant" && timeout_ms.is_some() {
            assert_eq!(
                expected["ok"],
                JsValue::Bool(false),
                "source must keep timeout active through descendant EOF: {expected:?}"
            );
        }
        let native = if operation == "run_sync" {
            manager.run_command_sync(&command, &args)
        } else {
            manager
                .run_command_capture(&command, &args, Some(&cwd), timeout_ms, &[])
                .await
        };
        let actual = normalize_result(native);
        let expected = if expected["ok"] == JsValue::Bool(true) {
            js_json!({"ok":true,"output":expected["output"]})
        } else {
            js_json!({"ok":false,"error":expected["error"]})
        };
        if actual != expected {
            mismatches.push(
                js_json!({"operation":operation,"mode":mode,"timeout":timeout_ms,"actual":actual,"expected":expected}),
            );
        }
    }
    assert!(
        mismatches.is_empty(),
        "{}",
        js_json::stringify_lossless(&js_json!(mismatches))
    );
}

#[derive(Clone)]
struct SpawnCase {
    label: &'static str,
    command: JsString,
    args: Vec<JsString>,
    cwd: JsString,
    env: Vec<(String, JsString)>,
}

fn spawn_validation_cases(command: &JsString, cwd: &JsString) -> Vec<SpawnCase> {
    let base = SpawnCase {
        label: "valid",
        command: command.clone(),
        args: Vec::new(),
        cwd: cwd.clone(),
        env: Vec::new(),
    };
    let long_argument = JsString::from("x".repeat(115)) + JsString::from_utf16(vec![0xd800, 0]) + "tail";
    vec![
        base.clone(),
        SpawnCase {
            label: "empty-file",
            command: "".into(),
            ..base.clone()
        },
        SpawnCase {
            label: "nul-file",
            command: "bad\0file".into(),
            args: vec!["bad\0arg".into()],
            ..base.clone()
        },
        SpawnCase {
            label: "nul-arg",
            args: vec!["bad\0argument".into()],
            ..base.clone()
        },
        SpawnCase {
            label: "long-arg",
            args: vec![long_argument],
            ..base.clone()
        },
        SpawnCase {
            label: "nul-cwd",
            cwd: "bad\0cwd".into(),
            env: vec![("TEST".into(), "bad\0env".into())],
            ..base.clone()
        },
        SpawnCase {
            label: "missing-cwd",
            cwd: node_join(cwd, "missing-cwd"),
            ..base.clone()
        },
        SpawnCase {
            label: "nul-env-value",
            env: vec![("TEST".into(), "bad\0env".into())],
            ..base.clone()
        },
        SpawnCase {
            label: "nul-env-key",
            env: vec![("BAD\0KEY".into(), "value".into())],
            ..base.clone()
        },
        SpawnCase {
            label: "missing-file",
            command: node_join(cwd, "missing-file"),
            args: vec!["argument".into()],
            ..base.clone()
        },
        SpawnCase {
            label: "not-executable",
            command: node_join(cwd, "not-executable"),
            ..base.clone()
        },
        SpawnCase {
            label: "not-directory",
            command: node_join(cwd, "not-executable/child"),
            ..base.clone()
        },
        SpawnCase {
            label: "raw-missing-file",
            command: node_join(cwd, &(JsString::from("missing-") + JsString::from_utf16(vec![0xd800]))),
            ..base.clone()
        },
        SpawnCase {
            label: "raw-existing-file",
            command: node_join(cwd, &(JsString::from("existing-") + JsString::from_utf16(vec![0xd800]))),
            ..base
        },
    ]
}

#[tokio::test]
async fn spawn_validation_and_exec_error_fields_match_frozen() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let cwd: JsString = directory.path().to_str().unwrap().into();
    let agent = node_join(&cwd, "agent");
    let binary = directory.path().join("valid");
    executable_script::write_executable_script(&binary, "#!/usr/bin/python3\n");
    executable_script::write_executable_script(&directory.path().join("existing-�"), "#!/usr/bin/python3\n");
    let not_executable = directory.path().join("not-executable");
    std::fs::write(&not_executable, b"not executable").unwrap();
    std::fs::set_permissions(&not_executable, std::fs::Permissions::from_mode(0o644)).unwrap();
    let settings = SettingsManager::in_memory(Settings::new(), Default::default());
    let manager = DefaultPackageManager::new(&cwd, &agent, Arc::new(SettingsManagerStore::new(settings))).unwrap();
    let mut source = oracle::TsOracle::spawn(
        "package-manager-oracle.ts",
        "packages/coding-agent/src/core/package-manager.ts",
    );
    let mut mismatches = Vec::new();
    for operation in ["run_command", "run_capture", "run_sync"] {
        for case in spawn_validation_cases(&binary.to_str().unwrap().into(), &cwd) {
            let environment = JsValue::Object(
                case.env
                    .iter()
                    .map(|(key, value)| (JsString::from(key.as_str()), JsValue::String(value.clone())))
                    .collect(),
            );
            let request = js_json!({"id":case.label,"operation":operation,"command":case.command,"args":case.args,
                "options":{"cwd":case.cwd,"env":environment},"scenario":{"cwd":cwd,"agentDir":agent,"trusted":false}});
            let expected = source.request(&request);
            let native = match operation {
                "run_command" => manager
                    .run_command(&case.command, &case.args, Some(&case.cwd))
                    .await
                    .map(|()| JsString::default()),
                "run_capture" => {
                    manager
                        .run_command_capture(&case.command, &case.args, Some(&case.cwd), None, &case.env)
                        .await
                }
                "run_sync" => manager.run_command_sync(&case.command, &case.args),
                _ => unreachable!(),
            };
            let actual = normalize_result(native);
            let expected = if expected["ok"] == JsValue::Bool(true) {
                js_json!({"ok":true,"output":expected["output"]})
            } else {
                js_json!({"ok":false,"error":expected["error"]})
            };
            if actual != expected {
                mismatches
                    .push(js_json!({"operation":operation,"case":case.label,"actual":actual,"expected":expected}));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{}",
        js_json::stringify_lossless(&js_json!(mismatches))
    );
}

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

#[test]
fn environment_probe_child() {
    if std::env::var_os("PI_PACKAGE_ENV_CHILD").is_none() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("env-probe");
    let result_path = directory.path().join("result");
    executable_script::write_executable_script(
        &binary,
        r#"#!/usr/bin/python3
import os,json,sys
keys=['PI_PACKAGE_ENV_MARKER','PI_PACKAGE_ENV_NEW','PI_PACKAGE_ENV_EMPTY']
data=json.dumps({k:os.environ.get(k) for k in keys},ensure_ascii=True,separators=(',',':'))
if len(sys.argv)>1: open(sys.argv[1],'w').write(data)
else: os.write(1,data.encode())
"#,
    );
    let manager = process_test_manager(directory.path());
    let cwd = pi_js_compat::node_fs::decode_node_path(directory.path().as_os_str());
    let command = pi_js_compat::node_fs::decode_node_path(binary.as_os_str());
    let result_file = pi_js_compat::node_fs::decode_node_path(result_path.as_os_str());
    let mut source = oracle::TsOracle::spawn(
        "package-manager-oracle.ts",
        "packages/coding-agent/src/core/package-manager.ts",
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let environments = [
        js_json!({"PI_PACKAGE_ENV_MARKER":"overlay","PI_PACKAGE_ENV_NEW":"new","PI_PACKAGE_ENV_EMPTY":""}),
        js_json!({}),
    ];
    let mut mismatches = Vec::new();
    for environment in environments {
        for (name, _) in pi_js_compat::process_env::vars() {
            pi_js_compat::process_env::remove(&name);
        }
        for (name, value) in environment.as_object().unwrap() {
            pi_js_compat::process_env::set(&name.to_utf8().unwrap(), &value.as_string().unwrap().to_utf8().unwrap());
        }
        for operation in ["run_command", "run_capture", "run_sync"] {
            let args = if operation == "run_command" {
                vec![result_file.clone()]
            } else {
                Vec::new()
            };
            let overrides = if operation == "run_capture" {
                vec![(
                    "PI_PACKAGE_ENV_NEW".to_owned(),
                    JsString::from_utf16(vec![0xd800, 0x78]),
                )]
            } else {
                Vec::new()
            };
            let options_env = JsValue::Object(
                overrides
                    .iter()
                    .map(|(key, value)| (key.as_str().into(), JsValue::String(value.clone())))
                    .collect(),
            );
            let request = js_json!({"id":operation,"operation":operation,"command":command,"args":args,
                "options":{"env":options_env},"processEnv":environment,
                "scenario":{"cwd":cwd,"agentDir":node_join(&cwd,"agent")}});
            let mut expected = source.request(&request);
            if operation == "run_command" {
                expected["output"]["stdout"] = JsValue::String(read_text_file(&result_file).unwrap());
            }
            let result = match operation {
                "run_command" => runtime
                    .block_on(manager.run_command(&command, &args, None))
                    .map(|()| read_text_file(&result_file).unwrap()),
                "run_capture" => runtime.block_on(manager.run_command_capture(&command, &args, None, None, &overrides)),
                _ => manager.run_command_sync(&command, &args),
            };
            let actual = normalize_result(result);
            let expected = js_json!({"ok":expected["ok"],"output":expected["output"]});
            if actual != expected {
                mismatches
                    .push(js_json!({"operation":operation,"env":environment,"actual":actual,"expected":expected}));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{}",
        js_json::stringify_lossless(&js_json!(mismatches))
    );
}

#[test]
fn environment_forwarding_and_linux_empty_restore_match_frozen() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "core::package_manager::process_tests::environment_probe_child",
            "--nocapture",
        ])
        .env("PI_PACKAGE_ENV_CHILD", "1")
        .env("PI_PACKAGE_ENV_MARKER", "initial")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn inherited_stdio_probe_child() {
    let Some(payload) = std::env::var_os("PI_PACKAGE_NATIVE_STDIO_PROBE") else {
        return;
    };
    let request = js_json::parse_lossless(payload.into_string().unwrap()).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let manager = process_test_manager(directory.path());
    if request["takeOverStdout"] == JsValue::Bool(true) {
        crate::core::output_guard::take_over_stdout();
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let args: Vec<JsString> = request["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_string().unwrap().clone())
        .collect();
    runtime
        .block_on(manager.run_command(request["command"].as_string().unwrap(), &args, None))
        .unwrap();
}

#[test]
fn inherited_stdio_matches_frozen() {
    use std::io::Write;
    use std::process::Stdio;
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("stdio-probe");
    executable_script::write_executable_script(
        &binary,
        r#"#!/usr/bin/python3
import os
value=os.read(0,1024)
os.write(1,b'out<'+value+b'>')
os.write(2,b'err')
"#,
    );
    let cwd = pi_js_compat::node_fs::decode_node_path(directory.path().as_os_str());
    let mut mismatches = Vec::new();
    for takeover in [false, true] {
        let request = js_json!({"id":0,"operation":"run_command","command":pi_js_compat::node_fs::decode_node_path(binary.as_os_str()),
            "args":[],"takeOverStdout":takeover,"scenario":{"cwd":cwd,"agentDir":node_join(&cwd,"agent")}});
        let payload = js_json::stringify_lossless(&request);
        let source_lock = oracle::read_source_lock();
        oracle::verify_source_head(&source_lock);
        let mut source = oracle::spawn_oracle_process(
            &source_lock,
            "package-manager-oracle.ts",
            "packages/coding-agent/src/core/package-manager.ts",
            &[("PI_PACKAGE_STDIO_PROBE", payload.clone().into())],
            Stdio::piped(),
        );
        source.stdin.take().unwrap().write_all(b"input").unwrap();
        let expected = source.wait_with_output().unwrap();
        assert!(expected.status.success(), "source stderr: {:?}", expected.stderr);
        let mut native = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "core::package_manager::process_tests::inherited_stdio_probe_child",
                "--nocapture",
            ])
            .env("PI_PACKAGE_NATIVE_STDIO_PROBE", payload)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        native.stdin.take().unwrap().write_all(b"input").unwrap();
        let actual = native.wait_with_output().unwrap();
        assert!(actual.status.success(), "native stderr: {:?}", actual.stderr);
        let expected_stdout = if takeover {
            b"".as_slice()
        } else {
            b"out<input>".as_slice()
        };
        let expected_stderr = if takeover {
            b"out<>err".as_slice()
        } else {
            b"err".as_slice()
        };
        assert_eq!(expected.stdout, expected_stdout, "frozen stdout, takeover={takeover}");
        assert_eq!(expected.stderr, expected_stderr, "frozen stderr, takeover={takeover}");
        // The Rust unit-test runner owns its own stdout header/trailer, unlike tsx.
        let native_stdout = String::from_utf8(actual.stdout).unwrap();
        let child_stdout = native_stdout
            .split_once("out<")
            .map(|(_, rest)| format!("out<{}>", rest.split_once('>').unwrap().0))
            .unwrap_or_default();
        if child_stdout.as_bytes() != expected_stdout || actual.stderr != expected_stderr {
            mismatches.push((takeover, child_stdout, actual.stderr));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:?}");
}

#[test]
fn takeover_outputs_share_inherited_stderr_offset() {
    use std::io::Write;
    use std::process::Stdio;
    let directory = tempfile::tempdir().unwrap();
    let binary = directory.path().join("fd-offset");
    executable_script::write_executable_script(
        &binary,
        "#!/usr/bin/python3\nimport os\nos.write(1,b'OUT')\nos.write(2,b'ERR')\n",
    );
    let cwd = pi_js_compat::node_fs::decode_node_path(directory.path().as_os_str());
    let request = js_json!({"id":0,"operation":"run_command","command":pi_js_compat::node_fs::decode_node_path(binary.as_os_str()),
        "args":[],"takeOverStdout":true,"scenario":{"cwd":cwd,"agentDir":node_join(&cwd,"agent")}});
    let payload = js_json::stringify_lossless(&request);
    let source_path = directory.path().join("source-stderr");
    let native_path = directory.path().join("native-stderr");
    let mut source_file = std::fs::File::create(&source_path).unwrap();
    let mut native_file = std::fs::File::create(&native_path).unwrap();
    source_file.write_all(b"prefix:").unwrap();
    native_file.write_all(b"prefix:").unwrap();
    let source_lock = oracle::read_source_lock();
    oracle::verify_source_head(&source_lock);
    let source = oracle::spawn_oracle_process(
        &source_lock,
        "package-manager-oracle.ts",
        "packages/coding-agent/src/core/package-manager.ts",
        &[("PI_PACKAGE_STDIO_PROBE", payload.clone().into())],
        Stdio::from(source_file),
    );
    let expected = source.wait_with_output().unwrap();
    assert!(expected.status.success());
    assert!(expected.stdout.is_empty());
    let actual = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "core::package_manager::process_tests::inherited_stdio_probe_child",
            "--nocapture",
        ])
        .env("PI_PACKAGE_NATIVE_STDIO_PROBE", payload)
        .stdin(Stdio::null())
        .stderr(Stdio::from(native_file))
        .output()
        .unwrap();
    assert!(actual.status.success());
    let expected = std::fs::read(source_path).unwrap();
    assert_eq!(expected, b"prefix:OUTERR");
    assert_eq!(std::fs::read(native_path).unwrap(), expected);
}

fn process_markers(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

async fn wait_for_process_marker(path: &Path) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn concurrent_rejection_returns_before_survivors_and_stops_only_failed_worker() {
    let directory = tempfile::tempdir().unwrap();
    let events = directory.path().join("events");
    std::fs::create_dir(&events).unwrap();
    let binary = directory.path().join("worker");
    executable_script::write_executable_script(
        &binary,
        r#"#!/usr/bin/python3
import os,sys,time
root,index=sys.argv[1:]
def mark(name): open(os.path.join(root,name),'w').close()
def wait(name):
    deadline=time.monotonic()+10
    while not os.path.exists(os.path.join(root,name)):
        if time.monotonic()>deadline: sys.exit(99)
        time.sleep(0.01)
mark('start-'+index)
if index=='0':
    wait('start-1')
    sys.exit(7)
if index=='1': wait('release')
mark('done-'+index)
"#,
    );
    let cwd = pi_js_compat::node_fs::decode_node_path(directory.path().as_os_str());
    let command = pi_js_compat::node_fs::decode_node_path(binary.as_os_str());
    let events_path = pi_js_compat::node_fs::decode_node_path(events.as_os_str());
    let task_args: Vec<Vec<JsString>> = (0..4)
        .map(|index| vec![events_path.clone(), index.to_string().into()])
        .collect();
    let mut source = oracle::TsOracle::spawn(
        "package-manager-oracle.ts",
        "packages/coding-agent/src/core/package-manager.ts",
    );
    let request = js_json!({"id":0,"operation":"run_concurrency","command":command,"taskArgs":task_args,"concurrency":2,
        "scenario":{"cwd":cwd,"agentDir":node_join(&cwd,"agent")}});
    // Frozen :1608–1629 rejects Promise.all without cancelling the other worker.
    let expected = source.request(&request);
    assert_eq!(expected["ok"], JsValue::Bool(false));
    let expected_initial = process_markers(&events);
    assert_eq!(expected_initial, ["start-0", "start-1"]);
    std::fs::write(events.join("release"), b"").unwrap();
    wait_for_process_marker(&events.join("done-3")).await;
    let expected_final = process_markers(&events);
    for path in std::fs::read_dir(&events).unwrap() {
        std::fs::remove_file(path.unwrap().path()).unwrap();
    }
    let manager = Arc::new(process_test_manager(directory.path()));
    let tasks = task_args
        .into_iter()
        .map(|args| {
            let manager = manager.clone();
            let command = command.clone();
            move || async move { manager.run_command_capture(&command, &args, None, None, &[]).await }
        })
        .collect();
    let operation = run_with_concurrency(tasks, 2);
    tokio::pin!(operation);
    let early = tokio::time::timeout(Duration::from_secs(2), &mut operation).await;
    let actual_initial = process_markers(&events);
    let returned_before_release = early.is_ok();
    std::fs::write(events.join("release"), b"").unwrap();
    let actual = match early {
        Ok(result) => result,
        Err(_) => operation.await,
    };
    let actual = normalize_result(actual.map(|values| JsString::join(values, "|")));
    let expected = js_json!({"ok":false,"error":expected["error"]});
    wait_for_process_marker(&events.join("done-3")).await;
    let actual_final = process_markers(&events);
    assert_eq!(actual, expected, "exact first rejection");
    assert_eq!(
        actual_final, expected_final,
        "surviving worker must continue after rejection"
    );
    assert!(
        returned_before_release,
        "native waited for survivor instead of rejecting"
    );
    assert_eq!(
        actual_initial, expected_initial,
        "failed worker must not accept another queued task"
    );
}
