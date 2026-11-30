# Ask-secret: current-pin module audit

Source: `coding-agent/extensions/ask-secret/src/index.ts` at [4f9e6f8a4](../source-lock.json).
Native: `crates/pi-coding-agent-extensions/src/bundled_extensions/ask_secret.rs`.

## Exports

| Frozen symbol | Native mapping | Behavioral proof |
|---|---|---|
| default extension / `createAskSecretToolDefinition` | `ask_secret_extension` / `create_ask_secret_tool_definition` | Exact registration/schema and tool results in `bundled_extensions_tools::ask_secret_matches_typescript`; default-process registration also compares |
| `AskSecretBrowserField`, `AskSecretProvisionRequest`, `AskSecretProvisioner` | Same typed records; ordered `Vec<JsString>` values | Frozen/native callback request, prompts and values; real default argv/stdin captures |
| `AskSecretRenameFile`, `AskSecretToolOptions` | Native rename/provision callback seams | Actual rename plus injected failed rename; no legacy selector-interface path |
| `AskSecretDetails` | Optional path/record and status, omitted when absent | Exact serialized success/cancelled/unavailable results |

## Realistic branches

| Frozen branch | Proof |
|---|---|
| Exactly one of file/browser shapes, paired required fields, string/field validation | 14 concrete source/native validation requests in `ask_secret_validation_and_masked_cancellation_match_frozen` |
| TUI requirement, ordered browser fields, password-only masking, cancellation at either field | Exact source/native UI/result/callback traces |
| File write, UTF-8 bytes plus newline, new 0700 parents and 0600 file | Real source/native writes, byte/mode comparison, no remaining temporary paths |
| Existing file replacement | `ask_secret_atomic_overwrite_matches_frozen`: restore original bytes/0644 before native write, compare replacement/0600 |
| Reject symlink/non-regular destination before UI | Source/native refusal and unchanged existing bytes |
| File cancellation/pre-abort | No parent directory or file created; exact result/error and dialog signal options |
| Rename failure | Source/native injected rename error, unchanged original file and no temporary artifacts |
| Default browser process | `ask_secret_process`: private fake authsudo, actual frozen/native default provisioners, exact argv and raw JSON stdin; success, exit 7, running abort and pre-abort |
| Default-process UTF-16 values | Unmatched secret unit survives as exact JSON escape bytes through actual child stdin |
| Running abort | RED found native kill-on-drop SIGKILL; native now sends SIGTERM and waits for closure, checked by the real fake process signal handler |
| Missing executable | `ask_secret_process::missing_provisioner_reports_the_frozen_failure` compares current TypeScript and Rust errors and verifies neither `authsudo` child starts |

The process fixture never invokes a live broker. Missing-executable proof uses
a private PATH containing only node. The other cases shadow authsudo with the
fixture executable. Only child probes carry `#[ignore]`, and their parent tests
invoke them. Frozen source remains unchanged.

## Proof and boundaries

REDs: old registration/schema mismatch; file request rejected for missing record;
default-process abort failed to invoke SIGTERM handler. Expanded persistence/UI
matrices exposed a test recorder omission: it discarded signal/timeout dialog
options. The recorder now preserves present fields, with AbortSignal's actual
JSON representation `{}`; comparisons remain exact.

Final runtime logs: `/tmp/triage-final-suite_extensions-ask-secret.log` and
`/tmp/triage-final-ask_secret_process-ask-secret.log`. The earlier process
`red2` log proves SIGKILL drift; `triage-ask-secret-process-final.log` records
the earlier source crash before the `e731bb033` source change; this historical crash is not the current behavior.
Revisions and invalidation: `/tmp/repin-baseline-triage-ledger.md`.

- **VERIFIED (current frozen source + private-process test):** missing `authsudo` returns `Secrets Broker provisioning failed` in TypeScript and Rust; neither provisioning child starts. `ask_secret_process` passes both active tests.
- gap: Wrong-typed/exotic JSON, close/combined-cleanup OS faults and independent scheduling races follow the project parity exclusions; ordinary validation, persistence and process failures stay explicit.

Owned callback arguments follow the existing native-owned-value approval; JS
mutation-through-retained callback references is not a separate native API.

## Re-pin `e731bb033` audit (2026-11-26)

**VERIFIED (frozen source diff + private-process test):** `258073c32` → `e731bb033` changes browser provisioning to await stdin writing and child exit together with `Promise.all`. A missing-`authsudo` child error maps to `Secrets Broker provisioning failed`, matching Rust's synchronous spawn failure mapping. `missing_provisioner_reports_the_frozen_failure` passes with the exact error and confirms that neither `authsudo` child starts. The `ask_secret_process` target passes 2/2 active tests; its child probe remains intentionally ignored and runs from its parent test.

## Final checkpoint evidence

At `0929b3053` (includes requested parent `561184afa`), the five tool/UI/file
matrix tests and both default-process/crash tests pass; the ignored probe is
invoked by its parent. Warning-mode clippy for the changed modules reports zero
changed-line warnings. Two needless borrows in the new process fixture were
removed; its final focused warning-mode clippy also exits 0 with zero fixture
warnings (`/tmp/triage-secret-process-warning-final.jsonl`).
The earlier `-D warnings` attempts are not green evidence: they stopped on
pre-existing unrelated diagnostics. No warnings were suppressed. Automated
readability CLI was unavailable; manual audit found no deep nesting or opaque
state transitions. Longer functions are flat schema/command construction and
single-lifetime I/O orchestration, not additional domain abstractions.

## Re-pin 293fea626 (5a1081110)
`execute_ask_secret` accepts `hasUI && (mode == tui || mode == rpc)` after request validation. Unavailable text now says “interactive TUI or RPC session”. Password/file input retains `secret: true`; other browser fields omit it. `repin5_ask_secret_accepts_rpc_with_ui_and_masks_passwords` uses a private provisioner and file; `repin5_rpc_ask_secret_masked_request_and_transcript_match_frozen` exercises actual RPC request/response and file/transcript boundaries.

Bug hunt 2026-11-29: `--fields-json` is the frozen `JSON.stringify(request.fields)` of the caller field objects, keeping their key order. Proof: `default_secret_process_protocol_failure_and_abort_match_frozen` (second field in name/selector/type order).
