# `tui/src/paste-control-keys.ts` traceability

Source: `packages/tui/src/paste-control-keys.ts` (13 lines). Rust: `crates/pi-tui/src/paste_control_keys.rs`.

| TypeScript export | Rust item | Tests |
|---|---|---|
| `decodePastedControlKeys(text)` | `decode_pasted_control_keys` | `input::paste_decodes_tmux_controls_and_drops_all_terminal_control_bytes`; editor paste/editing tests |

The source replaces CSI-u `ESC [ <ASCII digits> ; 5 u` for Ctrl+A–Z with the corresponding control unit and leaves unsupported sequences unchanged. Rust scans UTF-16 units and applies the same range mapping. `is_terminal_control_unit` separately identifies C0, DEL, and C1 units for the single-line and prompt paste filters. Large pastes, marker text, and multi-unit editor behavior are covered in `editor_paste`.
