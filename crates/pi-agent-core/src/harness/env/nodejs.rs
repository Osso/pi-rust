//! Port of `packages/agent-core/src/harness/env/nodejs.ts`.
//!
//! Windows platform discovery/taskkill are approved gaps; unguarded shell-path behavior is retained on POSIX.

mod read_lines;
use fs_ops::{
    abort_result, aborted_io_error, create_parent_dir, create_temp_dir, file_error, file_info_from_metadata,
    io_abort_result, join_paths, read_file_error, read_sorted_directory, remove_path, resolve_path,
};
use process::{
    abort_stream_task, build_env, exec_outcome_to_result, resolve_exec_cwd, resolve_timeout_ms, start_stream_tasks,
    validate_spawn_arguments, wait_for_exit,
};
use shell_config::{ShellConfig, get_shell_config, kill_process_tree};

mod fs_ops;
mod process;
mod shell_config;

use crate::harness::types::{NodeRejection, OperationFailure};
use pi_js_compat::node_error::NativeNodeError;

use indexmap::IndexMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pi_ai::request::BoxFuture;
use pi_js_compat::abort::{AbortReason, AbortSignal};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, JsValue, encode_node_utf8};
use pi_js_compat::number::js_number_to_string;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::harness::types::{
    CreateDirOptions, CreateTempFileOptions, ExecutionError, ExecutionErrorCode, FileContent, FileError, FileErrorCode,
    FileInfo, FileKind, FileSystem, ReadTextLinesOptions, RemoveOptions, Shell, ShellExecOptions, ShellExecResult,
    ShellOutputHandler,
};

const MAX_TIMEOUT_MS: f64 = 2_147_483_647.0;
const MAX_TIMEOUT_SECONDS: f64 = MAX_TIMEOUT_MS / 1000.0;
static TEMP_NAME_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Options accepted by [`NodeExecutionEnv::new`].
#[derive(Debug, Clone, Default)]
pub struct NodeExecutionEnvOptions {
    pub cwd: JsString,
    pub shell_path: Option<JsString>,
    pub shell_env: IndexMap<String, Option<JsString>>,
}

/// Filesystem and process execution environment backed by the host OS.
#[derive(Debug)]
pub struct NodeExecutionEnv {
    cwd: JsString,
    shell_path: Option<JsString>,
    shell_env: IndexMap<String, Option<JsString>>,
}

impl NodeExecutionEnv {
    pub fn new(options: NodeExecutionEnvOptions) -> Self {
        Self {
            cwd: options.cwd,
            shell_path: options.shell_path,
            shell_env: options.shell_env,
        }
    }

    /// The local environment owns no cleanup resources.
    pub fn cleanup(&self) {}
}

impl FileSystem for NodeExecutionEnv {
    fn cwd(&self) -> &JsString {
        &self.cwd
    }

