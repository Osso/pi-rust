# Provider diagnostics

Match `coding-agent/src/core/provider-diagnostics.ts` at `258073c32`.
[Module map](../porting/traceability/provider-diagnostics.md).

## Contract

- [x] Emit diagnostics only for `openai-codex-responses`.
- [x] Accept error and provider-retry metadata through typed callbacks. Copy only the frozen
  fields; never copy raw errors, reasons, prompts, tools, headers, stacks, or nested payloads.
- [x] Require a safe nonnegative integer timestamp and a positive safe-integer logical request
  number. Omit invalid optional numbers, HTTP statuses outside 100–599, unknown transports, and
  unknown failure kinds.
- [x] Accept only bounded ASCII identifiers. Reject controls, whitespace, JSON, and secret
  sentinels. Preserve JavaScript UTF-16 length at the session-ID boundary.
- [x] Serialize the exact frozen field order and JSON number text. Retry records contain only
  layer, delay, and an actual fallback transport; `auto` is omitted.
- [x] Append to `<agentDir>/logs/provider-diagnostics/codex.jsonl`. On Unix, keep the directory at
  `0700` and the file at `0600`, including after an external mode change.
- [x] Contain every serialization or I/O failure. Warn once with exactly
  `Provider diagnostics could not be written.` and never expose the path or underlying error.
- [x] Preserve caller diagnostic and retry callbacks, including synchronous errors and returned
  future results. Logging must not change the provider outcome.
- [x] Use one logical request number per SDK request, independent of provider attempt numbers.
- [x] Record SDK session retries from the latest request model and context. The record uses
  `retryLayer: "session"`, `attempt + 1`, `maxAttempts + 1`, and the reported delay. It excludes the
  retry error and does not change request count or the final provider error.

## Session retry consumer

The SDK keeps the latest provider request model and diagnostic context. Its `auto_retry_start`
subscription appends the session retry record through `append_session_retry`.
`sdk::sdk_provider_diagnostics_record_session_retry_between_provider_errors` checks the persisted
records.

## Proof

- Native tests in `crates/pi-coding-agent-core/src/core/provider_diagnostics/tests.rs` cover
  error/retry serialization for every transport and failure kind, validation, sanitization, file
  bytes/modes, repeated append, contained failures, and callback preservation.
- SDK integration tests cover request correlation, provider retries, other APIs, and blocked log
  destinations without live providers or user state.
- The session-retry integration test checks the `error`, `retry`, `error` records, the session
  retry fields (`retryLayer: "session"`, attempt 2 of 2, delay 0, logical request 1), two provider
  calls and an unchanged final error containing the original sensitive text; neither the prompt nor
  that error is copied to diagnostics.
