use pi_agent_core::agent::{AgentTool, ToolError};
use pi_ai::request::BoxFuture;
use pi_coding_agent::core::tools::{
    edit::{EditOperations, EditTool, EditToolOptions},
    ls::{LsOperations, LsTool, LsToolOptions},
    read::{ReadOperations, ReadRange, ReadTool, ReadToolOptions},
    write::{WriteOperations, WriteTool, WriteToolOptions},
};
use pi_js_compat::js_json::JsString;
use pi_js_compat::js_json::JsValue;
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
        LocalWriteOperations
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
