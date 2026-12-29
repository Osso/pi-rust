#![cfg(target_os = "linux")]
use pi_agent_core::agent::AgentTool;
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::tools::grep::{GrepOperations, GrepText, GrepTool, GrepToolOptions};
use pi_coding_agent::utils::uncaught;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString};
use std::{io, sync::Arc};
struct Operations;
impl GrepOperations for Operations {
    fn is_directory<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async { Ok(true) })
    }
    fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<GrepText>> {
        Box::pin(async { Ok(GrepText::Text("unused".into())) })
    }
}
#[test]
#[ignore = "isolated actual process-hook/pipe read failure"]
fn grep_pipe_error_child() {
    uncaught::install_uncaught_handler();
    uncaught::set_process_crash_handler(Some(Arc::new(|payload| {
        let record = match payload.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
            Some(native) => {
                json!({"uncaught":native.value(),"constructor":native.constructor_class().name(),"string":native.string_value()})
            }
            None => json!({"nonNative":true}),
        };
        println!("GREP_PIPE_ERROR:{}", js_json::stringify_lossless(&record));
        std::process::exit(19);
    })));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let tool = GrepTool::with_options(
        "/repo",
        GrepToolOptions {
            operations: Some(Arc::new(Operations)),
        },
    );
    let record = match runtime.block_on(tool.execute(
        "grep-protocol".into(),
        json!({"pattern":"x","path":"search"}),
        None,
        Arc::new(|_| Ok(())),
        None,
    )) {
        Ok(value) => json!({"ok":true,"value":js_json::to_value(&value).unwrap()}),
        Err(error) => json!({"ok":false,"error":error.message}),
    };
    println!("GREP_PIPE_ERROR:{}", js_json::stringify_lossless(&record));
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
