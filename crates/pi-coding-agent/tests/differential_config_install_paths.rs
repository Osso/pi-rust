#![cfg(unix)]

use pi_coding_agent::config::{self, InstallContext};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsValue};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn context(request: &JsValue) -> InstallContext {
    InstallContext {
        package_dir: PathBuf::from(request["packageDir"].as_string().unwrap().to_utf8().unwrap()),
        exec_path: "/fixture/npm/node".into(),
        entrypoint: request
            .get("entrypoint")
            .and_then(JsValue::as_string)
            .map(|value| value.to_utf8().unwrap()),
        is_bun_binary: false,
        is_bun_runtime: false,
        platform: "linux".into(),
        home: std::env::temp_dir(),
        path_env: Some("/fixture/no-package-managers".into()),
        env: BTreeMap::new(),
    }
}

fn payload(request: &JsValue) -> JsValue {
    let context = context(request);
    let result = if request["mode"] == json!("instruction") {
        config::get_update_instruction(&context, &"package".into()).map(Some)
    } else {
        let command = [request["tool"].as_string().unwrap().clone()];
        config::get_self_update_command(&context, &"package".into(), Some(&command), None)
            .map(|command| command.map(|command| command.display))
    };
    match result {
        Ok(value) => json!({"value":value}),
        Err(error) => json!({"error":{"name":error.label(),"message":error.message()}}),
    }
}

#[test]
#[ignore = "isolated real cwd mutation"]
fn install_path_child() {
    let request = js_json::parse_lossless(std::env::var("PI_CONFIG_INSTALL_PATH_REQUEST").unwrap()).unwrap();
    let previous = std::env::current_dir().unwrap();
    let cwd = request["cwd"].as_string().unwrap().to_utf8().unwrap();
    pi_js_compat::process_cwd::chdir(&pi_js_compat::node_fs::decode_node_path(std::ffi::OsStr::new(&(&cwd)))).unwrap();
    if request["deleteCwd"] == JsValue::Bool(true) {
        std::fs::remove_dir(&cwd).unwrap();
    }
    let result = payload(&request);
    pi_js_compat::process_cwd::chdir(&pi_js_compat::node_fs::decode_node_path(std::ffi::OsStr::new(
        &(previous),
    )))
    .unwrap();
    println!("RESULT:{}", js_json::stringify_lossless(&result));
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
