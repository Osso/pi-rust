# key-id.ts traceability

Source: `packages/tui/src/key-id.ts` (17 lines at `258073c32`). Rust: `crates/pi-tui/src/key_id.rs`.

| TypeScript item | Rust mapping | Behavioral proof |
|---|---|---|
| `splitKeyId` | private `split_key_id`, used by `parse_key_id` and canonicalization | `matches_literal_plus_and_control_plus_key_ids`; `differential_keys` |
| `canonicalKeyId` | public `canonical_key_id`, re-exported from `pi_tui` | `canonicalizes_key_ids_for_conflict_identity`; `reports_user_binding_conflicts_with_canonical_key_ids` |

`splitKeyId` lowercases IDs, treats the literal `+` as a key, and preserves a final plus when the ID ends in `++` (`ctrl++` means Ctrl+plus). Other IDs split on plus; an empty final key remains empty and does not match.

`canonicalKeyId` orders recognized modifiers as `ctrl`, `shift`, `alt`, `super`; maps `esc` to `escape` and `return` to `enter`; drops unrecognized modifier parts; and retains the final key spelling after lowercasing. `KeybindingsManager` uses canonical IDs only to group user-claimed conflicts. The configured keys returned by `get_keys` remain unchanged.

The package root exports `canonicalKeyId`; it does not export `splitKeyId`. Rust exposes the corresponding public helper as `pi_tui::canonical_key_id` and keeps the splitter private.

Proof: `cargo test -p pi-tui --test keys` passes 33/33; `cargo test -p pi-tui --test suite_core reports_user_binding_conflicts_with_canonical_key_ids` passes 1/1; `differential_keys` passes 1/1 and `differential_keybindings` passes 2/2. Status: done.
