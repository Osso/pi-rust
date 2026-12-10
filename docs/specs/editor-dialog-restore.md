# Editor dialog restoration

Restore the editor container and focus after a dialog closes. [Traceability](../porting/traceability/editor-dialog-restore.md) maps the helper and consumers.

## What it must do

- [x] Capture editor-container children and focus; restore those exact references/order and focus, including absent focus, then request rendering.
- [x] Repeated restoration retains changes to original child objects, including unmatched UTF-16 content.
- [x] Extension dialogs restore the pre-dialog slot before resolving; non-overlay custom components restore saved editor text and slot on close/asynchronous failure.

## How it works

- [Source mapping](../porting/traceability/editor-dialog-restore.md)

## Implementation inventory

- `src/modes/interactive/editor_dialog_restore.rs`: captured restoration callback.
- `src/modes/interactive/interactive_mode.rs`: dialog/custom-component lifecycle consumers.

## Tests asserting this spec

- `interactive_mode::ui_tests::renderer_and_footer::editor_dialog_restore_preserves_mutated_children_and_absent_focus`: repeated restoration, exact UTF-16 child frames, restored focus (including no focus), and terminal repaint.
- `interactive_mode::ui_tests::coordination_and_relocation::extension_dialog_restores_previous_editor_children_and_focus`: actual nested input lifecycle.
- Existing extension select/custom component tests cover normal restoration, overlay and factory-error ordering.

## Known gaps (current cycle)

None for the restoration helper.

## Out of scope

Whole dialog abort/disposal and interactive-mode re-pin remain separate Q13 scope.
