use pi_agent_core::agent::{AgentTool, ToolError};
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::extensions::types::HandlerError;
use pi_coding_agent::core::tools::{
    edit::{EditOperations, EditTool, EditToolOptions},
    ls::{LsOperations, LsTool, LsToolOptions},
    read::{ReadOperations, ReadRange, ReadTool, ReadToolOptions},
    write::{WriteOperations, WriteTool, WriteToolOptions},
};
use pi_js_compat::abort::AbortController;
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
use pi_js_compat::node_error::{NativeErrorClass, NativeNodeError};
use serde_json::{Value, json};
use std::{io, sync::Arc};

struct Fault(&'static str);
impl Fault {
    fn result<T>(&self, stage: &str, value: T) -> io::Result<T> {
        if self.0 == stage {
            Err(io::Error::other("SSH failed (7): scripted failure\n"))
        } else {
            Ok(value)
        }
    }
}
impl ReadOperations for Fault {
    fn access<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { self.result("access", ()) })
    }
    fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async { self.result(if self.0 == "image" { "image" } else { "readFile" }, b"old".to_vec()) })
    }
    fn detect_image_mime_type<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Option<String>>> {
        Box::pin(async {
            self.result(
                "mime",
                if self.0 == "image" {
                    Some("image/png".into())
                } else {
                    None
                },
            )
        })
    }
    fn stat<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Option<f64>>> {
        Box::pin(async { self.result("stat", Some(100_000.0)) })
    }
    fn read_range(&self) -> Option<ReadRange<'_>> {
        if self.0 != "range" {
            return None;
        }
        Some(Box::new(move |_, _, _| {
            Box::pin(async { self.result("range", Vec::new()) })
        }))
    }
}
impl WriteOperations for Fault {
    fn mkdir<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { self.result("mkdir", ()) })
    }
    fn write_file<'a>(&'a self, _: &'a JsString, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { self.result("writeFile", ()) })
    }
}
impl EditOperations for Fault {
    fn access<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        ReadOperations::access(self, path)
    }
    fn read_file<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        ReadOperations::read_file(self, path)
    }
    fn write_file<'a>(&'a self, path: &'a JsString, content: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        WriteOperations::write_file(self, path, content)
    }
}
impl LsOperations for Fault {
    fn exists<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async { Ok(true) })
    }
    fn is_directory<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<bool>> {
        Box::pin(async { self.result("stat", true) })
    }
    fn readdir<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Vec<JsString>>> {
        Box::pin(async { self.result("readdir", Vec::new()) })
    }
}
async fn error(tool: &dyn AgentTool, params: Value) -> JsString {
    tool.execute("fault".into(), JsValue::from(params), None, Arc::new(|_| Ok(())), None)
        .await
        .err()
        .map(|e: ToolError| e.message)
        .expect("must fail")
}
struct NativeEditFault {
    phase: &'static str,
    error: NativeNodeError,
    abort: Option<AbortController>,
}

impl NativeEditFault {
    fn fail_at<T>(&self, phase: &str, value: T) -> io::Result<T> {
        if self.phase != phase {
            return Ok(value);
        }
        if let Some(controller) = &self.abort {
            controller.abort(Some(pi_js_compat::js_json!("ignored reason").into()));
        }
        Err(io::Error::other(HandlerError::from(self.error.clone())))
    }
}

impl EditOperations for NativeEditFault {
    fn access<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { self.fail_at("access", ()) })
    }
    fn read_file<'a>(&'a self, _: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async { self.fail_at("read", b"before".to_vec()) })
    }
    fn write_file<'a>(&'a self, _: &'a JsString, _: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async { self.fail_at("write", ()) })
    }
}

#[tokio::test]
async fn gap_e_edit_access_error_selection_at_execution_boundary() {
    use NativeErrorClass::{Error, TypeError};
    use pi_js_compat::js_json as js;
    let raw = JsString::from_utf16(vec![0xd800]);
    let cases: [(NativeNodeError, JsString); 12] = [
        (
            NativeNodeError::from_constructor(Error, "offline"),
            "Error: offline".into(),
        ),
        (
            NativeNodeError::from_constructor(TypeError, "typed"),
            "TypeError: typed".into(),
        ),
        (
            NativeNodeError::from_constructor(Error, "raw").with_property("name", js!(raw.clone())),
            raw + ": raw",
        ),
        (
            NativeNodeError::from_constructor(Error, "coded").with_property("code", js!("ENOENT")),
            "Error code: ENOENT".into(),
        ),
        (
            NativeNodeError::from_constructor(TypeError, "coded").with_property("code", js!("ERR_CUSTOM")),
            "Error code: ERR_CUSTOM".into(),
        ),
        (
            NativeNodeError::new("Error", "null code").with_property("code", js!(null)),
            "Error code: null".into(),
        ),
        (
            NativeNodeError::new("Error", "false code").with_property("code", js!(false)),
            "Error code: false".into(),
        ),
        (
            NativeNodeError::new("Error", "object code").with_property("code", js!({})),
            "Error code: [object Object]".into(),
        ),
        (
            NativeNodeError::new("Error", "array code").with_property("code", js!(["x", null])),
            "Error code: x,".into(),
        ),
        (NativeNodeError::new("Error", ""), "Error".into()),
        (NativeNodeError::new("", "empty name"), "empty name".into()),
        (NativeNodeError::new("", ""), "".into()),
    ];
    let root = tempfile::tempdir().unwrap();
    let path = JsString::from("raw-") + JsString::from_utf16(vec![0xdfff]) + ".txt";
    for (native, expected) in cases {
        let expected = JsString::from("Could not edit file: ") + &path + ". " + expected + ".";
        let actual = execute_native_edit_fault(root.path(), &path, "access", native, false).await;
        assert_eq!(actual, expected);
    }
    let bad_code = NativeNodeError::new("Error", "bad code").with_property("code", js!({"toString":1}));
    assert_eq!(
        execute_native_edit_fault(root.path(), &path, "access", bad_code.clone(), false).await,
        "Cannot convert object to primitive value"
    );
    assert_eq!(
        execute_native_edit_fault(root.path(), &path, "access", bad_code, true).await,
        "Operation aborted"
    );
    for (phase, unit) in [("read", 0xd800), ("write", 0xdfff)] {
        let message = JsString::from_utf16(vec![unit]) + " failure";
        let native =
            NativeNodeError::from_constructor(TypeError, message.clone()).with_property("code", js!("ERR_CUSTOM"));
        assert_eq!(
            execute_native_edit_fault(root.path(), &path, phase, native, true).await,
            message
        );
    }
}

