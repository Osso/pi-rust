# `codex-usage` extension traceability

Source: `packages/coding-agent/extensions/codex-usage/src/index.ts`. Rust:
`crates/pi-coding-agent-extensions/src/bundled_extensions/codex_usage/{mod,bridge}.rs`.

| TypeScript symbol / branch | Rust item | Proof |
|---|---|---|
| `resolveCodexAccountId` / `resolveCodexAccountInfo` | `resolve_codex_account_id`, `resolve_codex_account_info` | differential `token-account`, `token-profile`, `token-missing-account`; behavioral `extracts_account_and_email_claims` |
| `resolveCodexDisplayEmail` (stored email wins) | `resolve_codex_display_email` | differential `display-stored`, `display-claim` |
| `decodeCodexTokenPayload` (`parts.length !== 3` error) | `decode_codex_token_payload` | behavioral invalid-token assertion |
| `mapCodexUsagePayload` (codex + additional limits, credits, reset credits) | `map_codex_usage_payload`, `map_codex_rate_limit`, `map_window`, `map_credits` | differential `map-base`, `map-empty`, `map-additional` |
| `formatCodexUsage` / `formatLimit` / `formatLimitDetails` / `formatWindow` / `formatPercent` / `formatResetTime` / `formatCredits` | `format_codex_usage` and helpers | differential `format-identity`, `format-anonymous`; behavioral exact-text test |
| `getArgumentCompletions` (`reset` prefix, null when none) | `argument_completions` | differential `completions-*`; behavioral test |
| `usage` command (`reset`, invalid args, read usage) | `handle_usage_command` | differential `command-*` |
| `readCodexUsage` (provider token, account info, GET, JSON) | `read_codex_usage` | differential `command-usage`, `command-failed`, `command-empty-body` |
| `resolveCodexProviderId` (model api `openai-codex-responses` else default) | `resolve_codex_provider_id` | differential `command-gc-provider` |
| `readCodexAccessToken` (provider-scoped lookup; throw on OAuth refresh failure) | `read_codex_access_token_for_provider` | differential `command-missing-login`; `usage_reports_oauth_refresh_failure_instead_of_missing_login` |
| `createCodexHeaders` | `create_codex_headers` | differential request headers |
| `readJsonResponse` (status error, empty body `{}`) | `read_json_response` | differential `command-failed`, `command-empty-body` |
| `resetCodexUsageAndSendResult` (provider-stable confirmation, consume, refresh failure report) | `reset_codex_usage_and_send_result`, `read_post_reset_usage` | differential `reset-declined`, `reset-no-credit`, `reset-success`; `reset_keeps_the_provider_selected_before_confirmation`; `reset_reports_consumption_when_usage_refresh_fails_and_redacts_token` |
| `consumeCodexUsageResetCredit` (provider-scoped token, UUID request id, POST; redact response errors) | `consume_codex_usage_reset_credit`, `redact_codex_token` | differential `reset-success` request; `reset_redacts_token_from_consumption_response_error` |
| `formatResetResponse` | `format_reset_response` | behavioral `formats_reset_responses` |
| `sendCodexUsageMessage` (`customType: "codex-usage"`, `display: true`) | `send_codex_usage_message` | differential messages |

## Shared helpers

- `pi_ai::request::read_body_text` implements `Response#text` (UTF-8 lossy).
- `pi_js_compat::date::utc_date_fields` implements `getUTC*` for `formatResetTime`.
- `pi_js_compat::number::js_number_value` is used by the loop extension; this
  module serializes numeric fields through the existing `number::serialize`
  helpers.

## Discrepancies / gaps

- `crypto.randomUUID()` is `pi_ai::utils::uuid::random_uuid()`; both are random
  UUIDv4 values and are normalized in the differential.
