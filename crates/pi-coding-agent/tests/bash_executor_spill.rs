#![cfg(target_os = "linux")]
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::bash_executor::{BashExecutorOptions, BashResult, execute_bash_with_operations};
use pi_coding_agent::core::tools::bash::{
    BashDataCallback, BashExecOptions, BashExecResult, BashOperationError, BashOperations,
};
use pi_coding_agent::utils::{paths::node_dirname, uncaught};
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue, encode_node_utf8};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

fn describe(text: &JsString) -> JsValue {
    json!({"length":text.len(),"digest":format!("{:x}",Sha256::digest(encode_node_utf8(text).as_bytes()))})
}
fn spill_names(root: &Path) -> HashSet<String> {
    if !root.exists() {
        return HashSet::new();
    }
    std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| valid_name(name))
        .collect()
}
fn valid_name(name: &str) -> bool {
    let Some(body) = name.strip_prefix("pi-bash-").and_then(|body| body.strip_suffix(".log")) else {
        return false;
    };
    body.len() == 16
        && body
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

struct Operations {
    chunks: Vec<Vec<u8>>,
    error: Option<JsString>,
    saved: Arc<Mutex<Option<BashDataCallback>>>,
}
impl BashOperations for Operations {
    fn exec<'a>(
        &'a self,
        _: &'a JsString,
        _: &'a JsString,
        options: BashExecOptions,
    ) -> BoxFuture<'a, Result<BashExecResult, BashOperationError>> {
        Box::pin(async move {
            *self.saved.lock().unwrap() = Some(options.on_data.clone());
            for bytes in &self.chunks {
                (options.on_data)(bytes).map_err(|error| pi_agent_core::agent::ToolError::new(error.message))?;
            }
            if let Some(error) = &self.error {
                return Err(BashOperationError::new(error.clone()));
            }
            Ok(BashExecResult {
                exit_code: Some(0.0),
                detached: None,
            })
        })
    }
}
fn summarize(
    result: Result<BashResult, BashOperationError>,
    chunks: &[JsString],
    before: &HashSet<String>,
    temp_root: &Path,
    discover_unreturned_file: bool,
) -> JsValue {
    let path = result
        .as_ref()
        .ok()
        .and_then(|value| value.full_output_path.as_ref())
        .map(|path| PathBuf::from(encode_node_utf8(path)))
        .or_else(|| {
            if !discover_unreturned_file {
                return None;
            }
            spill_names(temp_root)
                .difference(before)
                .next()
                .map(|name| temp_root.join(name))
        });
    let result = match result {
        Ok(value) => {
            let output = describe(&value.output);
            let mut value = js_json::to_value(&value).unwrap();
            value["output"] = output;
            json!({"ok":true,"value":value})
        }
        Err(error) => json!({"ok":false,"error":error.message}),
    };
    let mut record = json!({"result":result,"chunks":chunks.iter().map(describe).collect::<Vec<_>>()});
    if let Some(path) = path {
        use std::os::unix::fs::PermissionsExt;
        let bytes = std::fs::read(&path).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        record["fullFile"] = json!({"size":bytes.len(),"digest":format!("{:x}",Sha256::digest(&bytes)),"mode":std::fs::metadata(&path).unwrap().permissions().mode()&0o777,"directory":node_dirname(JsString::from(path.to_str().unwrap())),"randomName":valid_name(name)});
        std::fs::remove_file(path).unwrap();
    }
    record
}
#[test]
#[ignore = "isolated reentrant callback/process-hook/stream syscall fixture"]
fn bash_executor_spill_child() {
    let input =
        js_json::parse_lossless(std::fs::read_to_string(std::env::var("PI_BASH_SPILL_CASE_PATH").unwrap()).unwrap())
            .unwrap();
    if let Some(env) = input["env"].as_object() {
        for name in ["TMPDIR", "TMP", "TEMP"] {
            pi_js_compat::process_env::remove(name);
        }
        for (name, value) in env {
            pi_js_compat::process_env::set(&name.to_utf8().unwrap(), &value.as_string().unwrap().to_utf8().unwrap());
        }
    }
    let temp_root = std::env::temp_dir();
    let before = spill_names(&temp_root);
    let chunks = Arc::new(Mutex::new(Vec::new()));
    let captured = chunks.clone();
    uncaught::install_uncaught_handler();
    uncaught::set_process_crash_handler(Some(Arc::new(move |payload| {
        let chunks = captured.lock().unwrap().iter().map(describe).collect::<Vec<_>>();
        let record = match payload.downcast_ref::<pi_js_compat::node_error::NativeNodeError>() {
            Some(native) => {
                json!({"uncaught":native.value(),"constructor":native.constructor_class().name(),"string":native.string_value(),"chunks":chunks})
            }
            None => json!({"nonNative":true,"chunks":chunks}),
        };
        println!("BASH_SPILL:{}", js_json::stringify_lossless(&record));
        std::process::exit(19);
    })));
    let saved = Arc::new(Mutex::new(None::<BashDataCallback>));
    let callback_saved = Arc::downgrade(&saved);
    let callback_chunks = chunks.clone();
    let reenter = input["reenter"] == JsValue::Bool(true);
    let reentered = AtomicBool::new(false);
    let chunk_error = input["chunkError"].as_string().cloned();
    let on_chunk = Arc::new(move |text: &JsString| {
        callback_chunks.lock().unwrap().push(text.clone());
        if reenter && !reentered.swap(true, Ordering::SeqCst) {
            let callback = callback_saved.upgrade().unwrap().lock().unwrap().clone().unwrap();
            callback(b"nested")?;
        }
        if let Some(message) = &chunk_error {
            return Err(pi_js_compat::callback_error::CallbackError::new(message.clone()));
        }
        Ok(())
    });
    let operations = Arc::new(Operations {
        chunks: input["chunks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|chunk| {
                chunk
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|byte| byte.as_u64().unwrap() as u8)
                    .collect()
            })
            .collect(),
        error: input["error"].as_string().cloned(),
        saved,
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime.block_on(execute_bash_with_operations(
        &"spill".into(),
        &"/cwd".into(),
        operations.clone(),
        &BashExecutorOptions {
            on_chunk: Some(on_chunk),
            signal: None,
        },
    ));
    if input["late"] == JsValue::Bool(true) {
        let callback = operations.saved.lock().unwrap().clone().unwrap();
        callback(b"late").unwrap();
    }
    runtime.block_on(async {
        tokio::time::sleep(Duration::from_millis(100)).await;
    });
    let record = summarize(
        result,
        &chunks.lock().unwrap(),
        &before,
        &temp_root,
        input["fault"].as_string().is_none(),
    );
    println!("BASH_SPILL:{}", js_json::stringify_lossless(&record));
}