    fn absolute_path<'a>(
        &'a self,
        path: &'a JsString,
        _abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<JsString, OperationFailure<FileError>>> {
        Box::pin(async move { resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected) })
    }

    fn join_path<'a>(
        &'a self,
        parts: &'a [JsString],
        _abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<JsString, FileError>> {
        Box::pin(async move { Ok(join_paths(parts)) })
    }

    fn read_text_file<'a>(
        &'a self,
        path: &'a JsString,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<String, OperationFailure<FileError>>> {
        Box::pin(async move {
            let bytes = self.read_binary_file(path, abort).await?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        })
    }

    fn read_text_lines<'a>(
        &'a self,
        path: &'a JsString,
        options: ReadTextLinesOptions,
    ) -> BoxFuture<'a, Result<Vec<String>, OperationFailure<FileError>>> {
        Box::pin(async move {
            let resolved = resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected)?;
            async move {
                if let Some(error) = abort_result(options.abort.as_ref(), &resolved) {
                    return Err(error);
                }
                if options.max_lines.is_some_and(|limit| limit <= 0.0) {
                    return Ok(Vec::new());
                }
                read_lines::read_text_lines(&resolved, options).await
            }
            .await
            .map_err(OperationFailure::Returned)
        })
    }

    fn read_binary_file<'a>(
        &'a self,
        path: &'a JsString,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<Vec<u8>, OperationFailure<FileError>>> {
        Box::pin(async move {
            let resolved = resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected)?;
            async move {
                if let Some(error) = abort_result(abort, &resolved) {
                    return Err(error);
                }
                let bytes = tokio::fs::read(&encode_node_utf8(&resolved))
                    .await
                    .map_err(|error| read_file_error(&error, &resolved))?;
                io_abort_result(abort, &resolved)?;
                Ok(bytes)
            }
            .await
            .map_err(OperationFailure::Returned)
        })
    }

    fn write_file<'a>(
        &'a self,
        path: &'a JsString,
        content: FileContent<'a>,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<(), OperationFailure<FileError>>> {
        Box::pin(async move {
            let resolved = resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected)?;
            async move {
                if let Some(error) = abort_result(abort, &resolved) {
                    return Err(error);
                }
                create_parent_dir(&resolved).await?;
                if let Some(error) = abort_result(abort, &resolved) {
                    return Err(error);
                }
                tokio::fs::write(&encode_node_utf8(&resolved), content.as_bytes())
                    .await
                    .map_err(|error| file_error(&error, "open", &resolved))?;
                io_abort_result(abort, &resolved)
            }
            .await
            .map_err(OperationFailure::Returned)
        })
    }

    fn append_file<'a>(
        &'a self,
        path: &'a JsString,
        content: FileContent<'a>,
        _abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<(), OperationFailure<FileError>>> {
        Box::pin(async move {
            let resolved = resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected)?;
            async move {
                create_parent_dir(&resolved).await?;
                use tokio::io::AsyncWriteExt;
                let mut file = tokio::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&encode_node_utf8(&resolved))
                    .await
                    .map_err(|error| file_error(&error, "open", &resolved))?;
                file.write_all(&content.as_bytes())
                    .await
                    .map_err(|error| file_error(&error, "write", &resolved))?;
                file.flush()
                    .await
                    .map_err(|error| file_error(&error, "write", &resolved))
            }
            .await
            .map_err(OperationFailure::Returned)
        })
    }

    fn file_info<'a>(&'a self, path: &'a JsString) -> BoxFuture<'a, Result<FileInfo, OperationFailure<FileError>>> {
        Box::pin(async move {
            let resolved = resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected)?;
            async move {
                let metadata = tokio::fs::symlink_metadata(&encode_node_utf8(&resolved))
                    .await
                    .map_err(|error| file_error(&error, "lstat", &resolved))?;
                file_info_from_metadata(&resolved, &metadata)
            }
            .await
            .map_err(OperationFailure::Returned)
        })
    }

    fn list_dir<'a>(
        &'a self,
        path: &'a JsString,
        abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<Vec<FileInfo>, OperationFailure<FileError>>> {
        Box::pin(async move {
            let resolved = resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected)?;
            async move {
                if let Some(error) = abort_result(abort, &resolved) {
                    return Err(error);
                }
                let entries = read_sorted_directory(&resolved).await?;
                let mut infos = Vec::new();
                for entry in entries {
                    if let Some(error) = abort_result(abort, &resolved) {
                        return Err(error);
                    }
                    let entry_path = join_paths(&[
                        resolved.clone(),
                        pi_js_compat::node_fs::decode_node_path(entry.file_name().as_os_str()),
                    ]);
                    let metadata = tokio::fs::symlink_metadata(&encode_node_utf8(&entry_path))
                        .await
                        .map_err(|error| file_error(&error, "lstat", &entry_path))?;
                    if let Ok(info) = file_info_from_metadata(&entry_path, &metadata) {
                        infos.push(info);
                    }
                }
                Ok(infos)
            }
            .await
            .map_err(OperationFailure::Returned)
        })
    }

    fn canonical_path<'a>(
        &'a self,
        path: &'a JsString,
    ) -> BoxFuture<'a, Result<JsString, OperationFailure<FileError>>> {
        Box::pin(async move {
            let resolved = resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected)?;
            async move {
                tokio::fs::canonicalize(&encode_node_utf8(&resolved))
                    .await
                    .map(|path| pi_js_compat::node_fs::decode_node_path(path.as_os_str()))
                    .map_err(|error| file_error(&error, "realpath", &resolved))
            }
            .await
            .map_err(OperationFailure::Returned)
        })
    }

    fn exists<'a>(
        &'a self,
        path: &'a JsString,
        _abort: Option<&'a AbortSignal>,
    ) -> BoxFuture<'a, Result<bool, OperationFailure<FileError>>> {
        Box::pin(async move {
            match self.file_info(path).await {
                Ok(_) => Ok(true),
                Err(OperationFailure::Returned(error)) if error.code == FileErrorCode::NotFound => Ok(false),
                Err(error) => Err(error),
            }
        })
    }

    fn create_dir<'a>(
        &'a self,
        path: &'a JsString,
        options: CreateDirOptions,
    ) -> BoxFuture<'a, Result<(), OperationFailure<FileError>>> {
        Box::pin(async move {
            let resolved = resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected)?;
            async move {
                let result = if options.recursive.unwrap_or(true) {
                    tokio::fs::create_dir_all(&encode_node_utf8(&resolved)).await
                } else {
                    tokio::fs::create_dir(&encode_node_utf8(&resolved)).await
                };
                result.map_err(|error| file_error(&error, "mkdir", &resolved))
            }
            .await
            .map_err(OperationFailure::Returned)
        })
    }

    fn remove<'a>(
        &'a self,
        path: &'a JsString,
        options: RemoveOptions,
    ) -> BoxFuture<'a, Result<(), OperationFailure<FileError>>> {
        Box::pin(async move {
            let resolved = resolve_path(&self.cwd, path).map_err(OperationFailure::Rejected)?;
            async move { remove_path(&resolved, options).await }
                .await
                .map_err(OperationFailure::Returned)
        })
    }

    fn create_temp_dir<'a>(&'a self, prefix: &'a JsString) -> BoxFuture<'a, Result<JsString, FileError>> {
        Box::pin(async move { create_temp_dir(prefix).await })
    }

    fn create_temp_file<'a>(&'a self, options: CreateTempFileOptions) -> BoxFuture<'a, Result<JsString, FileError>> {
        Box::pin(async move {
            let directory = create_temp_dir(&"tmp-".into()).await?;
            let name = js_format!(
                "{}{}{}",
                options.prefix.unwrap_or_default(),
                pi_ai::utils::random_uuid::random_uuid().map_err(|error| FileError::new(
                    FileErrorCode::Unknown,
                    error.message.clone(),
                    None,
                    Some(Box::new(error)),
                ))?,
                options.suffix.unwrap_or_default()
            );
            let file_path = join_paths(&[directory, name]);
            tokio::fs::write(&encode_node_utf8(&file_path), b"")
                .await
                .map_err(|error| file_error(&error, "open", &file_path))?;
            Ok(file_path)
        })
    }

    fn cleanup(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

impl Shell for NodeExecutionEnv {
    fn exec<'a>(
        &'a self,
        command: &'a JsString,
        options: ShellExecOptions,
    ) -> BoxFuture<'a, Result<ShellExecResult, OperationFailure<ExecutionError>>> {
        Box::pin(async move { self.exec_command(command, options).await })
    }

    fn cleanup(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

impl NodeExecutionEnv {
    async fn exec_command(
        &self,
        command: &JsString,
        options: ShellExecOptions,
    ) -> Result<ShellExecResult, OperationFailure<ExecutionError>> {
        if options.abort.as_ref().is_some_and(AbortSignal::aborted) {
            return Err(ExecutionError::new(ExecutionErrorCode::Aborted, "aborted", None).into());
        }
        let timeout_ms = resolve_timeout_ms(options.timeout)?;
        let cwd = resolve_exec_cwd(&self.cwd, options.cwd.as_ref()).map_err(OperationFailure::Rejected)?;
        let shell = get_shell_config(self.shell_path.as_ref()).await?;

        let mut child = self.spawn_shell(&shell, command, &cwd, &options)?;
        let pid = child.id();

        let mut tasks = start_stream_tasks(
            &mut child,
            command,
            options.on_stdout.clone(),
            options.on_stderr.clone(),
        );
        let wait = wait_for_exit(&mut child, pid, timeout_ms, options.abort.clone(), &mut tasks).await;
        abort_stream_task(tasks.stdout_task.take());
        abort_stream_task(tasks.stderr_task.take());

        exec_outcome_to_result(wait, tasks.stdout, tasks.stderr, &options).map_err(OperationFailure::Returned)
    }

    fn spawn_shell(
        &self,
        shell: &ShellConfig,
        command: &JsString,
        cwd: &JsString,
        options: &ShellExecOptions,
    ) -> Result<tokio::process::Child, ExecutionError> {
        let environment = build_env(&self.shell_env, options.env.as_ref());
        validate_spawn_arguments((!shell.command_from_stdin).then_some(command), cwd, &environment)?;
        let mut process = Command::new(encode_node_utf8(&shell.shell));
        process.args(&shell.args);
        if !shell.command_from_stdin {
            process.arg(encode_node_utf8(command));
        }
        process.current_dir(encode_node_utf8(cwd));
        process.env_clear();
        process.envs(
            environment
                .into_iter()
                .filter_map(|(key, value)| value.map(|value| (key, encode_node_utf8(&value)))),
        );
        process.stdin(if shell.command_from_stdin {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::null()
        });
        process.stdout(std::process::Stdio::piped());
        process.stderr(std::process::Stdio::piped());
        #[cfg(unix)]
        pi_js_compat::node_child_process::set_node_detached(process.as_std_mut());

        process.spawn().map_err(|error| {
            let cause = NativeNodeError::from(pi_js_compat::node_fs::node_spawn_error_record(&error, &shell.shell));
            ExecutionError::new(
                ExecutionErrorCode::SpawnError,
                cause.message.clone(),
                Some(Box::new(cause)),
            )
        })
    }
}

#[cfg(test)]
mod stream_tests {
    use super::process::{StreamKind, read_stream};
    use super::*;

    #[tokio::test]
    async fn shell_pipe_callback_preserves_bom_and_node_chunk_boundaries() {
        let reader = b"\xef\xbb"
            .as_slice()
            .chain(b"\xbfA\xed\xa0".as_slice())
            .chain(b"X\xf0\x9f".as_slice());
        let output = Arc::new(Mutex::new(String::new()));
        let callbacks = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&callbacks);
        let callback: Arc<ShellOutputHandler> = Arc::new(move |text| {
            observed.lock().unwrap().push(text.to_owned());
            Ok(())
        });
        let (sender, _receiver) = mpsc::unbounded_channel();
        read_stream(reader, StreamKind::Stdout, Arc::clone(&output), Some(callback), sender).await;
        assert_eq!(*callbacks.lock().unwrap(), ["\u{feff}A", "��X", "�"]);
        assert_eq!(*output.lock().unwrap(), "\u{feff}A��X�");
    }
}
