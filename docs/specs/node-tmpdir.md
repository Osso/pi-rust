# POSIX Node temporary directory

Port Node v26.11.1 `os.tmpdir()` for frozen `node:os` consumers. Reference: `lib/os.js::tmpdir()` and its POSIX `getTempDir` binding. [Authority and proof map](../porting/traceability/node-os.md).

## What it must do

- [x] Read the shared process environment with priority `TMPDIR || TMP || TEMP || '/tmp'`; empty values do not win.
- [x] Strip exactly one final slash from non-root values, preserving `/`, relative paths, backslashes and Unicode text.
- [x] Executor and output-accumulator spill paths use this authority and observe environment mutations; accumulator defaults are queried at first spill and remain fixed after close.
- [x] The two additionally assigned consumers query this authority: harness temporary directories/files (frozen `harness/env/nodejs.ts:548`) and wrapper full-output paths (frozen `tool-definition-wrapper.ts:21`).
- [x] Assigned interactive/clipboard consumers query the same authority at use time: PowerShell staging, clipboard-image staging, share export and the inline external editor lifecycle.

## How it works

- [Shared Node OS authority](../porting/traceability/node-os.md).

## Implementation inventory

- `crates/pi-js-compat/src/node_os.rs`: shared POSIX query.
- `crates/pi-coding-agent-tools/src/core/bash_executor.rs`: executor spill-path consumer.
- `crates/pi-coding-agent-tool-support/src/core/tools/output_accumulator.rs`: accumulator spill-path consumer.
- `crates/pi-agent-core/src/harness/env/nodejs/fs_ops.rs`: temporary-directory/file base (`create_temp_dir`).
- `crates/pi-coding-agent-tools/src/core/tools/tool_definition_wrapper.rs`: full-output spill base.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/differential_bash_executor_spill.rs::executor_spill_uses_mutable_tmpdir_priority` — asserts spill root and full bytes under mutated environment.
- `crates/pi-coding-agent/tests/output_accumulator.rs::accumulator_spill_reads_tmpdir_at_first_spill_and_keeps_path_after_close` — asserts lazy root selection and path stability after close.
- `crates/pi-agent-core/tests/differential_node_env.rs::harness_temporary_paths_read_environment_at_use_time` — checks directory and file roots and file bytes after environment mutation.
- `crates/pi-coding-agent/tests/lossless_tool_output_spill.rs::wrapper_spill_reads_mutable_tmpdir_priority` — asserts reported spill path, root and full bytes.

- `crates/pi-js-compat/tests/node_tmpdir.rs`: eleven environment cases with fixed expected paths (values recorded from Node v26), including `/`, `//`, `///`, relative, Unicode and backslash values.
- `crates/pi-coding-agent/tests/differential_bash_executor_spill.rs`: real spill paths under mutable environment priorities.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::interactive_temp_consumers_use_changed_tmpdir` — child probes for PowerShell, image clipboard, local-session share export and external editor establish the changed TMP root at use time, actual bytes, and cleanup. Shared `node_tmpdir.rs` above covers the environment priority and trailing-slash cases independently.

## Historical evidence

The deleted comparison test (5885d8c56) also checked image-only paste with a text clipboard. That case did not stage an image or assert a temporary directory; it does not support this spec.

## Out of scope

Windows temp-directory semantics; this authority is explicitly POSIX. This consumer extension changes temporary roots only, not clipboard naming/tool failure behavior or the share lifecycle; their module audits remain separate.
