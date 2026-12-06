# User Bash result handling

The pinned `packages/coding-agent/src/core/extensions/user-bash-result.ts` at `258073c32` validates results from `user_bash` handlers. This spec records the native contract and points to the [implementation map](../porting/traceability/user-bash-result.md).

## What it must do

- [x] Treat a handler that returns no value as no interception and continue to the next handler or local execution.
- [x] Accept a handler result only when exactly one of `operations` or `result` is present and valid.
- [x] Accept a result with string `output`, numeric or absent `exitCode`, boolean `cancelled` and `truncated`, and an absent or string `fullOutputPath`; reject explicit-null `exitCode`.
- [x] Report a thrown handler error or invalid result as a `user_bash` extension error and stop before interactive local Bash fallback.

## How it works

See the [porting traceability map](../porting/traceability/user-bash-result.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/runner.rs` and `runner/emission.rs` — validate results, report failures, and return handler errors.
- `crates/pi-coding-agent-tools/src/core/extensions/types.rs` — typed `UserBashEventResult` carrier.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs` — stop command handling after a reported routing failure.
- `crates/pi-coding-agent/tests/support/interactive_audit_native.rs` — interactive failure, invalid-result, and missing-`exitCode` behavior.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/extensions.rs::repin_user_bash_rejects_operations_and_result_together`
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::native_audit_user_bash_failures_are_reported_without_local_fallback`

## Known gaps (current cycle)

- None. The approved typed-boundary gap is listed under Out of scope.

## Out of scope

- Raw JavaScript `operations` objects. The native API represents these as a typed `BashOperations` trait object, so malformed or missing `exec` functions are not constructible through that API.
- approved: `JsValue` cannot represent an own property whose value is `undefined`. The native carrier treats missing `exitCode` as the accepted `undefined` case; it cannot distinguish that from a source object with an own `exitCode: undefined` property.
