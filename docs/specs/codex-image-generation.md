# Image generation tool

The bundled `codex-image-generation` extension registers `image_gen`. It generates one PNG per call.

## What it must do

- [x] Trim the prompt; reject an empty prompt with `image_gen prompt is required` before any request.
- [x] When the active provider is `proxy`, use its OpenAI base URL and resolved authentication and headers, regardless of the chat model. For a session model with another API (Claude), take the base URL from the first `openai-completions` or `openai-responses` model of the provider; without one, report an error. This also works in managed projects through the [inference socket](server.md). Send `POST /images/generations` with the prompt, `model: gpt-image-2.6-sunburst`, `size: auto`, `quality: medium` and `output_format: png`. Do not send `response_format`: the API refuses it for this model with 400 `unknown_parameter`. The proxy bills this model to a paid OpenAI account (user decision 2026-12-28): send size and quality explicitly, do not retry, and never change to another model or provider. Read `data[0].b64_json`. Show the reply's `model` in the result, `not reported` when absent, and keep only the reply's `size`, `quality` and `usage` in the result details. Never keep `encrypted_edit_state` or `generation_id`. If `b64_json` is absent, the error lists the key names of the reply item, not the values. A reply that names `gpt-image-2-codex` came from the subscription: report an error and save no file. The Codex subscription ignores another model name and `quality`: on 2026-12-28 requests for `gpt-image-2.6-sunburst` and `quality: high` returned `model: gpt-image-2-codex` and `quality: low`. Before a model change, check `model` in the response; HTTP 200 is no proof. CLIProxyAPI selects the account. Report proxy errors without trying a direct Codex login.
- [x] Otherwise, use the current Codex model, then the configured default Codex model, then the first enabled Codex model with credentials. Without one, show the `pi login openai-codex` setup hint. Add the hosted `image_generation` tool (`output_format: png`) to the Responses request.
- [x] When generation fails after the local deadline expired, report the deadline message. Keep the provider error when the caller aborted. A result that arrives after the deadline is still used.
- [x] Save the decoded image as `image-gen-<16 hex>.png` in the cwd with exclusive create, then return `Generated image: <path>` followed by the image content.
- [x] Fail with `OpenAI hosted image generation returned no image` when the response has no image, or when its base64 data decodes to no bytes. Create no file in both cases.

## Implementation and tests

- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_image_generation/mod.rs` selects the route, sends the request and saves the image.
- `crates/pi-ai/src/api/openai_sdk.rs` sends the Images API request.
- `crates/pi-coding-agent/tests/codex_hosted_tools/` covers proxy HTTP requests, errors, authentication, direct model selection, deadlines and file output. Automated tests do not call live providers.
