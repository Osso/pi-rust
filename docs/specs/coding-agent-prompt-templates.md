# Coding-agent prompt templates

This feature parses command arguments, substitutes them into prompt templates, and loads user/project templates with diagnostics. Frozen source: `packages/coding-agent/src/core/prompt-templates.ts`. See the [traceability map](../porting/traceability/prompt-templates.md).

## What it must do

- [ ] Keep quoted empty arguments; escape only a matching quote inside a quoted argument; keep apostrophes inside words; treat unmatched opening quotes as text.
- [ ] Support `${@:-default}` and `${ARGUMENTS:-default}` using the joined argument list, with the default when that list is empty.
- [ ] Return loaded templates with warning diagnostics for file read or YAML parse failures; continue loading valid sibling templates.
- [ ] Preserve prompt-loader diagnostics before name-collision diagnostics in `ResourceLoader` results.

## How it works

- [Runtime behavior and proof](../porting/traceability/prompt-templates.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/prompt_templates.rs` — argument parsing, substitution, template loading, and diagnostics.
- `crates/pi-coding-agent-tools/src/core/resource_loader.rs` — prompt diagnostic merge.
- `crates/pi-coding-agent/tests/prompt_templates.rs` — native parser and substitution tests.
- `crates/pi-coding-agent/tests/resource_loader.rs` — invalid-frontmatter diagnostic and sibling-loading test.
- `crates/pi-coding-agent/tests/differential_prompt_templates/mod.rs` — pinned-source parser, substitution, expansion, and load comparisons.
- `oracle/coding-agent-prompt-templates-oracle.ts` — pinned-source adapter.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/prompt_templates.rs`
- `crates/pi-coding-agent/tests/resource_loader.rs`
- `crates/pi-coding-agent/tests/differential_prompt_templates/mod.rs`

## Known gaps (current cycle)

- [ ] Run focused native and pinned-source differential tests after this re-pin.

## Out of scope

- YAML parser message text may differ under [AGENTS.md:34](../../AGENTS.md#L34). The warning type, path, result structure, success/failure, and sibling loading remain required.
- Non-string frontmatter values and YAML containing unpaired UTF-16 units remain approved typed-boundary gaps.
