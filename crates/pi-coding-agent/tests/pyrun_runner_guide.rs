//! Standalone: the extension reads the runner command from the process environment at registration.
#![cfg(unix)]
use pi_coding_agent::bundled_extensions::pyrun::index::install_pyrun_extension;
use pi_coding_agent::core::extensions::{create_extension_runtime, load_extension_from_factory};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

/// Registers the extension with a runner script and returns the tool's guidelines or the load error.
async fn register_with_runner(dir: &Path, name: &str, script: &str) -> Result<Vec<String>, String> {
    let runner = dir.join(name);
    std::fs::write(&runner, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o755)).unwrap();
    pi_js_compat::process_env::set("PI_PYRUN_RUNNER_COMMAND", runner.to_str().unwrap());
    let extension = load_extension_from_factory(
        Arc::new(|pi| {
            let result = install_pyrun_extension(pi, Default::default());
            Box::pin(async move { result })
        }),
        &"/repo".into(),
        Arc::new(pi_coding_agent::core::event_bus::EventBusController::new()),
        create_extension_runtime(),
        &"<first-party:pyrun>".into(),
    )
    .await
    .map_err(|error| error.to_string())?;
    let extension = extension.read();
    let guidelines = extension.tools["pyrun_eval"].definition.prompt_guidelines.clone();
    Ok(guidelines.unwrap().iter().map(|line| line.to_utf8().unwrap()).collect())
}

#[tokio::test]
async fn the_model_gets_the_language_guide_of_pyrun_rs_only() {
    let dir = tempfile::tempdir().unwrap();
    let print_guide = r#"[ "$1" = --guide ] && printf '# Guide\n\n| a | b |\n'"#;

    let cpython = register_with_runner(dir.path(), "pyrun-jsonl", print_guide)
        .await
        .unwrap();
    assert_eq!(cpython.len(), 19);
    assert!(!cpython.iter().any(|line| line.contains("# Guide")));

    let pyrun_rs = register_with_runner(dir.path(), "pyrun-rs-jsonl", print_guide)
        .await
        .unwrap();
    let (guide, shared) = pyrun_rs.split_last().unwrap();
    assert!(
        guide.ends_with("<pyrun-guide>\n# Guide\n\n| a | b |\n</pyrun-guide>"),
        "{guide}"
    );
    let helper_starts = [
        "Use Pyrun helpers directly",
        "run.<program>",
        "cli.<program>",
        "Use tools.ssh",
        "run.* and cli.*.run()",
        "Do not compose shell strings",
    ];
    let without_helpers: Vec<String> = cpython
        .into_iter()
        .filter(|line| !helper_starts.iter().any(|start| line.starts_with(start)))
        .collect();
    assert_eq!(shared, without_helpers);

    let error = register_with_runner(dir.path(), "pyrun-rs-jsonl", "echo no guide >&2; exit 3")
        .await
        .unwrap_err();
    assert!(error.contains("Cannot read the language guide of"), "{error}");
    assert!(error.contains("exit status: 3: no guide"), "{error}");
}
