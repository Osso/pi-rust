# resident-session.ts

Pinned source: `packages/coding-agent/src/core/resident-session.ts` at `258073c32`, re-pinned from `4f9e6f8a4`. Rust: `crates/pi-coding-agent-storage/src/core/resident_session.rs`. [Contract](../../specs/resident-session.md).

| Export / branch | Rust proof |
|---|---|
| `ResidentRole`; `isResidentSession` exact IDs and complete slash/backslash path segments | Existing `repin_session_storage` listing matrix; both roles and separator forms are covered. |
| `prepareResidentSessionFile`: recursive directory creation, regular canonical/suffixed candidates, UTF-16 latest-file order, no transcript creation | `source_native_reciprocal_file_and_metadata_snapshots_match_common_pin`; source-created trees and native-created trees are read across runtimes. |
| Live null-agent listener: process liveness, `.jsonl` path, existing parent, real-path directory identity, retained basename returned under configured directory spelling | `source_native_live_listener_snapshots_match_common_pin`; `live_resident_is_kept_when_agent_directory_uses_a_symlink_alias` proves the caller's symlink alias remains in the returned path and preserves the live transcript. |
| Dead/non-Pi listener exclusion, missing-only metadata cleanup, exact live-path exemption | `source_native_owned_child_snapshots_match_common_pin`; `independent_selection_unicode_relative_types_and_paired_liveness`. |
| Metadata removal before unlink, filesystem errors, invalid database propagation | `actual_source_filesystem_errors_and_metadata_before_unlink_order`; `invalid_control_database_propagates_after_mkdir_before_file_deletion`. |
| NUL path argument validation and exact UTF-16 error units | `nul_path_shared_argument_validation_boundary_is_explicit`. |

All Rust oracles use the common `source-lock.json` checkout. There is no resident-specific delta selection or fallback. The previous 42-row discrepancy artifact records the pre-re-pin baseline only; it is not current-pin proof.

## Platform and limits

Preparation is Unix-only; Windows preparation remains a gap. Filesystem proof ran on Linux, not macOS. Adversarial and unusual OS fault shapes follow the exclusions in [AGENTS.md](../../../AGENTS.md). Tests use temporary directories and private control databases; they do not use live providers or user state.
