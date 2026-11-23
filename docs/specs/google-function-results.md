# Google function-result conversion

The shared Google API converter turns tool results into GenerateContent `functionResponse` parts. The frozen source is `packages/ai/src/api/google-shared.ts` at the [source lock](../porting/source-lock.json). [Traceability](../porting/traceability/google-shared.md) records request conversion and provider boundaries.

## What it must do

- [ ] Join tool-result text blocks with newlines, then use JavaScript `trim()` only to decide whether text is present. Preserve the original joined text when it is nonblank.
- [ ] Treat whitespace-only text as absent. Use an empty response string when there are no images; use `(see attached image)` when images are present.
- [ ] Keep image parts in the source-selected location: inside `functionResponse.parts` for supported Gemini models, or in a separate user turn otherwise.

## How it works

- [Google shared API traceability](../porting/traceability/google-shared.md)
- [Google GenerateContent stream contract](google-generate-content-stream.md)

## Implementation inventory

- `crates/pi-ai/src/api/google_shared.rs` — joined tool-result text, image selection, and function-response construction.

## Tests asserting this spec

- `crates/pi-ai/tests/google_shared.rs::whitespace_only_tool_result_text_uses_the_empty_or_image_response` — concrete native output for BOM-only text, whitespace with an image, and nonblank text preservation.
- `crates/pi-ai/tests/differential_google_shared.rs::google_tool_result_text_presence_uses_frozen_trim_semantics` — actual-source comparisons for the same request values.
- `oracle/google-shared-oracle.ts` — imports and calls the frozen Google shared module.

## Known gaps (current cycle)

- [ ] Run the new current-source whitespace cases after the implementation commit, then check the contract bullets they prove.

## Out of scope

Tool declaration conversion, provider authentication, request retries, and stream event reduction stay in their linked specifications and traceability pages.