- HTTP goes through `pi_ai::request::Fetch`. Explicit test or embedding overrides
  stay fixed; the [default follows the dispatcher per request](http-dispatcher.md#bundled-extension-requests).

## Q18 missing reset-credit DRIFT

Observed RED at c9cf6ea1: `differential_codex_usage` case `map-empty` returned Rust `resetCreditsAvailable: 0`, frozen TS `null` (`codex-fixtures-green.log`). Frozen `extensions/codex-usage/src/index.ts:73,121` explicitly retains `number | null`; line 131 defaults only display and line 498 defaults reset eligibility. Parent approved correction on 2026-10-22. Rust now retains `Option<f64>` and applies zero only at those consuming branches; the existing map/format/reset differential remains the behavioral proof. Focused GREEN pending.

Q18 follow-up: null-credit fix 668639e0 passes differential cases 0–10, then case 11 `completions-empty` is RED (Rust reset only vs frozen all+reset). Frozen lines 142–146 and 161–164 now drive completions/help text. `/usage all` remains a re-pin gap: frozen lines 208–297 require synchronously mutable request objects containing asynchronous accounts/handled fields; Rust `core/extensions/types.rs:2989–3001` accepts immutable JSON and `core/event_bus.rs:7,17–19` supplies only `Fn(&Value)`. Parent owns that contract change; no bus deviation implemented.

Focused result at 80ea6e39: native `codex_usage_extension` 13/13 PASS; unchanged differential matches cases 0–12 (including map-empty and completions-empty), then stops at case 13 command-usage because the oracle context lacks `modelRegistry.authStorage` required by frozen lines 552–557. This is oracle-ingress, not evidence of a usage-read production mismatch. `/usage all` remains independently blocked as documented above. Evidence: `codex-completions-green.log`.

Oracle-ingress resolved: the oracle command context now uses frozen `AuthStorage.inMemory` with the same OAuth credential the Rust harness installs (frozen lines 541–560 `authStorage.get/has/getApiKey`) and `isIdle: () => true` (line `sendCodexUsageReport`), replacing the old-pin `getApiKeyForProvider` stub. `differential_codex_usage` now matches every case including 13 `command-usage` onward (`codex-usage-authstorage.log`). `/usage all` remains a gap pending the bridge-request decision.

## Frozen bridge requests (approved native claim API, 2026-10-22)

Supersedes the bridge blocker above. Frozen lines 149–166 route trimmed `all` first, then forward **original** args when the active model provider is `claude-bridge`; literal `claude` is not a special subcommand. `bridge.rs` ports `readClaudeAccountRows`, `formatClaudeAccountRow`, window/identity validation, `sanitizeUsageText`, `dispatchClaudeUsageRequest`, and the all-account table. Native request listeners synchronously assign `EventRequest.response`; command context travels as a native `Arc<dyn Any + Send + Sync>` rather than serialized JSON. This is the approved deviation, not a TypeScript loader or generic RPC API. Unclaimed status and notification strings are unchanged. Handler errors use existing event-bus reporting, not future rejection.

| Branch | Proof |
|---|---|
| Unclaimed accounts; malformed array; rejected future | `differential_claude_usage_bridge`: `all-unclaimed`, `all-malformed`, `all-rejected` |
| Account label/selection, sanitization, null windows, Central summer/winter resets | `all-accounts`, `all-long-control` |
| Invalid identity/window/date/entry; empty array | `all-malformed-entries`, `all-empty` |
| Claimed/unclaimed command, original whitespace/unknown args, rejected handled, all-first routing | `claude-*` fixtures |
| Fan-out, last assignment, listener failures, unsubscribe, native context and raw UTF-16 | `event_bus` request tests |

Oracle uses frozen `AuthStorage.inMemory`, `isIdle: () => true`, and native fixture listeners assigning promises before emit returns. No network or live provider is used.

`differential_claude_bridge_raw_utf16` sends native `JsValue` fixtures to tsx and the Rust listener: unpaired units in account labels, rejected errors, forwarded args and handled rejection; sanitization slices an astral pair at unit 300, preserving its high unit. No serde scalar or replacement projection participates.

### Stored Codex identity and date edges

`ModelRuntime::read_stored_credential` delegates to the existing backing credential store, without the runtime API-key overlay or a parallel metadata copy. `readCodexAccountRow` checks that stored read instead of `list_credentials`, preserving frozen `AuthStorage.has`: runtime-only credentials are not logged-in all-account rows. `readCodexUsage` prefers nonempty stored OAuth `email` over the JWT claim; empty/null metadata retains the claim. `differential_usage_all_codex_credentials` covers all three Codex providers, active selection, stored/empty/null email and runtime-only credentials. Parent authorized this minimal accessor on 2026-10-22.

`all-date-*` covers years 0000/0001/0099 and normalized February overflow/fractional seconds; Central labels use Intl numeric year-of-era (not padded ISO years). Fixture listeners yield once before resolving to prove the claimed future is awaited.

`all-codex-error-redaction` reproduces frozen `readCodexUsage`'s catch boundary: every literal occurrence of the access token is redacted before account-row sanitization and 300-unit clipping. RED showed repeated raw JWTs; Rust now applies the frozen replace-all operation after obtaining the token, preserving pre-token login errors unchanged.

## Whole-module re-pin audit (2026-10-25)

Compared all exports and helpers with frozen `4f9e6f8a4c0065d81b10e7177b28d5082f0bc30d`: token/identity, mapping, formatters, routing/completion, read/reset HTTP, busy reports, all-account bridge and sanitization/date/table helpers. The prior bridge blockers above remain historical and are superseded by the approved claim API section.

Re-pin corrections: HTTP JSON, plan names, rate labels and credit balances stay in existing `JsValue`/`JsString` carriers through mapping and reports; no scalar replacement projection. Missing/nonfinite usage percentages produce absent windows instead of invented 0%. Empty email/account/limit-name/balance formatting follows frozen truthiness; an empty metered feature stays an empty mapped name. Read/reset reports share the all-report busy path: notify now, enqueue with nextTurn. Real HTTP-body seam tests and frozen helper cases reproduce each mismatch before fixing it.

Proof: [lane ledger](../bundled-ext-b-proof.md). Auth lookup now calls `authStorage.getApiKey(..., includeFallback:false)` exactly, instead of the registry fallback accessor. The isolated environment-key regression fails before this fix and passes after it. Gap: adversarial wrong-type JSON, runtime-only crypto absence, OS faults and numeric extremes use the approved parity exclusions.

## Re-pin `258073c32` usage scopes and provider reports

| Pinned source | Rust item | Behavioral proof |
|---|---|---|
| `account-usage.ts::isUsageScope` and `handleUsageAccounts` | `bridge::UsageScope`, `bridge::handle_usage_accounts` | `usage_claude_scope_sends_the_scoped_account_report_without_provider_reads`, `usage_all_orders_fenced_account_platform_and_deepseek_sections` |
| `account-usage.ts::readAccountRows` / Claude request and row validation | `bridge::read_claude_account_rows`, `format_claude_account_row`, `parse_claude_window`, `dispatch_claude_usage_request` | existing frozen Claude bridge cases and scoped report tests |
| `account-usage.ts::formatAccountReport` / `sendUsageReport` | `bridge::format_account_report`, `send_usage_sections_report`, `send_usage_report` | exact fenced section order, busy notification and next-turn delivery in `usage_all_orders_fenced_account_platform_and_deepseek_sections` |
| `deepseek-usage.ts` payload mappers | `deepseek::{map_opencode_go_usage,map_open_grove_usage,map_openrouter_usage,map_deepseek_balance,map_command_code_usage,iso_epoch_seconds}` | module tests cover windows, reset columns, monthly allowance, USD/non-USD balances, UTF-16 currency, epoch-zero resets, and missing values |
| `deepseek-usage.ts::readDeepseekRows` / report | `deepseek::{read_deepseek_rows,format_deepseek_usage}` | `usage_deepseek_reads_each_pool_provider_and_keeps_partial_errors`, `usage_deepseek_marks_missing_credentials_without_fetching` |
| `openai-platform-usage.ts::readOpenAiPlatformRows` / `sumOpenAiSpend` | `openai_platform::{read_openai_platform_rows,sum_openai_spend}` | `usage_openai_scope_reads_account_and_admin_keys_for_platform_spend`, missing-admin and costs-failure tests, UTC bucket unit test |
| `usage-shared.ts` scope labels, reset/percent formatting, error sanitization | `bridge` report helpers, `format_percent`, `deepseek` and `openai_platform` formatters | complete 22-test `codex_usage_extension` filter and module mapper tests |
| `index.ts` command registration and routing | `codex_usage_extension`, `handle_usage_command`, `argument_completions` | usage completions, scope routes, bridge routing, reset and unknown-argument tests |

The Rust tests use stored fixture credentials, temporary model/admin-key files,
and mock fetch responses. They assert URLs, headers, rows, error isolation and
report order without live providers. `cargo clippy -p pi-coding-agent-extensions --all-targets --no-deps -- -D warnings` passes. The dependency-inclusive command is blocked by an unrelated `pi-ai` `result_large_err` warning in `api/openai_codex_responses.rs`; this lane does not change that code.

## Whole-module re-pin audit (2026-11-25)

Compared every export and helper in `deepseek-usage.ts` and
`openai-platform-usage.ts` with frozen `258073c32c31095f6c887f64585f3820893aa130`.
The rows are new files because the pinned refactor moved this logic out of
`index.ts`; the Rust modules retain the moved behavior and the later fixes.

| Pinned behavior | Rust item | Behavioral proof |
|---|---|---|
| OpenRouter `limit_reset` selects day/week/month; missing defaults to week; null/unknown selects no column | `deepseek::map_openrouter_usage` | `maps_openrouter_limit_period_and_remaining_credits` covers weekly, monthly, daily, null and zero-limit inputs |
| Epoch-zero ISO resets are not reported | `deepseek::iso_epoch_seconds` | Open Grove and OpenRouter epoch-zero assertions |
| Command Code org query, parallel billing reads, `since` query and payload mapping | `deepseek::read_command_code_usage`, `command_code_summary_query`, `map_command_code_usage` | `usage_deepseek_reads_each_pool_provider_and_keeps_partial_errors`; provider wire oracle |
| Six pool readers, stored-auth check, no fallback key, isolated row errors | `deepseek::read_deepseek_rows`, `read_provider_api_key`, `read_provider_usage` | missing-credential and partial-error extension tests; provider wire oracle |
| OpenAI platform provider discovery and `<agent-dir>/<provider>-admin.key` | `openai_platform::openai_platform_providers`, `read_optional_text` | platform scope and missing-admin-key tests; provider wire oracle |
| Account email survives later admin-key/cost failures | `openai_platform::read_openai_platform_row` | `usage_openai_missing_admin_key_keeps_account_email_and_skips_costs`, `usage_openai_cost_failure_keeps_the_account_email` |
| One clock reading before the costs request supplies both UTC boundaries | `openai_platform::read_openai_spend` | `uses_one_clock_reading_when_the_costs_response_crosses_midnight_utc` advances a fake clock inside the mock fetch and asserts `$3.00` today / `$15.00` month |
| USD-only cost sums, numeric/string amounts, finite values and 31 daily buckets | `openai_platform::read_openai_cost_buckets`, `sum_openai_spend`, `sum_cost_amounts` | UTC bucket unit test; platform scope and wire-oracle request assertions |
| Fixed-width tables use JavaScript UTF-16 lengths and `padEnd` | `deepseek::format_deepseek_usage`, `openai_platform::format_openai_platform_report` | exact-spacing tests with an astral provider ID |
| Tuple cell lists from the `noUncheckedIndexedAccess` change | both column formatters | Rust `[JsString; 6]` and `[JsString; 5]` parameters |

Re-pin corrections found by this audit: provider column widths now count UTF-16
code units instead of UTF-8 bytes, and the spend reader takes its clock at the
single frozen boundary so the asynchronous midnight case is testable without
changing the public extension API.

**VERIFIED (pinned Node v26.11.1 + Rust):**
`differential_new_usage_provider_requests_and_tables_match_frozen` passes 1/1
and matches request methods, URLs, authorization headers, and both rendered
tables against the frozen modules. The full `codex_usage_extension` filter passes
23/23, and the focused `codex_usage` library filter passes 9/9. Evidence logs:
`/tmp/pi-rust-repin2/codex-usage/provider-wire-oracle-node-26.11.1.log`,
`usage-extension-tests.log`, and `extension-unit-tests.log`.

`usage_human_fields_match_frozen_utf16_in_both_directions` compares native mapping to TS output, deserializes the TS value, then sends the native serialized DTO to TS formatting and compares exact raw-unit text. Five current frozen differentials pass.

Recorded parity exclusions remain: adversarial wrong-type JSON, runtime-only
crypto absence, OS/runtime fault shapes, invalid UTF-8 admin-key files, and
numeric/date extremes. No live provider or live user state is used.

## Current-pin `e731bb033` deltas (2026-11-26)

| Pinned behavior | Rust item | Behavioral proof |
|---|---|---|
| Keep the selected provider stable while reset confirmation is open | `reset_codex_usage_and_send_result`, `consume_codex_usage_reset_credit`, `read_post_reset_usage` | `reset_keeps_the_provider_selected_before_confirmation` changes the active model during confirmation and checks all three request credentials |
| Show OAuth refresh rejection instead of converting it to a missing-login result | `read_codex_access_token_for_provider` | `usage_reports_oauth_refresh_failure_instead_of_missing_login` |
| Redact the access token in reset response errors; retain the consumed-reset message when the post-reset usage read fails | `redact_codex_token`, `read_post_reset_usage` | `reset_redacts_token_from_consumption_response_error`, `reset_reports_consumption_when_usage_refresh_fails_and_redacts_token` |
| Prefer a USD balance, otherwise format the first DeepSeek balance with its currency; preserve UTF-16 units | `deepseek::map_deepseek_balance`, `DeepseekUsageData.balance` | `maps_deepseek_usd_balance_and_formats_unreported_cells` |
| Use the shared ISO reset conversion for Command Code monthly periods | `deepseek::map_command_code_usage`, `iso_epoch_seconds` | `maps_command_code_windows_monthly_allowance_and_balance` checks epoch zero |

**VERIFIED (pinned diff + Rust tests):** These corrections match the frozen
`codex-usage.ts` and `deepseek-usage.ts` changes between `258073c32` and
`e731bb033`. The `codex_usage_extension` filter passes 27/27 tests, and the
focused DeepSeek module filter passes 5/5. Proof uses fixture credentials and
mock fetch responses; no live provider is called.

Delta audit 2026-11-29: a token payload that is not a JSON object reports `Invalid OpenAI Codex access token` (6f49cd6ab). Proof: `codex_token_payload_rejects_non_object_json`.

Bug hunt 2026-11-29: (1) OpenRouter key/credits and Command Code credits/subscription reads fail fast like `Promise.all` (`try_join!`). Proof: `usage_deepseek_reports_a_failed_openrouter_key_request_without_waiting_for_credits`. (2) The admin key file is read with lossy UTF-8 decoding and JS `trim()` (removing U+FEFF), and other read failures use the Node `readFile` text. Proof: `usage_openai_scope_reads_account_and_admin_keys_for_platform_spend` (BOM key).
- Bug-hunt fix (w39): an empty Command Code `org.id` sends no `orgId` selector (JS truthiness). Test `usage_deepseek_omits_an_empty_command_code_org_id`.

## Current pin `0da55c1d3`: Command Code error status

`deepseek-usage.ts::readCommandCodeUsage` checks `response.ok` before reading JSON;
`deepseek::parse_usage_response` now reports that status without reading the error
body. Other pool providers still read their error bodies for details.
`usage_deepseek_reports_command_code_status_without_waiting_for_the_error_body`
keeps a local 503 response body incomplete and checks the Command Code report row.
