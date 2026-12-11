#![cfg(target_os = "linux")]
use pi_coding_agent::core::tools::bash::{
    BashDataCallback, BashDetachOptions, BashExecOptions, BashOperations, DetachedJobArtifacts,
    create_local_bash_operations,
};
use pi_coding_agent::utils::{shell::kill_tracked_detached_children, uncaught};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString};
use std::{path::Path, sync::Arc};
const MARKER: &str = "__PI_BASH_READ_FAILURE__";
const DURABLE_MARKER: &str = "__PI_BASH_DURABLE_READY__";
// Match the oracle observation deadline: this bounds the child if the probe exits early.
const DETACH_CHILD_LIMIT_SECONDS: u32 = 3;

#[test]
#[ignore = "isolated real process-hook read failure"]
fn bash_uncaught_child() {
    let mode = std::env::var("PI_BASH_UNCAUGHT_MODE").unwrap();
    let is_detach_poll = mode == "detachpoll";
    install_uncaught_reporter(is_detach_poll);
    let cwd = std::env::var("PI_BASH_UNCAUGHT_CWD").unwrap();
    let directory = Path::new(&cwd).join(format!("uncaught-{mode}"));
    let output_path = directory.join("output.log");
    let artifacts = durable_artifacts(&mode, &directory, &output_path);
    let command = uncaught_command(&mode, &output_path);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let controller = AbortController::new();
    if mode == "prepoll" {
        controller.abort(None);
    }
    let on_data: BashDataCallback = if is_detach_poll {
        abort_after_durable_marker(controller.clone(), output_path)
    } else {
        Arc::new(|_| Ok(()))
    };
    let result = runtime.block_on(create_local_bash_operations(None).exec(
        &command,
        &cwd.into(),
        BashExecOptions {
            on_data,
            signal: None,
            timeout: None,
            env: None,
            detach: artifacts.map(|artifacts| BashDetachOptions {
                artifacts: Some(artifacts),
                job_id: None,
                signal: controller.signal(),
                adopt: None,
            }),
        },
    ));
    if is_detach_poll {
        kill_tracked_detached_children();
    }
    let record = match result {
        Ok(value) => json!({"ok":true,"value":{"exitCode":value.exit_code}}),
        Err(error) => json!({"ok":false,"error":error.message}),
    };
    println!("BASH_UNCAUGHT:{}", js_json::stringify_lossless(&record));
}

/// Prints the uncaught payload as a `BASH_UNCAUGHT:` record and exits with status 19.
fn install_uncaught_reporter(is_detach_poll: bool) {
    uncaught::install_uncaught_handler();
    uncaught::set_process_crash_handler(Some(Arc::new(move |payload| {
        if is_detach_poll {
            kill_tracked_detached_children();
        }
        let record = match native_error_of(payload) {
            Some(native) => {
                json!({"uncaught":native.value(),"constructor":native.constructor_class().name(),"string":native.string_value()})
            }
            None => json!({"nonNative":true}),
        };
        println!("BASH_UNCAUGHT:{}", js_json::stringify_lossless(&record));
        std::process::exit(19);
    })));
}

fn native_error_of(payload: &(dyn std::any::Any + Send)) -> Option<pi_js_compat::node_error::NativeNodeError> {
    payload
        .downcast_ref::<pi_js_compat::node_error::NativeNodeError>()
        .cloned()
        .or_else(|| {
            let callback = payload.downcast_ref::<pi_js_compat::callback_error::CallbackError>()?;
            match callback.thrown_value() {
                pi_js_compat::abort::AbortReason::Error(native) => Some(native),
                _ => None,
            }
        })
}

fn durable_artifacts(mode: &str, directory: &Path, output_path: &Path) -> Option<DetachedJobArtifacts> {
    if !matches!(mode, "poll" | "prepoll" | "detachpoll") {
        return None;
    }
    std::fs::create_dir(directory).unwrap();
    Some(DetachedJobArtifacts {
        directory: directory.to_str().unwrap().into(),
        output_path: output_path.to_str().unwrap().into(),
    })
}

fn uncaught_command(mode: &str, output_path: &Path) -> JsString {
    match mode {
        "detachpoll" => format!("printf '%s' '{DURABLE_MARKER}'; exec sleep {DETACH_CHILD_LIMIT_SECONDS}"),
        "poll" => format!("rm '{}'; sleep 1.3", output_path.display()),
        "prepoll" => "sleep 1.3".to_owned(),
        _ => format!("printf {MARKER} {}", if mode == "stderr" { ">&2" } else { "" }),
    }
    .into()
}

/// Removes the durable output file and aborts the job once the durable marker arrives.
fn abort_after_durable_marker(controller: AbortController, output_path: std::path::PathBuf) -> BashDataCallback {
    Arc::new(move |bytes| {
        if bytes == DURABLE_MARKER.as_bytes() {
            std::fs::remove_file(&output_path).expect("remove output after the durable marker");
            controller.abort(None);
        }
        Ok(())
    })
}
