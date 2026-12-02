# terminal-image.ts — re-pin 258073c32

Authority: [source lock](../source-lock.json), `4d836f6c5`, 544 lines. Rust: `crates/pi-tui/src/terminal_image.rs`. Contract/proof: [components](../../specs/tui-components.md), [Q2](../q2-tui-components-proof.md).

| Frozen exports / branches | Rust / proof |
|---|---|
| ImageProtocol, TerminalCapabilities, CellDimensions, ImageDimensions, ImageRenderOptions, ImageCellSize | typed Rust structs/enums; dimensions remain u32 |
| get/setCellDimensions; get/set/resetCapabilitiesCache | process-global mutex state; terminal_image native/differential and Image component tests |
| detectCapabilities; probeTmuxHyperlinks | ordered tmux/screen/Kitty/Ghostty/WezTerm/Rio (approved delta)/Warp/iTerm/WT/VSCode/Alacritty/JetBrains/default matrix; Alacritty recognizes `TERM_PROGRAM`, `TERM` prefix, and `ALACRITTY_WINDOW_ID`; `differential_terminal_image`; private real executable exit0/exit1 probe in `terminal_image::tmux_probe_requires_a_successful_exit` |
| isImageLine | beginning/embedded/very-long/nonimage lines; native plus frozen differential |
| allocateImageId | nondeterministic allocation in the signed 32-bit range 1..=0x7fffffff; not cross-process RNG identity |
| encodeKitty | flags, optional dimensions/id/C=1, empty/single/chunked data; native plus frozen differential |
| deleteKittyImage; deleteAllKittyImages | exact control bytes native/frozen differential; forced redraw regression proves retained IDs are deleted before full clear |
| encodeITerm2 | inline/width/height/name/aspect; JS numeric string formatting including exponent/-0; native/frozen differential |
| calculateImageCellSize; calculateImageRows | width/height floor/clamp/aspect and custom cells; native/frozen differential plus420 Image cases including negative/fractional/nonfinite cell options; f64 calculated cells/metadata |
| getPng/Jpeg/Gif/WebpDimensions; getImageDimensions | all formats, short/invalid buffers, JPEG markers, WebP VP8/VP8L/VP8X; Node ASCII high-bit header masking included in native/frozen differential |
| renderImage | Kitty/iTerm2/no-images, bounds, moveCursor, imageId; iTerm2 height equals the reserved rendered rows; native/frozen differential |
| hyperlink; imageFallback | exact OSC8 and literal filename/MIME/dimensions; fallback never shortens or hyperlinks paths; native/frozen differential and Image fallback regression |

Removed because absent from the pin: metadata/placement/crop registry, deleteAllKittyPlacements, Windows-console capability branch, and path shortening. iTerm2 still uses its width/height fields; `renderImage` now sends the computed row count as `height`. `path_to_file_url` moved to coding-agent render-utils, whose pinned source imports Node's URL helper.

## Representations and approved restrictions

- Cell/image pixel dimensions and image IDs retain the approved u32 boundary. Parent's Q13 clearance expands numeric **cell options and calculated outputs**: ImageOptions, ImageCellSize, RenderedImage and Kitty columns/rows now retain f64, including NaN. Shared JS min/max replace Rust's NaN-dropping min/max. [420-case Image proof](image.md) supersedes the earlier cell-output exclusion; pixel-input restrictions remain unchanged.
- Capability environment snapshot is injectable; production reads process environment. Tests use private process state. Node `Buffer.from(base64)` semantics come from `pi-js-compat`.
- Kitty encoding corpus uses base64 ASCII; UTF16 lone-surrogate inputs are the existing Rust String boundary. Random IDs and native platform/tool environments are not exhaustive differential claims.

## Source discrepancies

- WebP initial `<30` check makes inner VP8L `<25` check unreachable; preserved and tested.
- Node ASCII decoding masks high bits even for invalid image headers; preserved, not tightened.

Mutation evidence: restored iTerm size, wrong filename, dropped GIF/WebP masks, wrong numeric formatter, forced-redraw ID clearing, unsuccessful tmux acceptance are killed by behavioral tests. See Q2 mutation ledger.

## Re-pin 4d836f6c5 delta

Kitty image IDs fit a signed 32-bit integer. `terminal_image::allocate_image_id_stays_in_signed_32_bit_range` checks the generated range; exact random identity is not compared.

## Re-pin e731bb033 delta (2026-11-26)

`calculateImageCellSize` now accepts `optimizeAspectRatio=false` by default. Kitty rendering enables the less-distorted adjacent cell count; iTerm2 keeps the prior ceiling-based reservation. `hyperlink` returns plain text when the URL exceeds 8192 UTF-16 code units. Rust adds the explicit option, chooses the same adjacent count, and applies the limit with `JsString::len`. `differential_terminal_image` covers optimized sizing directly and through Kitty/iTerm2 render cases, plus the long-URL source differential; `terminal_image.rs` covers the UTF-16 threshold. Proof: `terminal_image` passes 36 tests (1 ignored probe entry point), and `differential_terminal_image` passes 1 test. `pi-tui` check/Clippy, fmt check, and inventory pass.

## W97 correction against 0da55c1d3

The common pin has no Rio branch. `37aa4fc50` removed the then-unapproved Rust branch from `d1fee3eca`: outside a multiplexer and without another terminal marker, the pinned detector returns no images, no OSC 8, and true color only with a `COLORTERM` hint.

## Approved Rio delta `d3e64b6bf`

The delta restores the same single `TERM_PROGRAM` branch after WezTerm and before Warp. `terminal_image::detects_known_terminals` checks all three capabilities for Rio. `differential_terminal_image::rio_capabilities_match_the_approved_typescript_delta` checks the common pin's conservative result separately, then compares the Rust detector with the live delta for direct and mixed-case Rio, tmux and screen precedence, an inherited iTerm2 marker, and unknown terminals. See the [live delta proof](../deltas/rio-capabilities.json).
