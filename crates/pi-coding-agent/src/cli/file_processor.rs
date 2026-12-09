//! `@file` CLI arguments (`cli/file-processor.ts`).

use std::error::Error;
use std::fmt::{self, Display, Formatter};

use pi_ai::types::{ImageContent, ModelProperties};
use pi_js_compat::js_format;
use pi_js_compat::js_json::{JsString, encode_node_utf8};
use pi_js_compat::node_fs::{node_fs_error, node_promises_read_error};

use crate::core::tools::path_utils::resolve_read_path;
use crate::utils::image_process::{ProcessImageOptions, ProcessImageResult, process_image};
use crate::utils::mime::detect_supported_image_mime_type;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProcessedFiles {
    pub text: JsString,
    pub images: Vec<ImageContent>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessFileOptions {
    pub auto_resize_images: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileProcessorError {
    message: JsString,
}
impl FileProcessorError {
    fn new(message: impl Into<JsString>) -> Self {
        Self {
            message: message.into(),
        }
    }
    pub fn message(&self) -> &JsString {
        &self.message
    }
}
impl Display for FileProcessorError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&encode_node_utf8(&self.message))
    }
}
impl Error for FileProcessorError {}

/// Process original JS paths, or already-decoded CLI argv strings, through one native path authority.
pub async fn process_file_arguments(
    file_args: &[impl Clone + Into<JsString>],
    options: Option<ProcessFileOptions>,
    cwd: &JsString,
) -> Result<ProcessedFiles, FileProcessorError> {
    let auto_resize_images = options.and_then(|options| options.auto_resize_images);
    let mut result = ProcessedFiles::default();
    for file_arg in file_args {
        let path = resolve_read_path(file_arg.clone(), cwd)
            .map_err(|error| FileProcessorError::new(error.message().clone()))?;
        let attachment = read_file_argument(&path, auto_resize_images).await?;
        result.text.push_str(attachment.text);
        result.images.extend(attachment.images);
    }
    Ok(result)
}

async fn read_file_argument(
    path: &JsString,
    auto_resize_images: Option<bool>,
) -> Result<ProcessedFiles, FileProcessorError> {
    let fs_path = encode_node_utf8(path);
    let metadata = tokio::fs::metadata(&fs_path)
        .await
        .map_err(|error| metadata_error(&error, path))?;
    if metadata.is_dir() {
        return Err(FileProcessorError::new(js_format!(
            "{} is a directory; @ arguments must be files",
            path
        )));
    }
    let content = tokio::fs::read(&fs_path).await.map_err(|error| {
        let message = node_promises_read_error(&error, path);
        FileProcessorError::new(js_format!("Could not read file {}: {}", path, message))
    })?;
    if content.is_empty() {
        return Ok(ProcessedFiles::default());
    }
    let mime_type = detect_supported_image_mime_type(&content);
    if let Some(mime_type) = mime_type {
        return Ok(process_image_argument(path, &content, &mime_type, auto_resize_images).await);
    }
    Ok(ProcessedFiles {
        text: js_format!(
            "<file name=\"{}\">\n{}\n</file>\n",
            path,
            String::from_utf8_lossy(&content).into_owned()
        ),
        images: Vec::new(),
    })
}

/// Only a missing path is "not found"; other lookup failures (ELOOP, EACCES) keep their cause.
fn metadata_error(error: &std::io::Error, path: &JsString) -> FileProcessorError {
    if error.kind() == std::io::ErrorKind::NotFound {
        return FileProcessorError::new(js_format!("File not found: {}", path));
    }
    let message = node_fs_error(error, "stat", path);
    FileProcessorError::new(js_format!("Could not read file {}: {}", path, message))
}

async fn process_image_argument(
    path: &JsString,
    content: &[u8],
    mime_type: &str,
    auto_resize_images: Option<bool>,
) -> ProcessedFiles {
    let processed = process_image(
        content,
        mime_type,
        Some(ProcessImageOptions {
            auto_resize_images,
            resize_options: None,
        }),
    )
    .await;
    match processed {
        ProcessImageResult::Omitted { message } => ProcessedFiles {
            text: js_format!("<file name=\"{}\">{}</file>\n", path, message),
            images: Vec::new(),
        },
        ProcessImageResult::Processed { data, mime_type, hints } => ProcessedFiles {
            text: js_format!("<file name=\"{}\">{}</file>\n", path, hints.join("\n")),
            images: vec![ImageContent {
                properties: ModelProperties::with_key_order(&["type", "mimeType", "data"]),
                ..ImageContent::new(data, mime_type)
            }],
        },
    }
}
