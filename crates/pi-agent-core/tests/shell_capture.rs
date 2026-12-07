use pi_agent_core::harness::env::{NodeExecutionEnv, NodeExecutionEnvOptions};
use pi_agent_core::harness::types::*;
use pi_agent_core::harness::utils::{ShellCaptureOptions, execute_shell_with_capture};
use pi_ai::request::BoxFuture;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::JsString;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

struct CaptureEnv {
    inner: NodeExecutionEnv,
    request: Value,
    file: Arc<Mutex<JsString>>,
}

impl FileSystem for CaptureEnv {
    fn cwd(&self) -> &JsString {
        FileSystem::cwd(&self.inner)
    }
    fn absolute_path<'a>(
        &'a self,
        path: &'a JsString,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<JsString, OperationFailure<FileError>>> {
        FileSystem::absolute_path(&self.inner, path, abort)
    }
    fn join_path<'a>(
        &'a self,
        parts: &'a [JsString],
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<JsString, FileError>> {
        FileSystem::join_path(&self.inner, parts, abort)
    }
    fn read_text_file<'a>(
        &'a self,
        path: &'a JsString,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<String, OperationFailure<FileError>>> {
        FileSystem::read_text_file(&self.inner, path, abort)
    }
    fn read_text_lines<'a>(
        &'a self,
        path: &'a JsString,
        options: ReadTextLinesOptions,
    ) -> BoxFuture<'a, Result<Vec<String>, OperationFailure<FileError>>> {
        FileSystem::read_text_lines(&self.inner, path, options)
    }
    fn read_binary_file<'a>(
        &'a self,
        path: &'a JsString,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<Vec<u8>, OperationFailure<FileError>>> {
        FileSystem::read_binary_file(&self.inner, path, abort)
    }
    fn write_file<'a>(
        &'a self,
        path: &'a JsString,
        content: FileContent<'a>,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<(), OperationFailure<FileError>>> {
        FileSystem::write_file(&self.inner, path, content, abort)
    }
    fn file_info<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, Result<FileInfo, OperationFailure<FileError>>> {
        FileSystem::file_info(&self.inner, path)
    }
    fn list_dir<'a>(
        &'a self,
        path: &'a JsString,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<Vec<FileInfo>, OperationFailure<FileError>>> {
        FileSystem::list_dir(&self.inner, path, abort)
    }
    fn canonical_path<'a>(
        &'a self,
        path: &'a JsString,
    ) -> BoxFuture<'a, Result<JsString, OperationFailure<FileError>>> {
        FileSystem::canonical_path(&self.inner, path)
    }
    fn exists<'a>(
        &'a self,
        path: &'a JsString,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<bool, OperationFailure<FileError>>> {
        FileSystem::exists(&self.inner, path, abort)
    }
    fn create_dir<'a>(
        &'a self,
        path: &'a JsString,
        options: CreateDirOptions,
    ) -> BoxFuture<'a, Result<(), OperationFailure<FileError>>> {
        FileSystem::create_dir(&self.inner, path, options)
    }
    fn remove<'a>(
        &'a self,
        path: &'a JsString,
        options: RemoveOptions,
    ) -> BoxFuture<'a, Result<(), OperationFailure<FileError>>> {
        FileSystem::remove(&self.inner, path, options)
    }
    fn create_temp_dir<'a>(&'a self, prefix: &'a JsString) -> BoxFuture<'a, Result<JsString, FileError>> {
        FileSystem::create_temp_dir(&self.inner, prefix)
    }
    fn cleanup(&self) -> BoxFuture<'_, ()> {
        FileSystem::cleanup(&self.inner)
    }
    fn create_temp_file<'a>(&'a self, _options: CreateTempFileOptions) -> BoxFuture<'a, Result<JsString, FileError>> {
        Box::pin(async move {
            if self.request["failCreate"] == true {
                Err(FileError::new(
                    FileErrorCode::PermissionDenied,
                    "create denied",
                    None,
                    None,
                ))
            } else {
                Ok("/capture.log".into())
            }
        })
    }
    fn append_file<'a>(
        &'a self,
        _path: &'a JsString,
        content: FileContent<'a>,
        _abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<(), OperationFailure<FileError>>> {
        Box::pin(async move {
            if self.request["failAppend"] == true {
                return Err(FileError::new(FileErrorCode::PermissionDenied, "append denied", None, None).into());
            }
            let FileContent::Text(text) = content else {
                panic!("capture writes text");
            };
            self.file.lock().unwrap().push_str(text);
            Ok(())
        })
    }
}

impl Shell for CaptureEnv {
    fn exec<'a>(
        &'a self,
        _command: &'a JsString,
        options: ShellExecOptions,
    ) -> BoxFuture<'a, Result<ShellExecResult, OperationFailure<ExecutionError>>> {
        Box::pin(async move {
            for chunk in self.request["chunks"].as_array().unwrap() {
                options.on_stdout.as_ref().unwrap()(chunk.as_str().unwrap()).expect("capture catches callback errors");
            }
            if let Some(code) = self.request["execError"].as_str() {
                let code = match code {
                    "aborted" => ExecutionErrorCode::Aborted,
                    "timeout" => ExecutionErrorCode::Timeout,
                    _ => panic!("unknown fixture code"),
                };
                return Err(ExecutionError::new(code, "execution failed", None).into());
            }
            Ok(ShellExecResult {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: 7,
            })
        })
    }
    fn cleanup(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

#[tokio::test]
async fn retains_chunks_needed_for_tail_truncation() {
    let root = tempfile::tempdir().unwrap();
    let file = Arc::new(Mutex::new(JsString::default()));
    let env: Arc<dyn ExecutionEnv> = Arc::new(CaptureEnv {
        inner: NodeExecutionEnv::new(NodeExecutionEnvOptions {
            cwd: root.path().to_str().unwrap().into(),
            shell_path: None,
            shell_env: Default::default(),
        }),
        request: json!({"chunks": ["xx\n".repeat(40_000), "done\n"]}),
        file: Arc::clone(&file),
    });

    let result = execute_shell_with_capture(&env, &"ignored".into(), ShellCaptureOptions::default())
        .await
        .unwrap();
    let output = result.output.to_utf8().unwrap();

    assert!(result.truncated);
    assert!(output.ends_with("xx\nxx\ndone"));
    assert!(output.split('\n').count() > 1_000);
}
