use pi_coding_agent::core::detached_bash_runner::write_detached_bash_activation;
use pi_coding_agent::core::session_control_db::DetachedJobOwnershipIdentity;
use pi_js_compat::js_json as json;
use pi_js_compat::js_json::{self, JsString, JsValue};
use std::path::Path;
fn identity() -> DetachedJobOwnershipIdentity {
    js_json::from_value(&js_json::parse_lossless(r#"{"jobId":"job","owner":{"sessionId":"session","agentId":null},"processIdentity":{"pid":123,"startTimeTicks":456},"outputLabel":"Bash output"}"#).unwrap()).unwrap()
}
fn snapshot(path: &Path) -> JsValue {
    if !path.exists() {
        return JsValue::Null;
    }
    if path.is_dir() {
        return json!({"directory":true});
    }
    use std::os::unix::fs::PermissionsExt;
    json!({"bytes":std::fs::read(path).unwrap().iter().map(|byte|format!("{byte:02x}")).collect::<String>(),"mode":std::fs::metadata(path).unwrap().permissions().mode()&0o777})
}

#[test]
#[ignore = "isolated native atomic-writer syscall failures"]
fn atomic_writer_child() {
    let directory = std::env::var("PI_ATOMIC_DIR").unwrap();
    let mode = std::env::var("PI_ATOMIC_MODE").unwrap();
    let path = Path::new(&directory).join("activation.json");
    let temporary = Path::new(&directory).join("activation.json.tmp");
    if mode == "open-directory" {
        std::fs::create_dir(&temporary).unwrap();
    }
    let result = match write_detached_bash_activation(&JsString::from(path.to_str().unwrap()), &identity()) {
        Ok(()) => json!({"ok":true}),
        Err(error) => json!({"ok":false,"error":error.message()}),
    };
    println!(
        "ATOMIC_RESULT:{}",
        js_json::stringify_lossless(&json!({"result":result,"temporary":snapshot(&temporary),"final":snapshot(&path)}))
    );
}
