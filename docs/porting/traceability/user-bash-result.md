# `extensions/user-bash-result.ts` → native `user_bash` dispatch

Source pin: `258073c32`. Source: `packages/coding-agent/src/core/extensions/user-bash-result.ts`; dispatch and interactive fallback behavior are in `extensions/runner.ts` and `modes/interactive/interactive-mode.ts`.

| Source behavior | Native representation | Behavioral proof |
|---|---|---|
| `isUserBashEventResult`: exactly one valid `operations` or `result` branch | `UserBashEventResult` plus validation in `ExtensionRunner::emit_user_bash`; typed `BashOperations` guarantees an `exec` implementation | `native_audit_user_bash_failures_are_reported_without_local_fallback` |
| Result requires string `output`, numeric or undefined `exitCode`, boolean `cancelled` and `truncated`, and optional string `fullOutputPath` | Validate the `JsValue` object before accepting it; absent `exitCode` maps to native `None`/source `undefined` | Same test covers explicit-null rejection and absent-`exitCode` acceptance |
| Handler throws or returns invalid result | Emit `ExtensionError` with event `user_bash`, then return the `HandlerError` from dispatch | Same test captures both reports |
| Interactive handler failure | Return before constructing the Bash component or calling `execute_bash` | Same test uses marker-file shell commands and confirms no local side effect |

## Typed-boundary gap

`JsValue` represents JSON values and has no `Undefined` variant. Native code cannot distinguish a source object with an own `exitCode: undefined` property from one with no `exitCode` property. As approved for this native typed boundary, missing `exitCode` is accepted as the `undefined` case; explicit `null` is rejected. This is a known representation gap, not full own-property parity.

## Proof status

- `user-bash-interactive-green.log`: interactive failure/result test 1/1; marker files stay absent after handler and validation errors, and a missing `exitCode` result is accepted.
- `user-bash-extensions-runner-green.log`: pinned runner differential 1/1.
- `user-bash-example_interactive_shell-green.log`: example shell behavior 4/4.
- `user-bash-example_ssh-green.log`: SSH example behavior 1/1.
- Post-commit `cargo check -p pi-coding-agent` passed. Focused Clippy passed with pre-existing warnings outside the changed lines. Formatting, source inventory, and diff checks passed; see `/tmp/pi-rust-repin2/session-rt4/`.
