# `codex-image-generation` extension traceability

Source: `packages/coding-agent/extensions/codex-image-generation/src/index.ts` at `258073c32` (re-pin delta from `4f9e6f8a4`).
Rust: `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_image_generation/mod.rs`.

| TypeScript symbol / branch | Rust item | Proof |
|---|---|---|
| `default` factory (`image_gen` tool only) | `codex_image_generation_extension`, `register` | `codex_hosted_tools.rs::image_generation_registers_tool_without_payload_handler` |
| `createImageGenerationToolDefinition` metadata | `create_image_generation_tool_definition` | differential `image-metadata`; behavioral registration test |
| `isOpenAIHostedImageGenerationModel` (`CODEX_PROVIDERS`) | `is_openai_hosted_image_generation_model` | differential `image-model-*` |
| `resolveImageGenerationModel` (current Codex model; otherwise configured default then enabled refs against authenticated candidates; exact setup hint) | `resolve_image_generation_model`, `configured_image_model_references` | behavioral configured-default/enabled tests; no-match differential case |
| `executeImageGeneration` (prompt trim, resolved model, auth, timeout) | `execute_image_generation` | differential `image-execute*`; behavioral tests |
| `runImageGenerationWithTimeout` (`AbortSignal.any`; deadline error wins over a provider's generic abort unless the caller signal aborted) | `execute_image_generation`, `hosted_deadline::spawn_deadline` | `differential_codex_hosted_abort`; behavioral `image_generation_reports_timeout_after_provider_generic_abort` |
| `runHostedImageGeneration` (`streamSimple`, hosted payload, error/aborted, image extraction) | `run_hosted_image_generation` | default tool path; payload transform differential |
| `addImageGenerationToolToPayload` | `add_image_generation_tool_to_payload` | differential `image-payload-*` |
| `saveGeneratedImage` (`image-gen-<hex>.png`, `wx` flag, base64 decode) | `save_generated_image` | differential `image-execute`; behavioral file-content test |
| `formatTimeout` | `hosted_deadline::format_timeout` | custom timeout reason message in actual-module differential |

## Discrepancies / gaps

- The generated file name uses 8 OS-random bytes in hex, matching
  `randomBytes(8).toString("hex")`; differential output substitutes the random
  name.
- Common-pin reason/lifetime proof: `differential_codex_hosted_abort` imports the actual module. Nine cases compare custom timeout Error, default/caller native Error/raw-value reasons, pre-abort (worker still invoked, unlike web search), cleared timer and retained caller forwarding after worker failure. `hosted-abort-reasons-red.log` → `hosted-abort-reasons-green.log`. Shared `hosted_deadline.rs` uses synchronous AbortSignal.any and clears only the timer after completion. Fractional/negative/nonfinite timeout options remain unported (`u64`), not covered by this bounded proof.
- `ImageGenerationToolOptions::{run_generation, timeout_ms}` are test seams.

## Whole-module re-pin audit (2026-11-24)

All symbols and branches were compared with the pinned source, including the configured-model resolver: current Codex model short-circuit; default reference before enabled refs; authenticated registry candidates filtered to the three Codex providers; exact no-match setup hint. Exact UTF-16 carriers remain in prompt, payload and results. Hosted tools use scripted worker seams, never live providers.

Common-pin proof: frozen helper/execute differential, behavioral image tests, and actual-module abort/lifetime differential; see [lane ledger](../bundled-ext-b-proof.md). Re-pin proof: the e731bb033 delta reports the exact timeout message when the provider rejects generically after the local deadline, but preserves the provider error when the caller signal aborted. `image_generation_reports_timeout_after_provider_generic_abort` covers that failure; `codex_hosted_tools::image_generation_prefers_the_configured_default_codex_model`, `codex_hosted_tools::image_generation_uses_the_first_enabled_codex_model_when_default_is_other_provider`, and `differential_codex_hosted_tools::differential_codex_hosted_tools` cover selection and payload behavior. The Node oracle now supplies `getAvailable: () => []` for its no-configured-model fixture, matching the real extension-context API. Gap: pathological JSON shapes, fractional/extreme timers, entropy and OS faults follow the approved user-observable parity policy. Default hosted network integration is not exercised against live services.

Image file naming, exclusive-create mode, base64 bytes and returned text/image order remain exact (random path normalized by the oracle).
