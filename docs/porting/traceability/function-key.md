# Function-key sequences

Pinned source: `packages/tui/src/function-key.ts` added at `258073c32` (39 lines). Its behavior is integrated into `crates/pi-tui/src/keys.rs`; it has no separate public Rust API.

| Pinned behavior | Rust path | Behavioral test |
|---|---|---|
| Map Kitty functional codepoints 57364–57375 to F1–F12 names | `format_function_key_name`, `format_parsed_key` | `parses_all_function_key_codes_and_tilde_encodings` |
| Parse F1–F4 CSI final letters and F1–F12 tilde codes, with modifiers | `parse_function_key_sequence`, `parse_kitty_sequence` | `parses_all_function_key_codes_and_tilde_encodings`, `parses_and_matches_modified_function_key_sequences` |
| Match modified function keys through Kitty sequences and preserve legacy forms | `matches_ascii_key`, `matches_kitty_sequence` | `parses_and_matches_modified_function_key_sequences`, legacy function key tests |
| Detect repeat/release suffixes for F1, F2, and F4 | `is_key_repeat`, `is_key_release` | `recognizes_function_key_repeat_and_release_events` |

Source `parseFunctionKeySequence` also returns an event tag. Rust uses the raw event suffix in `is_key_repeat`/`is_key_release`; the source's stored `_lastEventType` is not read. This slice adds no dependency or public API. Proof: `cargo test -p pi-tui --test keys` passes 26/26 and `cargo clippy -p pi-tui --all-targets -- -D warnings` passes. Status: done.
