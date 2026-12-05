use std::fs;

use pi_coding_agent::utils::mime::detect_supported_image_mime_type_from_file;
use pi_coding_agent_base::utils::mime::detect_supported_image_mime_type;
use tempfile::TempDir;

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

fn png() -> Vec<u8> {
    let mut bytes = PNG_SIGNATURE.to_vec();
    bytes.extend_from_slice(&[0, 0, 0, 13]);
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&[0; 8]);
    bytes
}

fn animated_png() -> Vec<u8> {
    let mut bytes = PNG_SIGNATURE.to_vec();
    bytes.extend_from_slice(&[0, 0, 0, 8]);
    bytes.extend_from_slice(b"acTL");
    bytes.extend_from_slice(&[0; 8]);
    bytes.extend_from_slice(&[0, 0, 0, 13]);
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&[0; 8]);
    bytes
}

fn bmp_with_header(header_size: u32, planes: u16, bits_per_pixel: u16) -> Vec<u8> {
    let mut bytes = vec![0u8; 40];
    bytes[0] = b'B';
    bytes[1] = b'M';
    // Zero declares an unknown file size, so header-size cases can use any offset.
    let file_size = 0u32;
    bytes[2..6].copy_from_slice(&file_size.to_le_bytes());
    let pixel_offset = 14 + header_size;
    bytes[10..14].copy_from_slice(&pixel_offset.to_le_bytes());
    bytes[14..18].copy_from_slice(&header_size.to_le_bytes());
    let planes_offset = if header_size == 12 { 22 } else { 26 };
    let bits_offset = planes_offset + 2;
    bytes[planes_offset..planes_offset + 2].copy_from_slice(&planes.to_le_bytes());
    bytes[bits_offset..bits_offset + 2].copy_from_slice(&bits_per_pixel.to_le_bytes());
    bytes
}

#[test]
fn detects_jpeg_and_rejects_lossless_jpeg() {
    assert_eq!(
        detect_supported_image_mime_type(&[0xff, 0xd8, 0xff, 0xe0, 0x00]),
        Some("image/jpeg".to_owned())
    );
    assert_eq!(detect_supported_image_mime_type(&[0xff, 0xd8, 0xff, 0xf7]), None);
    assert_eq!(detect_supported_image_mime_type(&[0xff, 0xd8]), None);
}

#[test]
fn detects_static_png_and_rejects_animated_png() {
    assert_eq!(detect_supported_image_mime_type(&png()), Some("image/png".to_owned()));
    assert_eq!(detect_supported_image_mime_type(&animated_png()), None);
}

#[test]
fn rejects_malformed_png_headers() {
    let mut wrong_length = PNG_SIGNATURE.to_vec();
    wrong_length.extend_from_slice(&[0, 0, 0, 12]);
    wrong_length.extend_from_slice(b"IHDR");
    wrong_length.extend_from_slice(&[0; 8]);
    assert_eq!(detect_supported_image_mime_type(&wrong_length), None);

    let mut wrong_type = PNG_SIGNATURE.to_vec();
    wrong_type.extend_from_slice(&[0, 0, 0, 13]);
    wrong_type.extend_from_slice(b"IDAT");
    wrong_type.extend_from_slice(&[0; 8]);
    assert_eq!(detect_supported_image_mime_type(&wrong_type), None);

    assert_eq!(detect_supported_image_mime_type(&PNG_SIGNATURE), None);
}

#[test]
fn detects_only_complete_gif_signatures() {
    for signature in [b"GIF87a".as_slice(), b"GIF89a".as_slice()] {
        assert_eq!(
            detect_supported_image_mime_type(signature),
            Some("image/gif".to_owned())
        );
    }
    assert_eq!(detect_supported_image_mime_type(b"GIF89"), None);
    assert_eq!(detect_supported_image_mime_type(b"GIFabc"), None);
}

#[test]
fn detects_gif_and_webp() {
    assert_eq!(
        detect_supported_image_mime_type(b"GIF89a\x00\x00"),
        Some("image/gif".to_owned())
    );
    assert_eq!(
        detect_supported_image_mime_type(b"RIFF\x00\x00\x00\x00WEBPVP8 "),
        Some("image/webp".to_owned())
    );
    assert_eq!(detect_supported_image_mime_type(b"RIFF\x00\x00\x00\x00WAVE"), None);
}

#[test]
fn detects_bmp_with_supported_headers() {
    for (header_size, bits) in [(12, 24), (40, 24), (124, 32), (40, 1), (40, 4), (40, 8), (40, 16)] {
        assert_eq!(
            detect_supported_image_mime_type(&bmp_with_header(header_size, 1, bits)),
            Some("image/bmp".to_owned()),
            "header {header_size} bits {bits}"
        );
    }
}

