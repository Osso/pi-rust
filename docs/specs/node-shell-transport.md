# Node shell command transport

Match frozen `agent-core/src/harness/env/nodejs.ts` at `4f9e6f8a4`, including shell-path behavior unguarded on POSIX.

## Requirements

- [ ] Normalize slashes and apply native JS lowercase before matching drive-letter Windows
  System32/Sysnative bash.exe paths, including Unicode lowercase mappings
  (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] Matching paths receive `-s` and command bytes on stdin, without an argv command. All other
  shells receive `-c` plus the command argument
  (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] Stdin commands permit embedded NUL and encode native text at the Node UTF-8 boundary. Argv
  command validation remains unchanged (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] Large stdin writes run concurrently with output collection/process lifetime; source-ignored
  pipe errors do not become execution failures (native test missing; the oracle test was deleted in 5885d8c56).
- [ ] Child exit closes pending stdin writing even when descendants retain an input descriptor.
  Output descriptors retain their existing EOF settlement semantics
  (native test missing; the oracle test was deleted in 5885d8c56).

## Argument rejections

- Typed string file/argv reject empty files and NUL units before exec; validate file first, then argv in index order. Unmatched UTF-16 units without NUL remain valid.
- Preserve TypeError constructor, ERR_INVALID_ARG_VALUE, inspected UTF-16 messages and coded String(error). Cwd/env callers retain their source labels and ordering.
- Shared [argument traceability](../porting/traceability/node-child-process-arguments.md) maps the harness and editor to one validator; invalid JavaScript runtime types remain outside typed Rust inputs.

## Implementation and proof

[Node environment traceability](../porting/traceability/harness-nodejs-env.md).
The Node environment has no native test yet for the legacy shell process matrix: System32/Sysnative/
Unicode drive normalization, ordinary/raw/NUL/large commands, early pipe closure, inherited stdin
after exit and nonmatching argv control.

## Exclusions

Windows-platform shell discovery, taskkill and Windows path semantics remain explicit approved gaps in AGENTS.md; the unguarded legacy-shell classifier/transport is not excluded.