#[tokio::test]
async fn executor_spill_uses_mutable_tmpdir_priority() {
    const CHILD: &str = "PI_EXECUTOR_TMPDIR_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let after = root.join("after");
        let payload = vec![b'x'; 60_000];
        let operations = Arc::new(Operations {
            chunks: vec![payload.clone()],
            error: None,
            saved: Arc::new(Mutex::new(None)),
        });
        pi_js_compat::process_env::set("TMPDIR", "");
        pi_js_compat::process_env::set("TMP", after.to_str().unwrap());
        let result = execute_bash_with_operations(
            &"spill".into(),
            &"/cwd".into(),
            operations,
            &BashExecutorOptions::default(),
        )
        .await
        .unwrap();
        let path = PathBuf::from(encode_node_utf8(&result.full_output_path.unwrap()));
        assert_eq!(path.parent(), Some(after.as_path()));
        assert_eq!(std::fs::read(path).unwrap(), payload);
        assert!(result.truncated);
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let before = root.path().join("before");
    std::fs::create_dir(&before).unwrap();
    std::fs::create_dir(root.path().join("after")).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "executor_spill_uses_mutable_tmpdir_priority"])
        .env(CHILD, root.path())
        .env("TMPDIR", before)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    assert!(stdout.contains("1 passed"), "{stdout}");
}
