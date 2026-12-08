# Codex image generation tool

The bundled `codex-image-generation` extension registers the `image_gen` tool. It generates an image with the OpenAI Responses hosted image generation tool on a logged-in Codex model. [Traceability](../porting/traceability/codex-image-generation.md).

## What it must do

- [x] Trim the prompt; reject an empty prompt with `image_gen prompt is required` before any request.
- [x] Use the current Codex model, else the configured default model, else the first enabled Codex model that has credentials. Without one, fail with the `pi login openai-codex` setup hint.
- [x] Add the hosted `image_generation` tool (`output_format: png`) to the request payload.
- [x] When generation fails after the local deadline expired, report the deadline message. Keep the provider error when the caller aborted. A result that arrives after the deadline is still used.
- [x] Save the decoded image as `image-gen-<16 hex>.png` in the cwd with exclusive create, then return `Generated image: <path>` followed by the image content.
- [x] Fail with `OpenAI hosted image generation returned no image` when the response has no image, or when its base64 data decodes to no bytes. Create no file in both cases.

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_image_generation/mod.rs` — tool definition, model selection, hosted request and file save.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/codex_hosted_tools.rs` — `image_generation_*` tests, including `image_generation_rejects_image_data_that_decodes_to_no_bytes`.

## Out of scope

- Live OpenAI requests. Tests use the `run_generation` seam.
