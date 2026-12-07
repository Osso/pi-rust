# Coding-agent edit tool

Match `coding-agent/src/core/tools/edit.ts` at pinned `e731bb033`, re-pinned from `258073c32`. [Traceability](../porting/traceability/edit.md). The [agent-core Edit record](edit.md) is a separate module.

## Arguments
- [ ] Prepare arbitrary JSON arguments: parse string edits only when the parsed value is an array;
  malformed/non-array strings remain unchanged (native test missing for malformed/non-array strings;
  the oracle test was deleted in 5885d8c56).
- [ ] Append valid legacy oldText/newText after existing edits, drop both legacy keys, preserve all
  other values, UTF-16 and JS key order. Overriding an existing edits property retains its slot
  (native test missing for UTF-16 and key order; the oracle test was deleted in 5885d8c56).
- [x] Validate nonempty edit arrays before path resolution/execution; typed invalid runtime field types remain explicit exclusions, never silent replacements. Native malformed field pairs fail explicitly without editing the file; excluded JavaScript runtime-error text is not modeled.

## Execution
- [x] Match local/injected access/read/write, original path/content units and shared mutation queue.
- [x] Keep queue locked through operation settlement. Access failure catch observes abort first; read/write rejection retains its original ordering.
- [ ] Match access-error code/String(error) selection at the actual catch boundary, including
  original name/code, empty messages/names and failing JSON code coercion (native test missing for
  the complete error matrix; the oracle test was deleted in 5885d8c56).
- [x] Match Node byte decoding, BOM, edit application and generated diff/patch/details in the twenty-one-case default filesystem corpus.
- [x] Match each original line ending outside edited groups. Preserve the original ending immediately after an edited range when its final edit does not consume that ending.
- [x] Join restored line pieces in linear time so edits of large files do not rebuild the growing output once per line.
- [x] Generate the display diff and a patch from stored content, including its BOM, before writing the file.

## Preview and result
- [x] Match renderable-input/args-key rules, pending/stale async requests and invalidation.
- [x] Retain call-preview/result state through the frozen built-in consumers; preserve background selection and matching preview/error suppression.
- [x] Reuse result container, clear stale children and render exact diff/error output in direct result/call mutation history.
- [x] Use zero vertical padding in the edit call header. A settled execution error takes priority over a successful preview.
- [x] Empty primary preview path prevents IO/invalidation even when file_path supplies a display alias.
- [x] Apply preview completion/invalidation on the [owner loop](renderer-owner-completions.md) only after the synchronous render sequence yields.
- [x] Unhandled preview path-resolution rejection reaches the shared process boundary even without a rerender owner; original native error and default exit/stderr match.

## Proof
`edit_write_tools::prepare_arguments_accepts_json_strings_and_legacy_fields` checks valid JSON
array strings and legacy merging. No native test covers the complete fourteen-case preparation
matrix or exact JSON key order. `edit_write_tools::edit_reports_eacces_for_read_only_files` and
`edit_write_tools::edit_reports_the_original_message_for_unknown_access_errors` prove two access
error cases. `custom_operation_errors::filesystem_custom_operations_keep_their_error_text`
checks injected read and write failures. No native test covers the fifteen-case operation-error
matrix, including Error/TypeError branding, arbitrary JSON codes, coercion failure, empty values
and phase-specific abort precedence.
`differential_edit_filesystem` compares twenty-one real-file scenarios, exact results/details, final contents, modes and entries. The 258073c32 re-pin adds mixed LF/CRLF and BOM-inclusive patch tests. The e731bb033 re-pin adds a mixed-range-ending file test and a 5.6 MB large-file edit test with a 10-second bound. `differential_edit_queue` compares nine gated real-file scenarios, pending-operation settlement, same/different-file progress and exact phase-specific abort/error ordering. Eight renderer histories and snapshot/reusable HTML owner controls close preview/result lifecycle; preview tests prove zero vertical padding and error-background precedence. Subprocess rejection proof includes original native error and default exit/stderr.

No new dependencies or write/edit semantic deviation. Native owner executor is the approved explicit binding for the existing UI-loop boundary.
