# Interactive input actions

Frozen `interactive-mode.ts` defines these visible input results:

- Ctrl+C clears the editor unless the previous Ctrl+C was less than 500ms ago. Only that shorter interval requests shutdown. Update the remembered press time after successful clearing.
- Thinking visibility toggles its saved setting, rebuilds restored messages, and updates the live assistant tail without discarding it, including thinking received while hidden (`ui_tests::compaction_display::showing_thinking_reveals_a_delta_received_while_hidden`). Report `Thinking blocks: hidden` or `Thinking blocks: visible`.
- Thinking-level cycling mutates the currently viewed session. In a child view, it must not change the main session.
- Queue restoration clears session and compaction queues. Restore session steering followed by compaction steering, then session follow-ups followed by compaction follow-ups. Join queued input before current editor input with double newlines; omit whitespace-only combined sections without trimming retained text.
- Dequeue reports `No queued messages to restore`, `Restored 1 queued message to editor`, or `Restored N queued messages to editor`. Clear the pending-message display even when no queued input remains.
- Tree selection compares the selected entry with the current session leaf when the user activates it. If the leaf moved while the selector was open, navigate to the selected entry instead of reporting `Already at this point` from the stale opening leaf.
- In `/tree`, the configured backward-character deletion key (including Shift+Backspace by default) removes the last whole grapheme from the search query, preserving the preceding UTF-16 text. A successful deletion clears folds and reapplies the filter; an empty query is unchanged. While the label editor is active, it receives the key instead of the search query.
- `/tree` rows render control characters in message previews, summaries, tool-call text, labels and titles as spaces, so transcript text cannot send terminal control sequences (`interactive_components_c::tree_selector_blanks_control_characters_in_previews_and_labels`).
- `/fork` user-message rows render control characters, including line breaks, as spaces (`components::user_message_selector_blanks_control_characters`).
- `/fork` shows at most ten messages and fewer on short terminals (three rows per message, 15 rows kept for the header, borders and footer), so the selected message stays on screen after wrapping (QA r82; `components::user_message_selector_fits_the_terminal_with_the_selection_visible`). Known limit: the list always keeps one message and sizes itself only when `/fork` opens, so below about 18 rows, or after the terminal shrinks while `/fork` is open, the selection can scroll off (verifier, 2026-12-08), like other dialogs at 8 rows.
- (QA r139 F4) `/fork` and RPC `get_fork_messages` list only user messages: coordination notices (job and mailbox messages, the same messages that `hideCoordinationMessages` hides) are not listed. User-typed and RPC prompts stay in the list (`agent_session_runtime_mailbox::tree_navigation::fork_list_omits_job_notices`).

## Escape and compaction delivery

Escape first cancels a summary edit, selected child turn or Supervisor review. Otherwise it interrupts streaming with preserved queued input, aborts running bash, or clears bash-mode text. When queued input exists, interrupting resubmits it as one new user message with the editor draft appended after a blank line, and clears the editor (QA r114; `interactive_audit_native` combined-submission test). Without queued input, nonempty ordinary editor input stays unchanged. Two presses on an empty editor within 500 ms use the configured tree/fork action; `none` does nothing. Bash-mode changes refresh the editor border after the editor callback releases its borrow. Branch-summary cleanup removes only its loader, so a compaction status that appears while navigation is pending remains visible.

Compaction queue delivery preserves extension-command ordering and steering/follow-up mode. The first ordinary prompt starts without blocking delivery of later queued messages. Retry turns receive queued messages through the matching session queue API. Report each per-entry failure and continue with adjacent queued messages. A prompt failure before preflight acceptance does not restore the batch. A prompt failure after acceptance clears the session queue, restores the original compaction input and previews, and reports `Failed to send queued message(s): REASON` with correct singular/plural spelling.

The frozen mode stores Output padding but omits that argument when constructing message components, so its visible padding remains the component default1. Keep that frozen behavior; do not rebuild existing chat when this setting changes. Component-level explicit padding APIs remain unchanged.

## Bash and manual compaction

Bash input invokes `user_bash` interception before execution. Replacement results render and record through the session authority; custom operations reach normal execution. Output streams into the active component. Idle executions appear in chat; streaming executions remain pending until normal input flushes them to chat. While a command runs, both its indicator and a warning for a second Bash submission name the configured `app.interrupt` key. Completion keeps queued-message previews intact and refreshes the footer only when idle and included in context.

Manual compaction clears the old working status and relies on compaction events for its normal display. Only an error after a saved compaction is reported again by the command handler. Global interrupt respects focused dialog cancellation and key releases, and cancels a Supervisor review even when the editor does not handle Escape itself.

## Prepared messages

Normal main-loop submission uses the trimmed editor value, while selected-child steering keeps its submitted-text authority. Show provisional input with its sending indicator until preparation/message-start replaces or confirms it. Duplicate-turn guard messages stay hidden. A pending compaction summary edit takes precedence over selected-child steering. Empty live assistant failures complete pending tool rows with `Error`.

## Follow-up submission

Alt+Enter reads expanded, trimmed editor text and ignores empty input. During compaction, extension commands execute immediately and other text queues as follow-up input. During streaming, submit through the session prompt API with follow-up behavior and show prompt failures. While idle, use the installed editor submit callback, not the session follow-up queue; clear the editor only if that callback exists. Custom editors inherit the default submit callback.

Proof compares actual frozen/native modes, saved and live assistant content, complete UTF-16 frames at widths25/120, editor text, pending previews and settings. The Ctrl+C case uses two actual presses750ms apart. The live Bash-warning path is covered by `ui_tests::session_commands::running_bash_warning_uses_the_interrupt_key_text`; the live tree case is covered by `ui_tests::tree_navigation::tree_selection_uses_the_leaf_after_a_response_finishes` in `interactive_mode.rs`. Other editor/submission/cancellation paths remain under audit.
