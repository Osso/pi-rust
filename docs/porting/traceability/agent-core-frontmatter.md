# Agent-core frontmatter traceability

Frozen source: `packages/agent-core/src/harness/utils/frontmatter.ts` at `258073c32`. Rust: `crates/pi-agent-core/src/harness/frontmatter.rs`. This helper is internal to prompt-template and skill loading; the frozen package index does not export it.

| Frozen behavior | Rust mapping and proof |
|---|---|
| Strip one leading UTF-8 BOM; normalize CRLF and lone CR to LF | `parse_frontmatter`; prompt-template and skill BOM fixtures |
| Require opening and closing `---` lines with only optional spaces/tabs; closing delimiter must end at newline or EOF | `extract_frontmatter`; `recognizes_whole_frontmatter_delimiters_and_bom_files` keeps `----` as ordinary content, not a delimiter |
| Missing or unterminated frontmatter returns an empty mapping and normalized content; parsed body is trimmed | `parse_frontmatter`; prompt-template and skill loader cases |
| Empty YAML and YAML `null` return an empty mapping; other YAML values convert to JSON-compatible values | `yaml_to_json`; retained loader fixtures |

Proof: `suite_core prompt_template_loading::` (8 passed), `suite_core skill_loading::` (15 passed), and `suite_core differential_harness_core::` (1 current-pin differential passed). These tests exercise the shared parser through both consumers.

Approved gaps: YAML diagnostic wording may differ from TypeScript `yaml`; YAML double-quoted escapes that produce lone surrogates fail explicitly in `serde_yaml_ng`. See the project parity rules and [prompt-template traceability](agent-core-prompt-templates.md) and [skill traceability](agent-core-skills.md).
