# Node realpath boundary

Shared filesystem authority for the frozen coding-agent tool callers. [Proof map](../porting/traceability/node-fs-errors.md).

## Contract
- [x] Async realpath validates the original UTF-16 path before filesystem IO, using the same string-validation authority as child_process.
- [x] Reject NUL with native TypeError, ERR_INVALID_ARG_VALUE, exact inspected message and coded String(error); do not fabricate errno/syscall/path metadata.
- [x] Encode valid paths only at the OS boundary; decode returned path bytes with Node UTF-8 replacement.
- [x] Preserve OS failures as native Error data: message, negative errno, code, realpath syscall and original API-specific path projection.
- [x] Serialize mutation-queue key resolution and registration in source call order. Only ENOENT/ENOTDIR use the frozen resolved-path key.
- [x] Read config-root checks share the async authority.
  Test: `read_tool::config_root_reads_use_canonical_paths_and_reject_escapes_before_access`.
- [x] ask_architect shares synchronous native lookup; its catch replaces lookup failures with the
  fixed tool message. Test: `session_coordination_tools::ask_architect_rejects_invalid_explicit_project_paths`.

## Boundaries
`realpath_sync_native` models realpathSync.native, not the default JavaScript realpathSync component-by-component lstat walk. The ask_architect caller consumes successful canonical paths and catches every lookup failure. Default sync-walk diagnostics are not claimed by this helper.

Typed string inputs only; Windows filesystem behavior remains the recorded platform gap.

## Proof
- `pi-coding-agent/tests/node_realpath.rs`: nine paths with literal expected results for the async and sync calls, including aliases, invalid OS bytes, missing/ENOTDIR/ELOOP and raw/long NUL diagnostics; constructor, String(error), values and metadata exact.
- `differential_write_filesystem`: sixteen actual frozen write requests, final contents, modes and root entries.
- `differential_write_queue`: nine actual frozen gated-operation scenarios, including NUL key rejection before pre-abort; a later independent native registration proves the same-file waiter passed async key resolution before releasing the active operation.
- `file_mutation_queue`: queue regressions.
- `node_realpath::shared_realpath_keeps_path_values_and_original_error_identity`: shared realpath
  validation, including NUL with raw UTF-16 and long paths.
- `read_tool::config_root_reads_use_canonical_paths_and_reject_escapes_before_access`: checks symlink
  aliases, escapes, missing paths, and raw UTF-16 NUL diagnostics. No native test covers raw UTF-16
  NUL rejection across all local read, write, edit, ls and grep operations yet.
