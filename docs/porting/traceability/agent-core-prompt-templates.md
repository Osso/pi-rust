# agent-core prompt templates — common pin

Frozen: `packages/agent-core/src/harness/prompt-templates.ts`, `4f9e6f8a4`.
Rust: `crates/pi-agent-core/src/harness/prompt_templates.rs`.

| Frozen lines / symbols | Branches | Proof |
|---|---|---|
| 30–61 `loadPromptTemplates` | missing/non-md inputs, explicit file, directory, symlink resolution and diagnostics | `prompt_template_loading` 8; `differential_harness_core` current-pin loader differential |
| 70–97 `loadSourcedPromptTemplates` | ordered results, attached provenance, optional mapper | same focused/differential tests; mapper callback remains typed Rust |
| 99–172 directory/file loaders | sorted direct children, frontmatter body/description, fallback first nonblank line, 60 UTF-16 units and ellipsis | same fixtures; `lossless_prompt_templates::description_slice_preserves_split_surrogate_against_frozen` proves a raw high surrogate at unit 59 |
| 174–203 `resolveKind` | canonical symlinks and missing targets | `prompt_template_loading`, loader differential |
| 205–226 frontmatter/basename | newline normalization, complete delimiter lines, YAML/body, basename | loader fixtures; YAML diagnostic wording is not exact (see below) |
| 229–254 `parseCommandArgs` | ASCII spaces/tabs only; quotes open at argument start, empty quoted tokens remain, matching-quote escapes, unmatched quotes are literal, apostrophes inside words remain text | `prompt_templates` parser tests; native unpaired-unit differential |
| 257–267 `substituteArgs`, `formatPromptTemplateInvocation` | positional/slice indices, one-pass substitution, literal JavaScript replacement tokens, overflow, content-only format | `prompt_templates` substitution/format tests; native unpaired-unit differential |

Q9 representation: `PromptTemplate.description`, `content`, argument vectors and helper results now use `JsString`. No replacement conversion at slicing or formatting. Existing JsRegex engine owns UTF-16 regex/replacement semantics.

RED: `lossless_prompt_templates` failed before production changes: Rust unit 59 = 65533; frozen = 55357. GREEN: 12 helper tests, 8 loader tests, `differential_harness_core`, and `differential_truncate` pass. Logs: `/tmp/pi-rust-repin-delta-agent-core/prompt-{red,green}.log` and `/tmp/pi-rust-repin2/ai-core/focused-test-group.log`.

Approved deviations (user decision relayed by parent 2026-10-22): YAML parse-error diagnostic text may differ from TS `yaml`, while success/failure must match. The preexisting differential masks only wording and proves occurrence. Lone-surrogate YAML escapes remain the separately approved gap in AGENTS.md. Typed Rust excludes invalid JS runtime input types; does not exclude human-text UTF-16. No unapproved loader gap remains.

## Re-pin 258073c32 delta

The shared parser moved to `harness/utils/frontmatter.ts`. Rust strips a leading BOM, normalizes CR/LF, and accepts only complete delimiter lines; prompt-template and skill loader tests cover the changed behavior. See [frontmatter traceability](agent-core-frontmatter.md).

`parseCommandArgs` now preserves empty quoted arguments, opens quotes only at argument start, accepts escapes for the active quote, and treats an unmatched opening quote as literal text before parsing again. `substituteArgs` performs one pass, so placeholder-looking argument values are not rescanned. Proof: 12 `prompt_templates` tests and the current-pin `differential_truncate` target.

[Native IO promise-rejection propagation](harness-nodejs-env.md#native-io-rejection-carrier) preserves rejected Node failures separately from returned errors/diagnostics; deleted-cwd direct frozen caller matrix is the proof.

Bug hunt 2026-11-29: the first-line description fallback skips lines that are blank under JS `trim` (including U+FEFF).
