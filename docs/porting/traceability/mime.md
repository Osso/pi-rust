# coding-agent mime traceability

Pinned source: `packages/coding-agent/src/utils/mime.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Differential proof: request `26010` executes the real pinned module across 33 byte buffers (JPEG, PNG, animated PNG, malformed PNG, GIF, WebP, BMP header variants, truncations, unknown data). Focused tests: `crates/pi-coding-agent/tests/mime.rs`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `mime.ts:3-4` | Sniff limit 4100 bytes; PNG signature | `IMAGE_TYPE_SNIFF_BYTES`, `PNG_SIGNATURE`; focused file test and differential |
| `mime.ts:6-23` | JPEG (reject `0xf7`), PNG, complete GIF87a/GIF89a signatures, WebP, BMP detection order | `utils::mime::detect_supported_image_mime_type`; focused format tests including incomplete/invalid GIF headers, differential `26010` |
| `mime.ts:25-34` | Read up to 4100 bytes from a file | `detect_supported_image_mime_type_from_file`; focused file test |
| `mime.ts:36-40` | PNG requires length ≥ 16, IHDR length 13, and `IHDR` | `is_png`; focused malformed-PNG tests |
| `mime.ts:42-55` | Animated PNG detection stops at `acTL` (true) or `IDAT` (false); invalid chunk stepping ends false | `is_animated_png`; focused animated/malformed cases |
| `mime.ts:57-81` | BMP validates declared size, pixel offset, DIB header size, planes, and bit depth | `is_bmp`; focused BMP matrix, differential |
| `mime.ts:83-116` | Little/big-endian reads and prefix checks | `read_uint16_le`, `read_uint32_be`, `read_uint32_le`, `starts_with*`; differential |

## Discrepancies

- The source file reader is async; the Rust function is synchronous and returns `io::Result`.
- Detection returns `Option<String>` instead of `string | null`.

## Proof inventory

- Focused cases: 8.
- Differential request: `26010`, 33 buffers.

## Re-pin delta: complete GIF signatures

The 258073c32 source accepts GIF only when the first six bytes are `GIF87a` or `GIF89a`. The Rust detector now uses the same signatures. Behavioral tests cover both valid versions and incomplete/invalid six-byte headers. `suite_core_4 mime::` passes 9 tests and the common-pin differential passes. Targeted clippy passes for `pi-coding-agent-base` and `pi-coding-agent`.

## Q5 bounded file-IO correction (2026-10-23)

Frozen 4f9e6f8a4 mime.ts:26–35: the file detector is async; open, one read at position0 (4100 bytes), then close in finally. Native file IO now runs on one blocking-pool task, closes explicitly and returns boxed NativeNodeError with the original syscall/name/code/errno/path. Close errors take precedence over read errors as in finally. Pure byte sniffing is unchanged.

`differential_mime_file_errors` compares real frozen open/read/argument-validation failures and all error fields except approved omitted stack; its Node stdin-pipe positioned-read probe verifies the shared no-path read record and ESPIPE's `invalid seek` description. `differential_read_filesystem` and `differential_file_processor_mime_errors` compare both production callers' resulting error messages. Close-error precedence is implemented explicitly; no artificial kernel close-failure fixture is claimed. Existing MIME file tests now await the async detector.
