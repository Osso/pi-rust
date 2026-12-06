# UI-local extension forms and overlays

Native factories cross the extension/UI request boundary; their returned components remain on the owning UI thread. Source contracts: pinned `packages/tui/src/tui.ts:266–286,770–862`, `packages/coding-agent/src/modes/interactive/interactive-mode.ts:3457–3535`, and `examples/extensions/{question,questionnaire}.ts`. [Traceability](../porting/traceability/core-ui-overlay.md) records implementation and proof.

## What it must do

- [x] Custom factories return a UI-local future through one completion/mount path. Capture editor text before invoking the factory; mount only after fulfillment. Pending factories leave editor focus/content visible. Async rejection restores saved editor text/focus only for non-overlays, then rejects with its message.
- [x] Rejection settles `custom()` but does not mark the component closed: a retained first Done still closes/restores the editor or hides the top overlay; later Done calls do nothing.
- [x] Done before future settlement wins over late fulfillment/rejection: never mount, deliver a handle, dispose an unmounted component, or restore editor text twice. The factory future still runs to settlement.
- [x] Overlay unfocus distinguishes omitted target (restore prior eligible focus), explicit native `ComponentRef` target, and explicit null (clear focus); unfocused handles do not alter focus.
- [x] A synchronous custom-factory error rejects `custom()` unchanged, without mounting, focus/editor restoration, or disposal. If the factory calls `done` before failing, that first result wins.
- [x] Factory-created components may own the existing `Rc`-based Editor without unsafe thread traits or a new thread-local registry. Render-only TUI requests remain usable by Send timers.
- [x] Nested overlays preserve options, keyboard routing, passive focus, hide/restore, and native handle focus queries.
- [x] Overlay `custom()` delivers its handle immediately after mounting, once per invocation; non-overlay and synchronously completed factories do not deliver one.
- [x] A UI-local component callback can retain the handle and hide/restore it from a later local timer. The local callback precedes the optional shared options callback when both are supplied.
- [x] Editor input in question and questionnaire forms keeps unmatched UTF-16 units in answers and frames, as [compatibility](compatibility.md) requires; no U+FFFD projection applies.
- [x] Question forms preserve selection bounds, inline Editor input, blank/back/cancel behavior, result details, renderers, wrapped ANSI output, and source cache invalidation.
- [x] Questionnaire forms preserve single/multiple navigation, defaults, insertion-ordered answer replacement, partial cancellation, custom/blank answers, summaries, and renderers on tested normal paths.
- [x] User-approved post-pin optionless questionnaires keep index 0 on Down, ignore Enter without changing frames or answers, and still cancel on Escape.

## How it works

- [Ownership, API/source map, and proof matrix](../porting/traceability/core-ui-overlay.md).

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/extensions/types.rs`: UI-local component/Done/handle contracts; nested overlay method and local handle callback.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/extension_ui_context.rs`: native TUI adapter and custom lifecycle.
- `crates/pi-coding-agent/examples/extensions/forms.rs`: existing Editor integration and shared form wrapping.
- `crates/pi-coding-agent/examples/extensions/question.rs`: opt-in question registration, form, and renderers.
- `crates/pi-coding-agent/examples/extensions/questionnaire.rs`: opt-in questionnaire registration, form, and renderers.

## Tests asserting this spec

- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs` (`extension_ui_*`): factory settlement/early Done, retained Done after rejection, explicit and omitted unfocus targets, synchronous errors, local editor, nested overlay focus/routing/options, handle callbacks and timer hide/restore.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests_overlay.rs::extension_ui_render_handle_can_request_redraw_from_another_thread` — a forced render request sent from another thread repaints the unchanged terminal frame.
- `crates/pi-coding-agent/tests/extension_example_forms.rs::gap_interactive_question_bounds_blank_back_custom_and_cancel` — bounded movement, blank and cancelled editor, custom answer details, wrapped/cached frames and renderers.
- `crates/pi-coding-agent/tests/extension_example_forms.rs::gap_interactive_questionnaire_answer_order_and_summary` — defaults, tab navigation, blank custom answer, replacement order, partial cancellation and result renderer.
- `crates/pi-coding-agent/tests/extension_example_forms.rs::{question_preserves_unmatched_utf16_in_custom_answer_and_frame,questionnaire_preserves_unmatched_utf16_in_custom_answer_and_frame}` — the raw D800 unit reaches the answer and the frame.
- `crates/pi-coding-agent/tests/extension_example_forms.rs::empty_questionnaire_options_do_not_select_and_escape_cancels` — existing optionless frame equality, no-op Enter and cancelled result.

## Historical integration evidence

- [x] Editor recursion for width-2 graphemes at layout width 1 is fixed: an overwide grapheme forms its own chunk ([post-pin fix](../porting/traceability/editor.md#overwide-graphemes-post-pin-fix); `pi-tui::editor_wide_wrap`, 3/3).

## Out of scope

- Porting the thirteen `overlay-qa-tests.ts` commands; this slice supplies their previously missing core operations.
- Dynamic TypeScript extension loading, model/provider calls, deployment, or live Pi configuration.
- Invalid JavaScript runtime input types beyond the approved typed-native boundary.
