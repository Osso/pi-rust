//! Image normalization for inline provider limits.
//!
//! The source awaits `resizeImage` (a worker thread). The Rust port runs the
//! whole pipeline on one blocking thread: converting unsupported formats and
//! resizing are both CPU-bound, and splitting them across two blocking tasks
//! would only add hand-offs.

use pi_js_compat::base64::buffer_to_base64;

use crate::utils::image_convert::convert_image_bytes_to_png;
use crate::utils::image_resize::format_dimension_note;
use crate::utils::image_resize_core::{ImageResizeFailure, ImageResizeOptions, resize_image_or_explain};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessImageOptions {
    /// Whether to resize images to inline provider limits. Default: true.
    pub auto_resize_images: Option<bool>,
    /// Resize overrides; defaults apply when omitted.
    pub resize_options: Option<ImageResizeOptions>,
}

/// Successful processing, or the message replacing an omitted image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessImageResult {
    Processed {
        data: String,
        mime_type: String,
        hints: Vec<String>,
    },
    Omitted {
        message: String,
    },
}

struct NormalizedImage {
    bytes: Vec<u8>,
    mime_type: String,
    converted_from: Option<String>,
}

/// Normalizes an image for inline provider requests.
pub async fn process_image(bytes: &[u8], mime_type: &str, options: Option<ProcessImageOptions>) -> ProcessImageResult {
    let options = options.unwrap_or_default();
    let bytes = bytes.to_vec();
    let mime_type = mime_type.to_owned();
    match tokio::task::spawn_blocking(move || process_image_blocking(&bytes, &mime_type, options)).await {
        Ok(result) => result,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

pub fn process_image_blocking(bytes: &[u8], mime_type: &str, options: ProcessImageOptions) -> ProcessImageResult {
    let Some(normalized) = normalize_image(bytes, mime_type) else {
        return ProcessImageResult::Omitted {
            message: "[Image omitted: could not be converted to a supported inline image format.]".to_owned(),
        };
    };

    if options.auto_resize_images.unwrap_or(true) {
        return resize_normalized_image(normalized, options.resize_options);
    }

    let hints = conversion_hint(normalized.converted_from.as_deref(), &normalized.mime_type)
        .into_iter()
        .collect();
    ProcessImageResult::Processed {
        data: buffer_to_base64(&normalized.bytes),
        mime_type: normalized.mime_type,
        hints,
    }
}

fn resize_normalized_image(image: NormalizedImage, options: Option<ImageResizeOptions>) -> ProcessImageResult {
    let resized = match resize_image_or_explain(&image.bytes, &image.mime_type, options) {
        Ok(resized) => resized,
        Err(failure) => return omitted(failure),
    };
    let hints = [
        conversion_hint(image.converted_from.as_deref(), &resized.mime_type),
        format_dimension_note(&resized),
    ];
    ProcessImageResult::Processed {
        data: resized.data,
        mime_type: resized.mime_type,
        hints: hints.into_iter().flatten().collect(),
    }
}

fn omitted(failure: ImageResizeFailure) -> ProcessImageResult {
    let message = match failure {
        ImageResizeFailure::Undecodable => "[Image omitted: could not be decoded as an image.]",
        ImageResizeFailure::TooLarge => "[Image omitted: could not be resized below the inline image size limit.]",
    };
    ProcessImageResult::Omitted {
        message: message.to_owned(),
    }
}

fn normalize_image(bytes: &[u8], mime_type: &str) -> Option<NormalizedImage> {
    if let Some(normalized_mime_type) = normalize_supported_image_mime_type(mime_type) {
        return Some(NormalizedImage {
            bytes: bytes.to_vec(),
            mime_type: normalized_mime_type.to_owned(),
            converted_from: None,
        });
    }

    let png = convert_image_bytes_to_png(bytes)?;
    Some(NormalizedImage {
        bytes: png,
        mime_type: "image/png".to_owned(),
        converted_from: Some(base_mime_type(mime_type)),
    })
}

fn normalize_supported_image_mime_type(mime_type: &str) -> Option<&'static str> {
    match base_mime_type(mime_type).as_str() {
        "image/png" => Some("image/png"),
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/gif" => Some("image/gif"),
        "image/webp" => Some("image/webp"),
        _ => None,
    }
}

fn base_mime_type(mime_type: &str) -> String {
    mime_type.split(';').next().unwrap_or(mime_type).trim().to_lowercase()
}

fn conversion_hint(from: Option<&str>, to: &str) -> Option<String> {
    // An empty source MIME type adds no hint.
    let from = from.filter(|from| !from.is_empty())?;
    (from != to).then(|| format!("[Image converted from {from} to {to}.]"))
}
