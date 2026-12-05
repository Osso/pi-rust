# AppliedEditsResult

The result record of exact/fuzzy edit application in the coding-agent edit tool.

## What it must do

- [x] `pi_coding_agent::core::tools::edit_primitives::AppliedEditsResult` has public mutable fields `base_content`, `new_content` and `affected_line_groups: Vec<AffectedLineGroup>`, and derives `Debug`.
- [x] Each `AffectedLineGroup` has zero-based `start_line`, exclusive `end_line`, `edited_content` in the matching space, and `preserves_final_ending`. The edit tool uses the groups to keep original line endings outside the changed lines.

## Implementation inventory

- `crates/pi-coding-agent-tool-support/src/core/tools/edit_primitives.rs` — the record and `apply_edits_to_normalized_content`, which returns it.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/agent_core_applied_edits_result.rs` — field values, Unicode/control strings, public mutation and `Debug`.
