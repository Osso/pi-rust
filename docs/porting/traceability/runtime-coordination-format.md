# Runtime coordination format

Whole-module audit: `packages/coding-agent/src/core/runtime-coordination-format.ts` (60 lines), frozen `0da55c1d3`; [source lock](../source-lock.json). Rust: `crates/pi-coding-agent-storage/src/core/runtime_coordination_format.rs`.

| Frozen symbol / branch | Native mapping and proof |
| --- | --- |
| `SHARED_CHANNEL_RECEIVE_GUIDANCE` | Exact constant, including empty-channel leading separators; scalar differential. |
| `formatRuntimeMailboxPrompt` | `format_runtime_mailbox_prompt`: same/cross-session sender lines, unknown sender/default main agent, absent/empty/remote sender host, empty-body substitution and preservation of nonempty untrimmed bodies; `fromUser: true` returns the body alone without the coordination envelope; frozen differential. |
| `formatSharedChannelPrompt` | `format_shared_channel_prompt`: input ordering, double-newline message separators and guidance suffix; empty/multi-message differential. |
| `formatSharedChannelMessage` | `shared_channel_message`: trimmed body, empty fallback and origin-host-dependent sender suppression; scalar remote/empty host cases. |
| `formatRuntimeMailboxFileReferences` | `format_file_references`: absent/null/empty lists omit the header; populated lists preserve order and append after body. Existing invalid-list/null-reference errors stay explicit. |
| `formatRuntimeMailboxFileReference` | Inline reference formatting in `format_file_references`: optional truthy label plus em dash, then path; labeled/unlabeled/empty-label scalar cases and raw UTF-16 labels/paths. |

Re-pin `78cef9927`: `fromUser: true` returns the text body directly; `suite_core_2 differential_runtime_coordination_format::runtime_coordination_format_matches_the_pinned_typescript_source` now compares the pinned branch.

Re-pin proof: the 15-case `suite_core_2 differential_runtime_coordination_format` passes against the current pin (`/tmp/pi-rust-repin6/agents/78-storage-and-format-green.log`). Earlier proof at 2ef908a3f: 14 cases passed (`/tmp/runtime-services-green-coordination-format.log`) and two `suite_core_3 lossless_coordination_format` cases passed (`/tmp/runtime-services-green-lossless-coordination-format.log`). Warning-mode `cargo clippy -j3 -p pi-coding-agent-storage --lib` exits 0 with no formatter diagnostics (`/tmp/runtime-services-coordination-format-clippy.log`). The oracle loads the unmodified common pin. Existing raw mailbox tests cover sender/recipient/host/body/ref units and the two already-supported invalid-reference errors.

Gap: adversarial/runtime oddities and unpaired units beyond the existing scalar shared-row carriers follow the approved parity exclusions; mailbox text and references retain their lossless carriers.