#[test]
fn rejects_invalid_bmp_headers() {
    assert_eq!(detect_supported_image_mime_type(&bmp_with_header(40, 2, 24)), None);
    assert_eq!(detect_supported_image_mime_type(&bmp_with_header(40, 1, 2)), None);
    assert_eq!(detect_supported_image_mime_type(&bmp_with_header(13, 1, 24)), None);
    assert_eq!(detect_supported_image_mime_type(&bmp_with_header(125, 1, 24)), None);

    let mut short = bmp_with_header(40, 1, 24);
    short.truncate(25);
    assert_eq!(detect_supported_image_mime_type(&short), None);

    let mut offset_before_header = bmp_with_header(40, 1, 24);
    offset_before_header[10..14].copy_from_slice(&10u32.to_le_bytes());
    assert_eq!(detect_supported_image_mime_type(&offset_before_header), None);

    let mut offset_at_end = bmp_with_header(40, 1, 24);
    let file_size = 60u32;
    offset_at_end[2..6].copy_from_slice(&file_size.to_le_bytes());
    offset_at_end[10..14].copy_from_slice(&file_size.to_le_bytes());
    assert_eq!(detect_supported_image_mime_type(&offset_at_end), None);

    let mut tiny_declared = bmp_with_header(40, 1, 24);
    tiny_declared[2..6].copy_from_slice(&25u32.to_le_bytes());
    assert_eq!(detect_supported_image_mime_type(&tiny_declared), None);
}

#[test]
fn rejects_unknown_formats() {
    assert_eq!(detect_supported_image_mime_type(b"not an image"), None);
    assert_eq!(detect_supported_image_mime_type(b""), None);
}

#[test]
fn image_gap_short_signatures_and_case_sensitive_near_misses() {
    for (bytes, expected) in [
        (b"\xff\xd8\xff".as_slice(), Some("image/jpeg")),
        (b"RIFF\x00\x00\x00\x00WEBP".as_slice(), Some("image/webp")),
        (b"RIFF\x00\x00\x00\x00WEB".as_slice(), None),
        (b"riff\x00\x00\x00\x00WEBP".as_slice(), None),
        (b"RIFF\x00\x00\x00\x00webp".as_slice(), None),
        (b"gif89a".as_slice(), None),
    ] {
        assert_eq!(
            detect_supported_image_mime_type(bytes).as_deref(),
            expected,
            "{bytes:?}"
        );
    }
}

#[test]
fn image_gap_png_minimal_header_chunk_order_and_truncation() {
    let mut minimal = png();
    minimal.truncate(16);
    assert_eq!(detect_supported_image_mime_type(&minimal).as_deref(), Some("image/png"));
    assert_eq!(detect_supported_image_mime_type(&minimal[..15]), None);

    let mut complete_header = minimal;
    complete_header.extend_from_slice(&[0; 17]); // IHDR payload and CRC
    for (first, second, expected) in [(b"acTL", b"IDAT", None), (b"IDAT", b"acTL", Some("image/png"))] {
        let mut bytes = complete_header.clone();
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(first);
        bytes.extend_from_slice(&[0; 8]); // first CRC and second length
        bytes.extend_from_slice(second);
        assert_eq!(detect_supported_image_mime_type(&bytes).as_deref(), expected);
    }
    for length in [12u32, u32::MAX] {
        let mut truncated = complete_header.clone();
        truncated.extend_from_slice(&length.to_be_bytes());
        truncated.extend_from_slice(b"tEXt");
        assert_eq!(
            detect_supported_image_mime_type(&truncated).as_deref(),
            Some("image/png")
        );
    }
}

#[test]
fn image_gap_bmp_exact_header_boundaries_and_declared_size() {
    let bytes = bmp_with_header(40, 1, 24);
    assert_eq!(
        detect_supported_image_mime_type(&bytes[..30]).as_deref(),
        Some("image/bmp")
    );
    assert_eq!(detect_supported_image_mime_type(&bytes[..29]), None);
    let core = bmp_with_header(12, 1, 24);
    assert_eq!(
        detect_supported_image_mime_type(&core[..26]).as_deref(),
        Some("image/bmp")
    );
    assert_eq!(detect_supported_image_mime_type(&core[..25]), None);

    let mut declared = bytes[..30].to_vec();
    declared[2..6].copy_from_slice(&55u32.to_le_bytes());
    assert_eq!(
        detect_supported_image_mime_type(&declared).as_deref(),
        Some("image/bmp")
    );
    declared[2..6].copy_from_slice(&54u32.to_le_bytes());
    assert_eq!(detect_supported_image_mime_type(&declared), None);
    declared[2..6].copy_from_slice(&0u32.to_le_bytes());
    declared[10..14].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(
        detect_supported_image_mime_type(&declared).as_deref(),
        Some("image/bmp")
    );
}

#[test]
fn image_gap_rejects_bmp_with_overflowing_header_size() {
    let mut bytes = bmp_with_header(40, 1, 24);
    bytes[14..18].copy_from_slice(&(u32::MAX - 5).to_le_bytes());
    assert_eq!(detect_supported_image_mime_type(&bytes), None);
}

#[tokio::test]
async fn reads_image_mime_type_from_a_file() {
    let dir = TempDir::new().expect("temp dir");
    let png_path = dir.path().join("image.png");
    fs::write(&png_path, png()).expect("write png");
    assert_eq!(
        detect_supported_image_mime_type_from_file(&png_path)
            .await
            .expect("read png"),
        Some("image/png".to_owned())
    );

    let text_path = dir.path().join("notes.txt");
    fs::write(&text_path, "plain text").expect("write text");
    assert_eq!(
        detect_supported_image_mime_type_from_file(&text_path)
            .await
            .expect("read text"),
        None
    );

    assert!(
        detect_supported_image_mime_type_from_file(&dir.path().join("missing.png"))
            .await
            .is_err()
    );
}
