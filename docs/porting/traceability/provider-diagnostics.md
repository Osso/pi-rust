# Provider diagnostics

Source: current pin `258073c32`, `coding-agent/src/core/provider-diagnostics.ts`, all 129 lines.
Native: `crates/pi-coding-agent-core/src/core/provider_diagnostics.rs`.
[Contract](../../specs/provider-diagnostics.md).

## Export and branch map

| Frozen surface / branch | Native mapping | Behavioral proof |
|---|---|---|
| `ProviderTransport` | `ProviderDiagnosticTransport` plus the three non-`auto` `Transport` variants | `all_supported_transports_and_failure_kinds_are_serialized` |
| `ProviderDiagnosticInput` | Error callbacks use `ProviderDiagnosticEvent`; retry callbacks use `ProviderRetryEvent` plus the SDK timestamp/layer | Typed Rust boundary excludes wrong-typed JavaScript payloads |
| `ProviderDiagnosticModel` | `ModelIdentity` projection of `api`, `provider`, and `id` | `retry_serialization_never_copies_the_reason_or_model_headers` |
| `ProviderDiagnosticContext` | `ProviderDiagnosticContext { session_id: JsString, logical_request_number: u64 }` | `logical_request_numbers_are_one_based_and_independent_of_attempts` |
| SDK `lastDiagnosticRequest` | `ProviderDiagnosticRequest { api, provider, id, context }` retaining only model identity fields | `sdk_provider_diagnostics_session_retry_matches_frozen_sdk` |
| `ProviderDiagnosticsLoggerOptions` | `ProviderDiagnosticsLogger::new(agent_dir, warn)` | File, permission, and warning tests |
| `nonnegativeNumber` | `nonnegative_number` | Invalid negative/nonfinite elapsed, delay, and retry-after values are omitted |
| `positiveInteger` | `positive_integer`, `positive_counter`, `http_status` | Zero, fractional, nonfinite, unsafe, and out-of-range values are omitted |
| `validatedIdentifier` | `validated_identifier`, `validated_identifier_js` | ASCII, length, control, JSON, and secret-sentinel matrix; UTF-16 session-ID length |
| `validatedTransport`, failure-kind set | Exhaustive native enums | Three transports × four failure kinds |
| `serializeRetryFields` | Retry arm of `serialize_retry_record` | Only layer, delay, and an actual fallback transport; `auto` and raw reason are omitted |
| `serializeErrorFields` | `serialize_error_record` | Exact error field set and omission rules |
| `serializeProviderDiagnostic` | `serialize_error_record` / `serialize_retry_record` | Codex-only API gate, safe nonnegative timestamp, exact field order and JSON number text |
| `createProviderDiagnosticsLogger.append` | `append_error` / `append_retry` / `append_session_retry` / `append_record` | Repeated append, private modes, unsupported API, contained I/O failure |

## Persistence and callback proof

- `serialized_records_match_the_pinned_source_in_both_directions` compares the exact Rust JSONL
  string with frozen `serializeProviderDiagnostic`, then parses the Rust line in frozen source and
  compares the parsed value. It covers one error and one provider retry.
- `logger_appends_jsonl_with_restricted_unix_modes` and
  `logger_restores_private_modes_and_appends_repeatedly` prove `logs/provider-diagnostics` mode
  `0700`, `codex.jsonl` mode `0600`, exact appended bytes, and mode restoration.
- `append_failure_warns_once_and_never_escapes`,
  `permission_denied_destination_warns_once_without_leaking_paths`, and
  `unsupported_apis_create_no_directory_or_file` prove contained failures and the fixed warning.
- `wrap_on_diagnostic` logs before invoking the caller callback and preserves both synchronous
  errors and the returned future result. `wrap_on_retry` logs before invoking the optional caller
  callback and preserves its result. The Agent loop supplies the session notifier; see the
  [SDK trace](sdk.md#pin-0da55c1d3-provider-retry-notices-for-summary-requests).
- SDK tests in `crates/pi-coding-agent/tests/sdk.rs` prove two logical request numbers, callback
  preservation, provider-retry metadata without its reason, other-API omission, and unchanged
  provider errors when the log destination is blocked. The tests serialize access to the
  process-global API provider registry.
- `sdk_provider_diagnostics_session_retry_matches_frozen_sdk` runs the pinned SDK through
  `oracle/sdk-provider-diagnostics-oracle.ts` and compares all three normalized JSONL records in
  both directions. It proves `retryLayer: "session"`, next-attempt values `2`/`2`, delay `0`, logical
  request `1`, two provider calls, and preservation of the final sensitive error outside diagnostics.

## Recorded boundaries

- The Rust warning sink is an infallible `Fn(&str)`. A JavaScript warning callback that throws is
  outside that typed boundary; no panic boundary or `catch_unwind` is used.
- Wrong-typed or exotic JavaScript event objects are excluded by the typed Rust core API. Unknown
  fields, raw reasons, prompts, headers, stacks, and nested payloads are never copied.
- Unix mode proof is host-verified. Windows mode behavior remains the repository's platform gap.
- The SDK owns the `auto_retry_start` subscription and latest-request state. The diagnostics module
  owns only record serialization and append behavior; see the [SDK trace](sdk.md#re-pin-258073c32-session-retry-diagnostics).

## Evidence

- `cargo test -p pi-coding-agent-core provider_diagnostics::tests`: 16 passed.
- `cargo test -p pi-coding-agent --test sdk sdk_provider_diagnostics`: 4 passed, including the pinned session-retry comparison.
- The SDK provider-diagnostics test was rerun after narrowing retained request state to `api`, `provider`, `id`, and context. Logs: `/tmp/pi-rust-repin2/settings-perm/provider-diagnostics-tests-identity-final.log` and `provider-diagnostics-sdk-identity-final.log`.
- `cargo clippy -p pi-coding-agent-core --all-targets -- -D warnings` and the matching `pi-coding-agent` command pass after that change.
- Earlier module, SDK, and serializer-oracle logs remain under `/tmp/pi-rust-repin2/settings-perm/provider-*-final.log`.

Bug hunt 2026-11-29: the first append creates `logs` and `logs/provider-diagnostics` with mode 0700, like Node `mkdirSync({recursive, mode})`. Each record and its newline go out in one append write, like `writeFileSync`. Proof: `first_append_creates_private_log_directories_like_node_mkdir_mode`.
