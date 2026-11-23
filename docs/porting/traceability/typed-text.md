# `tui/src/typed-text.ts` traceability

Source: `packages/tui/src/typed-text.ts` (15 lines). Rust: `crates/pi-tui/src/typed_text.rs`.

| TypeScript export | Rust item | Tests |
|---|---|---|
| `decodeTypedText(data)` | `decode_typed_text` | `editor_editing` shifted-key tests; `input` printable/control tests; editor history/jump tests |

The helper first delegates to `decodePrintableKey`, which covers Kitty CSI-u and modifyOtherKeys printable forms. Otherwise it returns non-empty plain text only when it contains no C0, DEL, or C1 control unit. Rust uses `JsString` and shares this helper across input, prompt editing, reverse-search, and character-jump handling.
