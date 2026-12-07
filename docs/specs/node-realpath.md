# Node realpath boundary

Shared filesystem lookup for coding-agent tools. [Proof map](../porting/traceability/node-fs-errors.md).

## Contract
- [x] Async realpath validates the original UTF-16 path before filesystem IO, using the same string-validation authority as child_process.
- [x] Reject NUL with native TypeError, ERR_INVALID_ARG_VALUE, exact inspected message and coded String(error); do not fabricate errno/syscall/path metadata.
- [x] Encode valid paths only at the OS boundary; decode returned path bytes with Node UTF-8 replacement.
- [x] Preserve OS failures as native Error data: message, negative errno, code, realpath syscall and original API-specific path projection.
- [x] Canonical aliases use the same queue, and operations on the same file do not overlap.
- [x] Serialize key resolution and registration in call order. Only ENOENT and ENOTDIR use the
  resolved-path key.
- [x] Read config-root checks share the async authority.
  Test: `read_tool::config_root_reads_use_canonical_paths_and_reject_escapes_before_access`.
- [x] ask_architect shares synchronous native lookup; its catch replaces lookup failures with the
  fixed tool message. Test: `session_coordination_tools::ask_architect_rejects_invalid_explicit_project_paths`.

## Boundaries
`realpath_sync_native` models realpathSync.native, not the default JavaScript realpathSync component-by-component lstat walk. The ask_architect caller consumes successful canonical paths and catches every lookup failure. Default sync-walk diagnostics are not claimed by this helper.

Typed string inputs only; Windows filesystem behavior remains the recorded platform gap.

## Proof
- `crates/pi-coding-agent/tests/node_realpath.rs::shared_realpath_keeps_path_values_and_original_error_identity`
  checks both lookup forms with aliases, invalid OS bytes, lookup errors, and raw UTF-16 and long
  NUL paths. It checks returned paths and native error data.
- `crates/pi-coding-agent/tests/edit_write_tools.rs::writes_file_contents_and_creates_parent_directories`
  checks final contents and parent creation, not the full write filesystem corpus.
- `crates/pi-coding-agent/tests/file_mutation_queue.rs::uses_the_same_queue_for_symlink_aliases`
  checks alias serialization. `crates/pi-coding-agent/tests/file_mutation_queue.rs::serializes_operations_for_the_same_file`
  checks same-file order and lack of overlap. No native write-queue test checks NUL rejection
  before pre-abort.
- `crates/pi-coding-agent/tests/file_mutation_queue.rs::queue_later_validation_waits_for_earlier_key_resolution`
  holds a filesystem lookup and checks that a later NUL path cannot return before it.
- `crates/pi-coding-agent/tests/file_mutation_queue.rs::queue_only_admits_missing_and_not_a_directory_paths_after_lookup_errors`
  checks admission after ENOENT and ENOTDIR and rejection after ELOOP and invalid path input.
- `read_tool::config_root_reads_use_canonical_paths_and_reject_escapes_before_access`: checks symlink
  aliases, escapes, missing paths, and raw UTF-16 NUL diagnostics. No native test covers raw UTF-16
  NUL rejection across all local read, write, edit, ls and grep operations yet.
