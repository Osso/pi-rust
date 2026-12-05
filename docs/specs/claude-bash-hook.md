# Claude Bash hook reviewer

The bundled reviewer runs the configured Claude hook for reviewable Bash and Pyrun commands. See [traceability](../porting/traceability/claude-bash-hook.md).

## What it must do

- [x] Review only non-empty `bash` commands and `pyrun_eval` code.
- [x] Send the JSON input, tool name, and current working directory to the hook.
- [x] Map allow, ask, deny, block, malformed, and unknown hook output to reviewer results.
- [x] Return `Unavailable` when the hook is missing or gives no usable output.
- [x] Enforce the hook timeout, send SIGTERM, and retain a reaper until the child closes.
- [x] Ignore a broken stdin pipe and use the child output and close result to decide the review.

## How it works

- [Hook implementation and proof map](../porting/traceability/claude-bash-hook.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/claude_bash_hook/mod.rs` — hook process, request mapping, and reviewer registration.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/claude_bash_hook_extension.rs` — reviewer mapping, timeout, missing hook, and process behavior.
- `crates/pi-coding-agent/tests/claude_bash_hook_extension.rs::hook_uses_child_decision_when_stdin_pipe_breaks`: real child closes stdin before returning an allow decision.

## Out of scope

No live hook or approval UI is used. Other OS/runtime fault shapes follow the shared parity exclusions.
