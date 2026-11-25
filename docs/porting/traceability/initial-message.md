# Coding-agent initial message traceability

Pinned source: `packages/coding-agent/src/cli/initial-message.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Rust: `crates/pi-coding-agent/src/cli/initial_message.rs`.

## Current-pin behavior

**VERIFIED (pinned source diff):** The first CLI message is converted with `String(...)` and removed from `parsed.messages`; the assembled parts use a conditional newline. Add `\n` before the next part only when the accumulated text is nonempty and does not already end in `\n`.

**VERIFIED (Rust input type):** `Args.messages` already contains Rust strings, so the new `String(...)` call has no additional runtime conversion for CLI input. Rust keeps the source part order: stdin, nonempty `@file` text, then the first CLI message.

The Rust port now uses a `JsString` reduction with the same separator rule. It preserves empty-input behavior (`None` for no parts), removes only the first CLI message, returns images only when nonempty, and retains UTF-16 code units in assembled text.

| TypeScript behavior | Rust proof location |
|---|---|
| Include stdin when present; skip empty `fileText`; append the first CLI message and remove it from `parsed.messages` | `build_initial_message`; `merges_piped_stdin_with_the_first_cli_message_into_one_prompt`, `separates_trimmed_stdin_from_the_first_cli_message`, `combines_stdin_file_text_and_first_cli_message_in_one_prompt` |
| Insert a newline only when accumulated text is nonempty and lacks a trailing newline | `build_initial_message`; `separates_trimmed_stdin_from_the_first_cli_message`; the existing newline-terminated stdin/file test proves no duplicate separator |
| Return no message for no parts and return images only when nonempty | `empty_inputs_produce_no_message_and_keep_images_optional` |
| Preserve unpaired UTF-16 units in file text | `file_text_lone_surrogates_reach_the_initial_prompt_unchanged` |

## Test evidence

**VERIFIED (Node v26.11.1):** The pinned `test/initial-message.test.ts` suite passes 5/5 (`/tmp/pi-rust-repin2/cli/logs/initial-message-source-node-26.11.1.log`).

The Rust test `separates_trimmed_stdin_from_the_first_cli_message` covers the missing-trailing-newline boundary and first-message shift. **VERIFIED (Rust):** `cargo test -p pi-coding-agent --test suite_core_3 initial_message:: -- --nocapture` passes 6/6 (`/tmp/pi-rust-repin2/cli/logs/initial-message-targeted-current-pin.log`).

## Discrepancies

The current-pin separator delta is implemented. No other runtime discrepancy was found in the audited module.
