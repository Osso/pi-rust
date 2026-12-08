# `/run-plan` command

The bundled extension submits checklist items from `PLAN.md` or a selected Markdown plan file. Its source contract is mapped in [traceability](../porting/traceability/run-plan.md); operational details belong in the [system guide](../wiki/systems/run-plan-command.md).

## What it must do

- [x] Use `PLAN.md` by default or the selected file, then submit its first unchecked nonblank item.
- [x] Name the selected plan file in both instructions: do not read that file, and check the item off in that file when resolved.
- [x] Submit the next item only after `agent_settled`, so retries and continuations do not advance the plan early.
- [x] Persist the active plan, including the selected file as given, and restore it from session history; restored prompts name that file (`bundled_extensions_run_plan::restored_run_plan_names_the_selected_nested_plan_file`).
- [x] Stop and warn if the plan file is deleted; report and clear the active plan when no unchecked item remains.

## How it works

- [System guide](../wiki/systems/run-plan-command.md)

## Implementation inventory

- `crates/pi-coding-agent-extensions/src/bundled_extensions/run_plan.rs` — command registration, plan selection, prompt submission, and lifecycle.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/bundled_extensions_run_plan.rs`

## Known gaps (current cycle)

- None for the re-pin delta.

## Out of scope

- The lifecycle test dispatches settlement events directly. It does not run a live model through a complete retry loop.
