# prompt-templates.ts traceability

Source baseline: `packages/coding-agent/src/core/prompt-templates.ts` at `4f9e6f8a4`; re-pin: `258073c32` (339 lines). Rust: `crates/pi-coding-agent-tools/src/core/prompt_templates.rs`.

## Exported symbols

| TS symbol | Rust item | Tests |
| --- | --- | --- |
| `PromptTemplate` | `PromptTemplate` (`camelCase` serde, optional `argumentHint`) | differential `load` compares every field |
| `parseCommandArgs` | `parse_command_args` | differential `compare_parse_args` (empty quotes, backslash parity, apostrophes, unmatched quotes, whitespace, and Unicode) |
| `substituteArgs` | `substitute_args` | differential `substitute` (62 cases: `$N`, `$@`, `$ARGUMENTS`, defaults, slices, no recursion) |
| `LoadPromptTemplatesOptions` | `LoadPromptTemplatesOptions` | differential `load` |
| `loadPromptTemplates` | `load_prompt_templates` (`LoadPromptTemplatesResult`; `Result` for `resolvePath` failures) | differential `load` compares templates and diagnostics, including invalid YAML frontmatter |
| `expandPromptTemplate` | `expand_prompt_template` | differential `expand` (matching, missing, newline separator, non-command) |
| private `loadTemplateFromFile` | `load_template_from_file` | differential `load` (metadata fields plus read/parse warning diagnostics) |
| private `loadTemplatesFromDir` | `load_templates_from_dir` | differential `load` |

## Branches

- Empty `argument-hint` and missing `argument-hint` both produce `None`.
- Non-string `description` falls back to the first non-empty body line; a non-string `argument-hint` is omitted.
- Description falls back to the first non-empty body line, truncated to 60 UTF-16 units plus `...`.
- `isUnderPath` chooses user/project source metadata; explicit paths are `temporary` with `baseDir`
  equal to the file's parent (or the directory itself for directory inputs).
- Missing explicit paths and non-`.md` files are skipped; read/parse failures produce warning diagnostics and do not block valid siblings.
- Quotes open only at argument boundaries; matching escaped quotes remain text, unmatched opening quotes are literal, and quoted empty strings remain arguments.
- At `367d0b41a`, `${@:-default}` and `${ARGUMENTS:-default}` test argument content before joining. A separator between empty arguments is not content; a space supplied in an argument is.
- Substitution never re-scans replacement text, matching the single-pass `String.replace` callback.
- `[0-9]` replaces JavaScript `\d`; `is_js_whitespace` matches the ECMAScript whitespace set.

## Double-quote parity (`aa2e06a2c` at `57306b4d8`)

VERIFIED: `compare_parse_args` called the prepared TypeScript `parseCommandArgs` with zero through five backslashes before `"`, single quotes, unrelated backslashes, an unmatched quote, and Unicode text after a closing quote. Before the fix Rust kept the opening quote in `"a\\" tail`; TypeScript returned `a\` and `tail`.

VERIFIED: `compare_expand` called the same endpoint's `expandPromptTemplate`. For `/parity "a\\" "b\\\" c" tail` with `$1|$2|$3`, TypeScript returned `a\|b\" c|tail`. Both differential comparisons and the native Unicode expansion regression failed before the fix and passed after it. The focused run passed all 11 tests (two live differential comparisons and nine native tests).

## Re-pin `367d0b41a`

`distinguishes_empty_arguments_from_supplied_spaces` compares positional defaults, both list defaults, both plain list forms, a slice, and literal star forms for zero, one empty, two empty, one space, and mixed arguments. The `compare_expand` fixture sends quoted empty, quoted space, and mixed arguments to the pinned `expandPromptTemplate` and compares Rust output exactly. Before the fix, `/defaults "" ''` returned `first| | | | |$*` instead of `first|all|all| | |$*`.

## Re-pin `6610f7afd`

`loadTemplateFromFile` checks `basename(filePath, ".md")` for U+0020 before reading or parsing. Both discovery paths use `load_template_from_file`; `expand_prompt_template` does not inspect filenames.

| Case | TS/Rust behavior | Proof |
| --- | --- | --- |
| Spaced parent; `.md`, `good-name.md`, tab or NBSP in basename | Load all four; the suffix-only basename stays `.md`. | `discovers_templates_with_filename_warnings_in_input_order`; same inputs run through the pinned TS adapter |
| Two spaced `.md` names, one with invalid YAML; spaced `.txt` | Warn only for the `.md` files, with the exact filename warning and resolved path. Directory scan and reverse explicit arguments give opposite warning order. | Same native test and TS adapter; differential `load` also compares the full result for a directory and explicit file |
| Supplied `/alias` template with spaced `filePath` | Expand normally without file discovery. | `expands_programmatic_template_without_checking_its_filename`; TS adapter `expand` |

