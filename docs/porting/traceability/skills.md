# skills.ts traceability

Source: `packages/coding-agent/src/core/skills.ts` (477 lines at pin `e731bb033`). Rust: `crates/pi-coding-agent-tools/src/core/skills.rs`.

## `a2aa64529` re-pin: pending

`loadSkillFromFile` now copies the UTF-16 code units of `name` and `description` so retained metadata does not keep the full skill body alive. Rust parity for this change is pending; the tests below are historical evidence.

## Exported symbols

| TS symbol | Rust item | Tests |
| --- | --- | --- |
| `SkillFrontmatter` | frontmatter read through `serde_json::Value` (`name`, `description`, `disable-model-invocation`; unknown keys ignored) | differential `unknown-field`, `disable-model-invocation` |
| `Skill` | `Skill` (`camelCase` serde) | differential `load_dir`/`load` compare every field |
| `LoadSkillsResult` | `LoadSkillsResult` | same |
| `loadSkillsFromDir` | `load_skills_from_dir` | differential 13 single-directory fixtures + focused tests |
| `formatSkillsForPrompt` | `format_skills_for_prompt` | differential `format` incl. XML escaping and hidden skills; `formats_visible_skills_as_xml` |
| `LoadSkillsOptions` | `LoadSkillsOptions` | differential `load` |
| `loadSkills` | `load_skills` (returns `Result` for `resolvePath` failures) | differential `load` (defaults, explicit dirs/files, missing path, non-markdown, user/project scope) |
| private `validateName` / `validateDescription` | `validate_name` / `validate_description` | differential fixture diagnostics; UTF-16 length like `String.length` |
| private `createSkillSourceInfo` | `create_skill_source_info` | differential compares `sourceInfo.scope/source/baseDir` for user/project/path/custom sources |
| private ignore-rule helpers | `add_ignore_rules` uses the shared `pi_agent_core::prefix_ignore_pattern` and `IgnoreMatcher` | differential tree fixture plus nested ignore-pattern behavior tests |

## Branches covered by the differential

- Root `SKILL.md` wins and stops recursion; nested `SKILL.md` still found when no root skill.
- Direct root `.md` files load only when `includeRootFiles` is true; non-`SKILL.md` files without a non-empty string description or with invalid frontmatter are silently ignored, while read errors still warn.
- Missing directory returns empty; broken/unreadable entries are skipped.
- `.gitignore`/`.ignore`/`.fdignore` rules, `node_modules`, and dot-directories are skipped. Nested rules preserve basename matching, leading-slash anchoring, path-qualified matching, negation, and escaped literal markers.
- Name validation: length, character set, leading/trailing hyphen, consecutive hyphens.
- Description required/whitespace-only/length.
- Name collision keeps the first skill and appends a `collision` diagnostic after all warnings.
- Symlinked duplicates are skipped by canonical path (same `canonicalizePath` fallback).

## Gaps / deviations

- YAML parse-error wording differs (`serde_yaml_ng` vs the Node `yaml` package). The differential
  excludes the invalid-YAML fixture; a focused test asserts one warning at the path that names a source
  line. See `frontmatter.md`.
- Windows separator conversion is implemented (`to_posix_path`) but not exercised on this host.

## Proof

- Current-pin focused: `cargo test -p pi-coding-agent --test suite_core_5 skills::` (9 passed); the ResourceLoader and package-manager nested-ignore integration tests each pass (1/1).
- Differential: `cargo test -p pi-coding-agent --test suite_core_2 differential_skills::` (1 passed) via
  `oracle/coding-agent-skills-oracle.ts`, comparing skills and diagnostics in source order. Directory
  entries are locale-collated in Rust to match libuv `scandir` order used by Node `readdirSync`.

## Re-pin 258073c32 delta

Non-string YAML `name` values now use the parent directory name; non-string `description` values follow the required-description warning and skip the skill. Rust skill and package-manager discovery both use the shared `pi_agent_core::prefix_ignore_pattern`. Focused behavior covers unanchored `drafts/`, anchored `/drafts/`, path-qualified rules, negated files, and escaped literal `!`/`#` directories. ResourceLoader discovery also passes through this shared package-manager path. See the [resource-loader contract](../../specs/coding-agent-resource-loader.md).

## Q18 common-pin native migration
Skill names/descriptions/paths/source metadata and load options retain JsString. Native ignore matcher receives original paths; XML prompt escaping retains raw units. Current-directory resolution errors propagate instead of selecting `/`. Directory entries are collected without dropping errors, then byte-sorted as libuv scandir; traversal exceptions preserve the frozen whole-directory catch. `load_skills_from_dir` now returns Result to expose source path-resolution exceptions. The TS-created raw skill directory fixture lives in `lossless_resources`; `skills-red.jsonl` is library-blocked, not runtime PASS. Isolated YAML parser restriction remains tracked in [frontmatter](frontmatter.md). Source-info.source is also native because caller-supplied skill source labels are arbitrary strings.

