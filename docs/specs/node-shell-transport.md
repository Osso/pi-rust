# Node shell command transport

Match frozen `agent-core/src/harness/env/nodejs.ts` at `4f9e6f8a4`, including shell-path behavior unguarded on POSIX.

## Requirements

- [x] Normalize slashes and apply native JS lowercase before matching drive-letter Windows
  System32/Sysnative bash.exe paths, including Unicode lowercase mappings.
  Test: `harness_env::legacy_shell_path_matching_selects_stdin_or_argv`.
- [x] Matching paths receive `-s` and command bytes on stdin, without an argv command. All other
  shells receive `-c` plus the command argument.
  Test: `harness_env::legacy_shell_path_matching_selects_stdin_or_argv`.
- [x] Stdin commands permit embedded NUL and encode native text at the Node UTF-8 boundary. Argv
  command validation remains unchanged.
  Test: `harness_env::legacy_shell_stdin_preserves_nul_and_encodes_raw_utf16`.
- [x] Large stdin writes run concurrently with output collection/process lifetime. Ignored pipe
  errors do not become execution failures.
  Test: `harness_env::legacy_shell_large_stdin_runs_with_output_and_ignores_closed_pipe`.
- [x] Child exit closes pending stdin writing even when descendants retain an input descriptor.
  Output descriptors retain their existing EOF settlement semantics.
  Test: `harness_env::legacy_shell_exit_closes_inherited_stdin_but_waits_for_output_eof`.

## Argument rejections

- Typed string file/argv reject empty files and NUL units before exec; validate file first, then argv in index order. Unmatched UTF-16 units without NUL remain valid.
- Preserve TypeError constructor, ERR_INVALID_ARG_VALUE, inspected UTF-16 messages and coded String(error). Cwd/env callers retain their source labels and ordering.
- Shared [argument traceability](../porting/traceability/node-child-process-arguments.md) maps the harness and editor to one validator; invalid JavaScript runtime types remain outside typed Rust inputs.

## Implementation and proof

[Node environment traceability](../porting/traceability/harness-nodejs-env.md).
Native tests in `crates/pi-agent-core/tests/harness_env.rs` use executable fixtures with legacy
shell names on Linux. They verify the actual arguments, input bytes, output and exit status.

## Exclusions

Windows-platform shell discovery, taskkill and Windows path semantics remain explicit approved gaps in AGENTS.md; the unguarded legacy-shell classifier/transport is not excluded.
