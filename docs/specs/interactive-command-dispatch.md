# Interactive command dispatch

Interactive input distinguishes commands from literal prompts. [Traceability](../porting/traceability/interactive-mode.md).

## What it must do

- [x] Builtins that accept no arguments consume only the exact trimmed command. An extra argument is forwarded unchanged to normal input handling, not executed as that builtin.
- [x] For a built-in name followed by ECMAScript whitespace, replace only the first separator with one ASCII space before dispatch. Leave unknown slash-prefixed text unchanged.
- [x] Only `/model`, `/export`, `/import`, `/cd`, `/name`, `/compact`, and `/login` accept arguments at this dispatcher.
- [x] `/help`, `/thinking`, `/theme`, and `/daxnuts` have no special interactive dispatch; forwarding them does not imply that later session validation accepts them.
- [x] Autocomplete omits prompt templates named by a built-in command or a resolved extension invocation; a suffixed extension alias remains available beside a same-named built-in.
- [x] Forwarded input does not create another session or mutate the current session identity.
- [x] The original 19-input sequence retains 18 accepted user inputs and then reports the unknown-command rejection for `/arminsayshi extra`; forwarding is not input loss.

## How it works

- [Frozen branch/proof map](../porting/traceability/interactive-mode.md#exact-command-dispatch)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/slash_commands.rs`: built-in name/separator normalization.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode.rs`: submit routing and builtin handlers.

## Tests asserting this spec

- `interactive_mode::ui_tests::session_commands::builtin_command_separators_normalize_before_dispatch_and_keep_history_raw`: real `/name` dispatch from a newline-separated submission, raw history preservation, and unchanged unknown-command input.
- `suite_core_5::slash_commands::builtin_separator_normalization_matches_frozen_whitespace_and_name_rules`: newline, tab, FEFF, multiline arguments, and unchanged non-built-in/path text.
- `interactive_mode::ui_tests::renderer_and_footer::unsupported_builtin_arguments_and_old_aliases_are_literal_prompts`: native submission forwards the exact inputs and preserves session identity.
- `interactive_mode::ui_tests::renderer_and_footer::literal_command_sequence_accepts_eighteen_then_rejects_unknown_command`: original 19-input sequence through session prompt validation; asserts every accepted prefix, error frame and session identity.
- `interactive_mode::ui_tests::editor_input_and_autocomplete::autocomplete_hides_templates_taken_by_extension_commands_and_keeps_aliases`: autocomplete collision and alias behavior.

## Known gaps (current cycle)

None in this bounded dispatch/validation slice.

## Out of scope

- Handler-specific UI behavior and session-level unknown-command validation have separate contracts; forwarding is not successful model submission.
