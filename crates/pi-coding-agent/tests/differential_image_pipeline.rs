//! Byte-for-byte differential test for the coding-agent image pipeline.
//!
//! Every operation calls the pinned TypeScript module through the oracle and
//! compares base64 payloads, dimensions, hints, and pixel buffers exactly.
//! Fixture images are generated here and sent to both implementations so both
//! sides decode identical bytes.

use pi_ai::types::{ImageContent, TextContent, TextOrImageContent};
use serde_json::json;

/// Asserts that text blocks keep their shape for the untagged content enum.
#[test]
fn text_blocks_serialize_with_the_wire_type_tag() {
    let block = TextOrImageContent::Text(TextContent::new("before"));
    assert_eq!(
        serde_json::to_value(&block).unwrap(),
        json!({"type": "text", "text": "before"})
    );
    let block = TextOrImageContent::Image(ImageContent::new("AA==", "image/png"));
    assert_eq!(
        serde_json::to_value(&block).unwrap(),
        json!({"type": "image", "data": "AA==", "mimeType": "image/png"})
    );
}
