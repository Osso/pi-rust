# Codex usage reports

The `codex-usage` extension implements `/usage` reports for Codex accounts, Claude bridge accounts, OpenAI API spend, and supported DeepSeek-pool providers. The frozen source is `packages/coding-agent/extensions/codex-usage/src/`; the current Rust map is in [traceability](../porting/traceability/codex-usage.md).

## What it must do

### Command routing

- [x] Offer `all`, `claude`, `openai`, `deepseek`, and `reset` as argument completions.
- [x] Keep no-argument Codex usage and reset behavior.
- [x] Route `all`, `claude`, and `openai` to their scoped reports before Claude-bridge fallback routing.
- [x] Route `deepseek` to the pool report and preserve the original arguments for other Claude-bridge requests.
- [x] Warn on unknown arguments without reading credentials or sending a report.

### Account reports

- [x] `all` reports Claude and all three Codex accounts, followed by available OpenAI platform spend and the DeepSeek pool table.
- [x] `claude` reports only Claude accounts. `openai` reports the Codex accounts and available OpenAI platform rows.
- [x] Fence each Markdown table. Busy sessions receive the full notification and queue the same message for the next turn.
- [x] Preserve the Codex usage display below 100% when one-decimal rounding would otherwise show 100.0%.
- [x] Keep a reset flow tied to the Codex provider selected before confirmation. Report a consumed reset if the later usage refresh fails, redact the access token from reset-response errors, and expose OAuth refresh failures.

### Provider usage

- [x] Read DeepSeek-pool credentials from stored auth only. Report each provider's usage, balance, login state, or sanitized error without dropping other rows.
- [x] Map OpenCode Go, Open Grove, OpenRouter, DeepSeek, and Command Code windows and balances. Place OpenRouter limits in the reported reset-period column.
- [x] For a DeepSeek balance, prefer USD; when none exists, use the first entry and format its finite balance with two decimal places and its currency. Preserve JavaScript string units in the report.
- [x] Use the shared ISO reset conversion for Command Code monthly periods, including treating epoch-zero resets as not reported.
- [x] Read OpenAI platform account identity with the stored provider key and organization costs with `<agent-dir>/<provider>-admin.key`.
- [x] Split OpenAI cost buckets into UTC today and month totals from one clock reading. Preserve the account label if the costs request fails.

## How it works

- [Usage implementation and proof map](../porting/traceability/codex-usage.md)
- [Native architecture notes](../wiki/systems/codex-usage.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_usage/mod.rs` — command routing, Codex reporting, and shared report formatting.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_usage/bridge.rs` — Claude bridge and account-scope reports.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_usage/deepseek.rs` — DeepSeek-pool readers, mapping, and table formatting.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_usage/openai_platform.rs` — OpenAI platform account and cost readers.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/codex_usage_extension.rs` — command routing, scope reports, reset-provider selection, OAuth refresh failures, redacted reset errors, partial errors, admin-key behavior, busy delivery, and the pinned provider wire oracle.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_usage/deepseek.rs` — provider payload mapping, reset-period columns, epoch-zero resets, UTF-16 spacing, and the formatted pool table.
- `crates/pi-coding-agent-extensions/src/bundled_extensions/codex_usage/openai_platform.rs` — UTC bucket boundaries, the asynchronous midnight clock case, UTF-16 spacing, and platform table formatting.
- `crates/pi-coding-agent/tests/differential_codex_usage.rs` — existing Codex request and report oracle.

## Verification

- [x] **VERIFIED (pinned Node v26.11.1 + Rust):** the provider wire oracle matches request methods, URLs, authorization headers, and report tables for the DeepSeek pool and OpenAI platform readers.
- [x] **VERIFIED (Rust):** all 27 `codex_usage_extension` tests and 5 focused DeepSeek module tests pass. These include the asynchronous UTC-midnight case, reset-provider selection, reset error redaction, and UTF-16 currency text.

## Out of scope

- Live calls to provider APIs. Tests use stored fixture credentials and mock fetch responses.
- Admin-key setup or management. The report reads a key file but does not create or edit it.
