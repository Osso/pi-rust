# Project trust

Project trust controls whether project-local resources can run without user review. The source implementation is `packages/coding-agent/src/core/trust-manager.ts`; see the [traceability map](../porting/traceability/trust-manager.md).

## What it must do

- [x] Detect project skill directories in both the canonical and logical ancestor paths of a symlinked working directory.
- [x] Exclude user skill directories when the working directory reaches them through a symlink.

## How it works

- [Traceability map](../porting/traceability/trust-manager.md)

## Implementation inventory

- `crates/pi-coding-agent-data/src/core/trust_manager.rs` — project trust decisions and resource detection.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/trust_manager.rs::trust_resources_check_logical_ancestors_of_symlinked_cwds`

## Known gaps (current cycle)

- None for the pinned symlinked-working-directory delta.

## Out of scope

- The re-pin symlink behavior test is Unix-only; Windows filesystem behavior remains an existing platform gap.