## Re-pin 258073c32

- Rust now matches quoted-empty, escaped-quote, apostrophe, and unmatched-quote behavior, plus defaults for `$@` and `$ARGUMENTS`.
- Prompt loads return templates and diagnostics. Invalid YAML frontmatter produces a warning while valid siblings load. `ResourceLoader` preserves these diagnostics before appending name-collision diagnostics.
- Differential comparison requires the warning type, path, result structure, and loaded siblings to match. The YAML parser message may differ under [AGENTS.md:34](../../../AGENTS.md#L34).
- Rust accepts only string-valued frontmatter descriptions and hints, matching the pinned `typeof` guards; non-string descriptions use the body fallback, and non-string hints are omitted.

## Gaps

- YAML parser-message differences are approved by [AGENTS.md:34](../../../AGENTS.md#L34); success/failure, warning type/path, and result structure remain covered.
- YAML containing unpaired UTF-16 units remains an approved gap.
- `$` end-of-input semantics match non-multiline JavaScript.

## Baseline audit at `4f9e6f8a4` (2026-10-25)

Every export and branch above was compared with frozen 4f9e6f8a4. No new realistic-input delta remains. `cargo test -j3 -p pi-coding-agent --test suite_core_2 prompt_templates` passes the full differential (parse/substitute/expand/load); `suite_core_4 prompt_templates::` passes 3 native tests. Logs: `/tmp/ext-api-prompt-baseline.log`, `/tmp/ext-api-suite_core_4-prompt_templates.log`, revision 2683e5cbc. Old compiler-blocked notes below are historical, not current helper proof. At this baseline, adversarial frontmatter shapes, filesystem races, and numeric extremes were excluded by the parity bar; the re-pin now covers numeric description and hint values.

## Historical proof

- Focused: `cargo test -p pi-coding-agent --test prompt_templates` (3 passed).
- Differential: `cargo test -p pi-coding-agent --test differential_prompt_templates` (1 passed) via
  `oracle/coding-agent-prompt-templates-oracle.ts`, comparing templates in source order. Directory entries in that retired proof were locale-collated; Q18 replaces that incorrect construction with bytewise scandir order.

## Q18 common-pin migration

Template text/name/description/hint/file path and load options use JsString. Substitution uses native JsRegex capture ranges. The 258073c32 re-pin adds all-argument defaults and source-compatible quote parsing. The file-description cap retains native 60-unit slices instead of String::from_utf16_lossy. Filesystem operations alone encode paths; entries follow libuv bytewise scandir ordering, not locale comparison. Directory iteration errors are caught as a whole readdir operation. `lossless_resources::substitutions_keep_raw_template_defaults_and_arguments` is compiler-blocked (`resources-red.jsonl`), not runtime PASS. Old scalar corpus results above predate this change.

## Re-pin verification at `258073c32` (2026-11-24)

VERIFIED: the source diff adds structured read/frontmatter diagnostics, guards non-string description/hint values, and returns both templates and diagnostics. The pinned differential now includes numeric `description` and `argument-hint` values, and confirms body fallback plus omitted hint in Rust.

- VERIFIED: `cargo test -p pi-coding-agent --test suite_core_4 prompt_templates::` passed 5/5; log: `/tmp/pi-rust-repin2/session-rt5/prompt-templates-final-readability.log`.
- VERIFIED: `cargo test -p pi-coding-agent --test suite_core_4 resource_loader::` passed 26/26; log: `/tmp/pi-rust-repin2/session-rt5/resource-loader-compact-errors.log`.
- VERIFIED: current pinned-source `differential_prompt_templates::prompt_templates_match_the_pinned_typescript_source` passed 1/1 with Node v26.11.1 and the numeric frontmatter fixture; log: `/tmp/pi-rust-repin2/session-rt5/prompt-templates-metadata-differential.log`.
- VERIFIED: touched-crate Clippy with `-D warnings` passed; log: `/tmp/pi-rust-repin2/session-rt5/prompt-templates-metadata-clippy.log`.

## Approved unpaired-surrogate YAML gap (2026-10-22)

User decision: **Record gap**. Keep `serde_yaml_ng`; frontmatter YAML containing
unpaired UTF-16 units (literal or escaped) fails explicitly in
`parse_yaml_frontmatter`. No replacement, silent omission, or partial YAML. This
is an approved parity gap, not pending interim behavior. Native body text outside
YAML remains lossless.


## Unmatched quote at the common pin

At `0da55c1d3`, `/greet "hello ` with `[$1]` yields `["hello]`. The parser keeps the unmatched opening quote and reparses the tail, so the trailing space separates arguments. Verified with frozen `expandPromptTemplate`; the Rust regression is `prompt_templates::treats_unclosed_quotes_as_literal_arguments`.
