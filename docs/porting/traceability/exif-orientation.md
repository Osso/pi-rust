# coding-agent exif-orientation traceability

Frozen source: `packages/coding-agent/src/utils/exif-orientation.ts` at `258073c32c31095f6c887f64585f3820893aa130`; whole 204-line module compared to `crates/pi-coding-agent-base/src/utils/exif_orientation.rs`.

| Symbols / branches | Proof |
| --- | --- |
| `readOrientationFromTiff`: initial/IFD/entry bounds, LE/BE, unsigned read32, tag search, valid 1–8/default | `suite_core_2::exif_orientation` LE/BE, invalid tag values, truncated/invalid-offset fixtures; frozen pixel differential |
| `findJpegTiffOffset`: fill bytes, APP1 header/length, ordinary segment advance/bounds, missing/invalid marker; skip non-EXIF APP1 (such as XMP) and continue scanning | Native fill/empty/truncated fixtures, `exif_orientation::reads_jpeg_exif_after_an_xmp_app1_segment`, and actual-source JPEG differential |
| `findWebpTiffOffset`: RIFF chunks, unsigned size, even padding, next-offset bounds before EXIF, optional Exif header | Native empty/padded/truncated/unsigned-size fixtures; actual-source WebP differential |
| `hasExifHeader`, `getExifOrientation`: JPEG/WebP dispatch, absent header/default 1 | Native nonimage/truncated/no-EXIF fixtures and differential |
| `rotate90`, `applyExifOrientation`: all eight orientations, swapped dimensions, complete RGBA permutations | `suite_core_2::differential_image_pipeline::exif_orientation_matches_common_pin`: 25 identical-byte fixtures (8 LE JPEG +8 BE JPEG +8 WebP +no EXIF); 16 native tests, including nonsquare dimension swaps |

The current pin already contains unsigned TIFF/chunk reads and bounds checks. The old trace's claimed discrepancy against 532f7d12 is retired, not carried forward. Comments now identify the actual frozen behavior.

Rust takes/returns owned images rather than preserving JavaScript identity; common owned-return approval applies. Native out-of-range byte access matches bitwise zero coercion. Pathological input/numeric extremes remain outside the current parity bar.

Native proof: `/tmp/settings-models-exif-native.log` (df894c797, parser unchanged by the following comment/test partition commit). Frozen differential rerun and targeted clippy recorded in `/tmp/settings-models-proof-ledger.md`.

## Re-pin delta: XMP APP1 before EXIF

The 258073c32 source continues the JPEG marker walk when an APP1 segment has no EXIF header. `jpeg_marker_step` now treats that segment as ordinary and advances by its declared length. Behavioral regression: an XMP APP1 followed by an EXIF APP1 returns orientation 2. `suite_core_2 exif_orientation::` passes 17 tests and `differential_image_pipeline::exif_orientation_matches_common_pin` passes. Targeted clippy passes for `pi-coding-agent-base` and `pi-coding-agent`.

Frozen differential GREEN: `/tmp/settings-models-exif-differential.log`, 02e7c6033. Targeted warning-mode clippy passes with no changed-line warnings; changed comments/test partition reviewed for readability.
