# Node realpath boundary

Shared filesystem authority for the frozen coding-agent tool callers. [Proof map](../porting/traceability/node-fs-errors.md).

## Contract
- [x] Async realpath validates the original UTF-16 path before filesystem IO, using the same string-validation authority as child_process.
- [x] Reject NUL with native TypeError, ERR_INVALID_ARG_VALUE, exact inspected message and coded String(error); do not fabricate errno/syscall/path metadata.
- [x] Encode valid paths only at the OS boundary; decode returned path bytes with Node UTF-8 replacement.
- [x] Preserve OS failures as native Error data: message, negative errno, code, realpath syscall and original API-specific path projection.
- [x] Serialize mutation-queue key resolution and registration in source call order. Only ENOENT/ENOTDIR use the frozen resolved-path key.
- [ ] Read config-root checks share the async authority (native test missing; the oracle test was
  deleted in 5885d8c56).
- [x] ask_architect shares synchronous native lookup; its catch replaces lookup failures with the
  fixed tool message. Test: `session_coordination_tools::ask_architect_rejects_invalid_explicit_project_paths`.

## Boundaries
`realpath_sync_native` models realpathSync.native, not the default JavaScript realpathSync component-by-component lstat walk. The ask_architect caller consumes successful canonical paths and catches every lookup failure. Default sync-walk diagnostics are not claimed by this helper.

Typed string inputs only; Windows filesystem behavior remains the recorded platform gap.

## Proof
- `pi-coding-agent/tests/node_realpath.rs`: nine paths against both actual Node bindings, including aliases, invalid OS bytes, missing/ENOTDIR/ELOOP and raw/long NUL diagnostics; constructor, String(error), values and metadata exact.
- `differential_write_filesystem`: sixteen actual frozen write requests, final contents, modes and root entries.
- `differential_write_queue`: nine actual frozen gated-operation scenarios, including NUL key rejection before pre-abort; a later independent native registration proves the same-file waiter passed async key resolution before releasing the active operation.
- `file_mutation_queue`: queue regressions.
- `node_realpath::shared_realpath_keeps_node_values_and_original_error_identity`: shared realpath
  validation, including NUL with raw UTF-16 and long paths. No native test covers read config-root
  checks or raw UTF-16 NUL rejection across local read, write, edit, ls and grep operations yet.
