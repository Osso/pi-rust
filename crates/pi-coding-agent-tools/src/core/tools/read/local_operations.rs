//! Local filesystem operations for whole-file, range, and stream reads.

use std::io;

use pi_ai::request::BoxFuture;
use pi_js_compat::abort::AbortSignal;
use pi_js_compat::js_json::{JsString, encode_node_utf8};

use super::super::node_fs::node_fs_error;
use super::{ReadOperations, ReadRange, ReadStream, ReadStreamReader};
use crate::utils::mime::detect_supported_image_mime_type_from_file;

/// Local filesystem operations.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalReadOperations;

impl ReadOperations for LocalReadOperations {
    fn read_file<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(super::read_local_file(absolute_path))
    }

    fn read_range(&self) -> Option<ReadRange<'_>> {
        Some(Box::new(|absolute_path, start, end| {
            let path = absolute_path.clone();
            Box::pin(async move {
                super::node_fs::validate_node_path(&path)?;
                match tokio::task::spawn_blocking(move || read_local_range(&path, start, end)).await {
                    Ok(result) => result.map_err(super::node_fs::operation_error),
                    Err(error) => std::panic::resume_unwind(error.into_panic()),
                }
            })
        }))
    }

    fn create_read_stream<'a>(
        &'a self,
        absolute_path: &'a JsString,
        _signal: Option<AbortSignal>,
    ) -> Option<ReadStream<'a>> {
        let path = absolute_path.clone();
        Some(Box::pin(async move {
            super::node_fs::validate_node_path(&path)?;
            let file = tokio::fs::File::open(&encode_node_utf8(&path))
                .await
                .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "open", &path)))?;
            let metadata = match file.metadata().await {
                Ok(metadata) => metadata,
                Err(error) => {
                    let error = node_fs_error(&error, "stat", &path);
                    close_local_file(file).await?;
                    return Err(super::node_fs::operation_error(error));
                }
            };
            let length = if metadata.is_file() && metadata.len() > 0 {
                metadata.len()
            } else {
                u64::MAX
            };
            let reader = tokio::io::AsyncReadExt::take(file, length);
            Ok(Box::new(NodeReadStream { reader, path }) as Box<dyn ReadStreamReader>)
        }))
    }

    fn stat<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Option<f64>>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            tokio::fs::metadata(&encode_node_utf8(absolute_path))
                .await
                .map(|metadata| Some(metadata.len() as f64))
                .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "stat", absolute_path)))
        })
    }

    fn access<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<()>> {
        Box::pin(async move {
            super::node_fs::validate_node_path(absolute_path)?;
            super::node_fs::reject_named_pipe(absolute_path)?;
            check_read_access(&encode_node_utf8(absolute_path))
                .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "access", absolute_path)))?;
            Ok(())
        })
    }

    fn detect_image_mime_type<'a>(&'a self, absolute_path: &'a JsString) -> BoxFuture<'a, io::Result<Option<String>>> {
        Box::pin(async move {
            detect_supported_image_mime_type_from_file(std::path::Path::new(&encode_node_utf8(absolute_path)))
                .await
                .map_err(|error| super::node_fs::operation_error(super::node_fs::native_fs_error_message(*error)))
        })
    }
}

#[cfg(unix)]
fn check_read_access(path: &str) -> io::Result<()> {
    rustix::fs::access(path, rustix::fs::Access::READ_OK).map_err(io::Error::from)
}

/// Windows has no read permission bit: like libuv, `R_OK` only requires the path to exist.
#[cfg(windows)]
fn check_read_access(path: &str) -> io::Result<()> {
    std::fs::metadata(path).map(drop)
}

/// Closes the descriptor explicitly so a Unix close error is reported.
#[cfg(unix)]
fn close_std_file(file: std::fs::File) -> io::Result<()> {
    nix::unistd::close(std::os::fd::IntoRawFd::into_raw_fd(file)).map_err(io::Error::from)
}

/// Safe Rust cannot observe a Windows `CloseHandle` failure; dropping the file closes the handle.
#[cfg(windows)]
fn close_std_file(file: std::fs::File) -> io::Result<()> {
    drop(file);
    Ok(())
}

#[cfg(unix)]
fn read_file_at(file: &std::fs::File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, offset)
}

#[cfg(windows)]
fn read_file_at(file: &std::fs::File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, offset)
}

async fn close_local_file(file: tokio::fs::File) -> io::Result<()> {
    close_std_file(file.into_std().await)
        .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "close", &JsString::default())))
}

struct NodeReadStream {
    reader: tokio::io::Take<tokio::fs::File>,
    path: JsString,
}

impl tokio::io::AsyncRead for NodeReadStream {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        let this = self.get_mut();
        tokio::io::AsyncRead::poll_read(std::pin::Pin::new(&mut this.reader), context, buffer)
            .map_err(|error| super::node_fs::operation_error(node_fs_error(&error, "read", &this.path)))
    }
}

impl ReadStreamReader for NodeReadStream {
    fn close<'a>(self: Box<Self>) -> BoxFuture<'a, io::Result<()>>
    where
        Self: 'a,
    {
        let NodeReadStream { reader, .. } = *self;
        let file = reader.into_inner();
        Box::pin(async move { close_local_file(file).await })
    }
}

/// One positioned read, followed by explicit close even on failure.
fn read_local_range(path: &JsString, start: f64, end: f64) -> Result<Vec<u8>, JsString> {
    use pi_js_compat::node_fs::node_file_read_error_record;
    let length = pi_js_compat::number::js_math_max(0.0, end - start) as usize;
    let mut buffer = vec![0_u8; length];
    let file = std::fs::File::open(encode_node_utf8(path)).map_err(|error| node_fs_error(&error, "open", path))?;
    let read = read_file_at(&file, &mut buffer, start as u64).map_err(|error| {
        let message = node_file_read_error_record(&error).message;
        super::node_fs::append_config_guard_hint(message, &error)
    });
    close_std_file(file).map_err(|error| node_fs_error(&error, "close", &JsString::default()))?;
    buffer.truncate(read?);
    Ok(buffer)
}
