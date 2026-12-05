# Agent-core image helpers

The image helpers provide source-compatible MIME recognition and standard Base64 encoding. This contract covers those byte helpers only; it does not change the protocol `ImageContent` contract. See the [image-helper traceability](../porting/traceability/image-helpers.md) for source mappings.

## What it must do

### MIME detection

- [x] Return the exact supported MIME literals for recognized JPEG, PNG, GIF, WebP, and BMP byte patterns, with JPEG precedence before other formats.
- [x] Preserve short-prefix behavior: exactly three-byte JPEG prefixes and a 12-byte RIFF/WEBP signature can be accepted; unknown and case-changed prefixes return no MIME.
- [x] Preserve PNG structural checks, minimal 16-byte acceptance, APNG `acTL`/`IDAT` ordering, and truncated or oversized chunk behavior.
- [x] Preserve BMP declared-size, pixel-offset, DIB-size, color-plane, and bits-per-pixel branches, including the accepted 30-byte modern-header boundary and size-zero quirks.

### Base64 encoding

- [x] Encode empty and arbitrary byte slices with the standard `A-Z a-z 0-9 + /` alphabet, three-byte groups, and `=` padding.
- [x] Preserve high-bit bytes, alphabet boundaries, multi-group output, and exact output lengths without whitespace, line wrapping, or URL-safe substitutions.

### API boundary

## How it works

- [Image-helper implementation](../wiki/systems/image-helpers.md)

## Implementation inventory

- `crates/pi-coding-agent-base/src/utils/mime.rs` — MIME recognition.
- `crates/pi-js-compat/src/base64.rs` — Base64 encoding.
- `crates/pi-agent-core/src/harness/mod.rs` — public harness module registration.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/mime.rs` — MIME recognition and malformed headers.
- `crates/pi-js-compat/tests/base64.rs` — standard padded Base64 output.
- `crates/pi-coding-agent/tests/mime.rs::image_gap_short_signatures_and_case_sensitive_near_misses`: checks minimum accepted JPEG and WebP signatures and case-sensitive rejections.
- `crates/pi-coding-agent/tests/mime.rs::image_gap_png_minimal_header_chunk_order_and_truncation`: checks minimal PNG, APNG ordering, and truncated or oversized unrelated chunks.
- `crates/pi-coding-agent/tests/mime.rs::image_gap_bmp_exact_header_boundaries_and_declared_size`: checks 26- and 30-byte BMP boundaries, declared size, and size-zero behavior.
- `crates/pi-js-compat/tests/base64.rs::image_gap_base64_high_bits_alphabet_boundaries_and_multiple_groups`: checks literal standard Base64 output including high bits, `+`, `/`, padding and unwrapped length.

## Known gaps (current cycle)

- [ ] Accept exactly three-byte GIF prefixes — no automated test since the TS oracle removal.
- [ ] Avoid panics and arithmetic overflow while returning the source-compatible non-detected result for out-of-buffer scans — no automated test since the TS oracle removal.
- [ ] Expose only `pi_coding_agent_base::utils::mime::detect_supported_image_mime_type`; Base64 encoding is `pi_js_compat::base64::buffer_to_base64` — no automated test since the TS oracle removal.
- [ ] Keep the helpers pure, standard-library-only, and independent from image decoding, file I/O, and protocol message construction — no automated test since the TS oracle removal.

## Out of scope

- Image decoding, resizing, metadata extraction, file I/O, filesystem integration, and provider/model integration.
- Protocol `ImageContent` validation or serialization; that contract remains in the protocol schema specs.
- Data URLs, compression, generic binary models, fallback detection, and new dependencies.
- Malformed JavaScript runtime values and lone-surrogate strings, which are outside the typed Rust byte-slice boundary.