## Re-pin e731bb033 closure (2026-11-26)

VERIFIED (2026-11-26): source commit `444094aef` changes `packages/coding-agent/src/core/skills.ts` and `packages/coding-agent/test/skills.test.ts` for this row; it also updates the package changelog and skills guide. Only `SKILL.md` is treated as a declared skill, and it still requires a non-empty string description to load. Other Markdown files load only when `description` is a non-empty string. Missing, blank, non-string descriptions and malformed frontmatter stay silent for other Markdown files. `SKILL.md` still reports missing descriptions and malformed frontmatter; read failures still produce warnings for either filename. The one changed TypeScript test, `ignores root markdown docs that do not declare skills`, covers ordinary root docs, malformed root frontmatter, a described root Markdown skill, and a nested `SKILL.md` without a description.

VERIFIED (2026-11-26): Rust commit `daf70b774` implements the same branches and adds `skills::ignores_root_markdown_docs_that_do_not_declare_skills`. The test was RED before the fix (`/tmp/pi-rust-repin3/core-session/skills-root-markdown-red.log`) and now passes in the 9-test `skills::` group. Pinned TypeScript `skills.test.ts` passes 30/30; the existing frozen differential passes 1/1 using `suite_core_2 differential_skills::`. That differential does not include the new root-doc fixture; the changed case is covered by the paired source and native tests. Touched-crate Clippy passes (`/tmp/pi-rust-repin3/core-modes/skills-clippy.log`); `cargo fmt --all --check` passes. Source inventory passes with 866 rows / 205,667 lines and 812 done, 29 gap, 1 partial, 24 todo.

`rust-code-analysis-cli` is unavailable. Manual audit found no new deep nesting, complex conditions, or warning suppressions. `load_skill_from_file` exceeds the 30-line guideline but remains a linear read/parse/filter/validate/build pipeline; I did not add pass-through helpers for this narrow behavior change.

## Retained metadata (`e5bbab1cd` at `a2aa64529`)

VERIFIED by source inspection: TypeScript copies the UTF-16 code units of `name` and `description` before returning the skill. Rust `load_skill_from_file` already clones the two YAML scalar `JsString` values (or computes a missing name from the directory). `JsString` owns a `Vec<u16>`; `parse_frontmatter` parses the header separately and returns the body in `ParsedFrontmatter.body`. Neither the body nor the file byte buffer enters `Skill`. Both drop before the caller receives the result. File and directory paths come from discovery, not from the body. No production change is needed.

The Linux regression `cargo test -p pi-coding-agent-tools --test skill_metadata_memory -- --nocapture` holds 24 independent loads of one private `SKILL.md` with a 270,000-byte body. It checks each name, description, and path and bounds anonymous resident memory growth after warm-up. This measures retained results, not peak parsing memory or exact allocator usage.

VERIFIED on the same private file: all 24 Rust results equalled the `a2aa64529` TypeScript `loadSkillsFromDir` result as JSON, including absolute `filePath`, `baseDir`, source metadata, invocation flag, and empty diagnostics. The name was `retained-skill-metadata`; the description was `Description for the retained skill metadata test.`

| Measurement (24 loads, 6,480,000 body bytes total) | Observed bytes | Interpretation |
| --- | ---: | --- |
| TypeScript `heapUsed + external`, held minus released after three GCs per sample (Node 26.13.0) | +6,181,917 before the fix; −29,739 at `a2aa64529` | The pre-fix `skills.ts` blob at `b7678e082` is identical to the parent of `e5bbab1cd`. Only the pre-fix reading exceeds the upstream 3,240,000-byte limit. The negative reading is measurement noise, not negative allocation. |
| Rust global allocator, live requested bytes above warm baseline | +42,720 | Dropping the 24 results freed exactly 42,720 bytes. Holding 24 actual file buffers instead used 6,483,000 bytes including headers and vector storage. |
| Linux regression, anonymous resident bytes above warm baseline | +327,680 normally; +6,516,736 in a retention control | The native test passed (1/1). A test-only copy that also held one file buffer per result failed the same 3,240,000-byte bound. |

## Approved YAML gap (2026-10-22)

User decision: **Record gap**. Keep `serde_yaml_ng`; frontmatter YAML containing
unpaired UTF-16 units (literal or escaped) fails explicitly in
`parse_yaml_frontmatter`. No replacement, silent omission, or partial YAML. This
is an approved parity gap, not pending interim behavior. Native body text outside
YAML remains lossless.

Bug hunt 2026-11-29: an unreadable skill file reports the Node `readFileSync` error (`EACCES: permission denied, open ...`). Proof: `unreadable_skill_reports_the_node_read_error`.
