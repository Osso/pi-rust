# skills.ts traceability

Source: `packages/coding-agent/src/core/skills.ts` (477 lines at pin `e731bb033`). Rust: `crates/pi-coding-agent-tools/src/core/skills.rs`.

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
- Direct root `.md` files load only when `includeRootFiles` is true.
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

- Current-pin focused: `cargo test -p pi-coding-agent --test suite_core_5 skills::` (8 passed); the ResourceLoader and package-manager nested-ignore integration tests each pass (1/1).
- Differential: `cargo test -p pi-coding-agent --test differential_skills` (1 passed) via
  `oracle/coding-agent-skills-oracle.ts`, comparing skills and diagnostics in source order. Directory
  entries are locale-collated in Rust to match libuv `scandir` order used by Node `readdirSync`.

## Re-pin 258073c32 delta

Non-string YAML `name` values now use the parent directory name; non-string `description` values follow the required-description warning and skip the skill. Rust skill and package-manager discovery both use the shared `pi_agent_core::prefix_ignore_pattern`. Focused behavior covers unanchored `drafts/`, anchored `/drafts/`, path-qualified rules, negated files, and escaped literal `!`/`#` directories. ResourceLoader discovery also passes through this shared package-manager path. See the [resource-loader contract](../../specs/coding-agent-resource-loader.md).

## Q18 common-pin native migration
Skill names/descriptions/paths/source metadata and load options retain JsString. Native ignore matcher receives original paths; XML prompt escaping retains raw units. Current-directory resolution errors propagate instead of selecting `/`. Directory entries are collected without dropping errors, then byte-sorted as libuv scandir; traversal exceptions preserve the frozen whole-directory catch. `load_skills_from_dir` now returns Result to expose source path-resolution exceptions. The TS-created raw skill directory fixture lives in `lossless_resources`; `skills-red.jsonl` is library-blocked, not runtime PASS. Isolated YAML parser restriction remains tracked in [frontmatter](frontmatter.md). Source-info.source is also native because caller-supplied skill source labels are arbitrary strings.

## Re-pin e731bb033

Pinned commit `444094aef` treats `SKILL.md` as a declared skill. Other Markdown files load only when their frontmatter contains a non-empty string description; malformed frontmatter and missing descriptions stay silent for those files, while read errors still warn. `skills::ignores_root_markdown_docs_that_do_not_declare_skills` reproduces the delta and is pending green verification.

## Approved YAML gap (2026-10-22)

User decision: **Record gap**. Keep `serde_yaml_ng`; frontmatter YAML containing
unpaired UTF-16 units (literal or escaped) fails explicitly in
`parse_yaml_frontmatter`. No replacement, silent omission, or partial YAML. This
is an approved parity gap, not pending interim behavior. Native body text outside
YAML remains lossless.