async fn execute_native_edit_fault(
    root: &std::path::Path,
    path: &JsString,
    phase: &'static str,
    error: NativeNodeError,
    abort: bool,
) -> JsString {
    let controller = abort.then(AbortController::new);
    let signal = controller.as_ref().map(AbortController::signal);
    let tool = EditTool::with_options(
        root.to_str().unwrap(),
        EditToolOptions {
            operations: Some(Arc::new(NativeEditFault {
                phase,
                error,
                abort: controller,
            })),
        },
    );
    tool.execute(
        "edit-fault".into(),
        pi_js_compat::js_json!({"path":path,"edits":[{"oldText":"before","newText":"after"}]}),
        signal,
        Arc::new(|_| Ok(())),
        None,
    )
    .await
    .unwrap_err()
    .message
}

#[tokio::test]
async fn filesystem_local_operations_format_their_own_node_errors() {
    use pi_coding_agent::core::tools::{
        edit::LocalEditOperations, ls::LocalLsOperations, read::LocalReadOperations, write::LocalWriteOperations,
    };
    let root = tempfile::tempdir().unwrap();
    let missing = root.path().join("missing.txt");
    let path = JsString::from(missing.to_str().unwrap());
    let open_error = format!("ENOENT: no such file or directory, open '{}'", missing.display());
    let stat_error = format!("ENOENT: no such file or directory, stat '{}'", missing.display());
    assert_eq!(
        LocalReadOperations.read_file(&path).await.unwrap_err().to_string(),
        open_error
    );
    assert_eq!(
        LocalEditOperations.read_file(&path).await.unwrap_err().to_string(),
        open_error
    );
    assert_eq!(
        LocalLsOperations.is_directory(&path).await.unwrap_err().to_string(),
        stat_error
    );
    let dir = JsString::from(root.path().to_str().unwrap());
    let write_error = format!(
        "EISDIR: illegal operation on a directory, open '{}'",
        root.path().display()
    );
    assert_eq!(
        LocalWriteOperations::default()
            .write_file(&dir, &"text".into())
            .await
            .unwrap_err()
            .to_string(),
        write_error
    );
    assert_eq!(
        LocalEditOperations
            .write_file(&dir, &"text".into())
            .await
            .unwrap_err()
            .to_string(),
        write_error
    );
}

#[tokio::test]
async fn filesystem_custom_operations_keep_their_error_text() {
    const REMOTE_ERROR: &str = "SSH failed (7): scripted failure\n";
    for (name, stages) in [
        ("read", vec!["access", "mime", "stat", "readFile", "range", "image"]),
        ("write", vec!["mkdir", "writeFile"]),
        ("edit", vec!["readFile", "writeFile"]),
        ("ls", vec!["stat", "readdir"]),
    ] {
        for stage in stages {
            let ops = Arc::new(Fault(stage));
            let tool: Box<dyn AgentTool> = match name {
                "read" => Box::new(ReadTool::with_options(
                    "/fixture",
                    ReadToolOptions {
                        operations: Some(ops),
                        ..Default::default()
                    },
                )),
                "write" => Box::new(WriteTool::with_options(
                    "/fixture",
                    WriteToolOptions { operations: Some(ops) },
                )),
                "edit" => Box::new(EditTool::with_options(
                    "/fixture",
                    EditToolOptions { operations: Some(ops) },
                )),
                _ => Box::new(LsTool::with_options(
                    "/fixture",
                    LsToolOptions { operations: Some(ops) },
                )),
            };
            let params = json!({"path":"file.txt", "content":"new", "edits":[{"oldText":"old","newText":"new"}]});
            let expected = if name == "ls" && stage == "readdir" {
                format!("Cannot read directory: {REMOTE_ERROR}")
            } else {
                REMOTE_ERROR.to_owned()
            };
            assert_eq!(error(tool.as_ref(), params).await, expected, "{name}/{stage}");
        }
    }
}
