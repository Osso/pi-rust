//! Differential test for `migrations.ts` against fixture agent directories.

use std::fs;

use std::cell::RefCell;

use pi_coding_agent::migrations::{MigrationOutput, run_migrations_with};
use pi_js_compat::js_json::JsString;
use tempfile::TempDir;

#[derive(Default)]
struct RecordingOutput(RefCell<Vec<String>>);

impl MigrationOutput for RecordingOutput {
    fn line(&self, text: &JsString) {
        self.0.borrow_mut().push(text.to_utf8_lossy());
    }
}

#[cfg(unix)]
#[test]
fn blocked_project_commands_rename_warns_with_both_paths_in_node_fs_error() {
    use std::os::unix::fs::PermissionsExt;

    use pi_coding_agent::utils::chalk::Chalk;

    if rustix::process::geteuid().is_root() {
        return;
    }
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project");
    let config_dir = project.join(".pi");
    let commands = config_dir.join("commands");
    let prompts = config_dir.join("prompts");
    fs::create_dir_all(&commands).unwrap();
    fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o555)).unwrap();

    let output = RecordingOutput::default();
    let result = run_migrations_with(
        temp.path(),
        &temp.path().join("bin"),
        &project.to_str().unwrap().into(),
        &output,
    );
    fs::set_permissions(&config_dir, fs::Permissions::from_mode(0o755)).unwrap();
    result.unwrap();

    let warning = format!(
        "Warning: Could not migrate Project commands/ to prompts/: EACCES: permission denied, rename '{}' -> '{}'",
        commands.display(),
        prompts.display()
    );
    assert_eq!(output.0.into_inner(), [Chalk::stdout().yellow(warning).to_utf8_lossy()]);
    assert!(commands.is_dir());
    assert!(!prompts.exists());
}
