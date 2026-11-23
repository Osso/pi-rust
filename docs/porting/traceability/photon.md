# coding-agent photon traceability

Pinned source: `packages/coding-agent/src/utils/photon.ts` at immutable `258073c32`. The `4f9e6f8a4..258073c32` delta changes Bun binary WASM loading to try packaged fallback paths before the baked module path. [Contract](../../specs/clipboard-image.md).

Differential proof: requests `27100`-`27106` (image pipeline oracle) decode and re-encode PNG, JPEG, WebP, GIF, and BMP fixtures through both implementations and compare base64 payloads and pixel buffers exactly. Focused tests: `crates/pi-coding-agent/tests/photon.rs`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `photon.ts:28` | Re-export `PhotonImage` type | `photon_rs::PhotonImage` (dependency type); used by `decode_image` |
| `photon.ts:48-55` | Build executable, executable/photon, and cwd fallback paths | Not ported: the backend is linked statically, so there is no WASM file to locate |
| `photon.ts:62-86` | In Bun binaries, read a packaged fallback before trying the baked WASM path | Not ported: Rust has no runtime module load (see existing gap); current source regression proves readable executable-adjacent fallback bypasses baked-path EACCES |
| `photon.ts:57-130` | Patch/restore `fs.readFileSync` around dynamic import | Not ported: no runtime module load exists (see gap) |
| `photon.ts:132-155` | `loadPhoton()` returns the module or `null`, cached | `decode_image`/`png_bytes`/`jpeg_bytes` are infallible to load; `None` branches in callers collapse (see gap) |
| `@silvia-odwyer/photon-node` `new_from_byteslice` | Decode bytes to RGBA, panic on failure | `decode_image` → `PhotonError::Decode`; focused `rejects_undecodable_bytes` |
| `PhotonImage.get_bytes` | Encode raw pixels as PNG | `png_bytes`; focused `encodes_png_and_jpeg_from_raw_pixels`, differential |
| `PhotonImage.get_bytes_jpeg(quality)` | Encode raw pixels as JPEG at `quality` | `jpeg_bytes`; focused quality-sensitivity case, differential quality steps |
| `photon_rs::transform::SamplingFilter` | Filter enum passed to `resize` | `SamplingFilter` re-export, `RESIZE_FILTER = Lanczos3` |
| `PhotonImage.new` | Build an image from raw RGBA | `PhotonImage::new` (dependency), used by `rotate_quarter_turn` |

## Re-pin delta and proof

- Pinned `photon-wasm-unreadable-build-path.test.ts` passes1/1. It runs Bun mode with a readable WASM copy next to the executable and an `EACCES` error for the baked build path, then verifies successful image resize through the fallback.
- Rust `photon-rs` is statically linked, so its image operations do not read the WASM file and cannot select a fallback path. This is the existing documented backend-loading gap; do not add a runtime WASM loader to imitate a Bun-only deployment mechanism.

## Gaps and discrepancies

- **Gap:** `loadPhoton()` and the WASM `readFileSync` patch have no Rust equivalent. The pinned source returns `null` when the module cannot load, and every caller then returns `null`/omits the image. The Rust port links `photon-rs` directly, so the "backend unavailable" branch is unreachable. The Bun fallback-first behavior is part of this same runtime-loader gap; native image operations continue through the statically linked backend.
- **Discrepancy:** `photon-rs` exposes only panicking decode/encode wrappers (`unwrap()`). The port performs the same `image` crate calls (`load_from_memory`, `to_rgba8`, `DynamicImage::write_to`) and returns `Result`, which reproduces the source's `catch { return null }` behavior instead of aborting the process.
- `encode` failures are typed `PhotonError::Encode` instead of an exception.

## Proof inventory

- Focused cases: 4 (`suite_core_4::photon`).
- Differential: `suite_core_2::differential_image_pipeline` requests `27102`-`27106` (decode/encode through convert, resize, and process paths); it does not exercise the module loader.
- Current-pin Bun loader regression: `test/photon-wasm-unreadable-build-path.test.ts` passes1/1.
- Native focused Photon tests `suite_core_4::photon` pass4/4; current-pin image-pipeline differential `suite_core_2::differential_image_pipeline::image_pipeline_matches_the_pinned_typescript_source` passes1/1. The differential proves image operations, not the runtime WASM loader.
