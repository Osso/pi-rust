# coding-agent frontmatter traceability

Pinned source: `packages/coding-agent/src/utils/frontmatter.ts` at `0da55c1d3`.

Differential proof: request `26007` executes the real pinned module across 28 valid, invalid, CRLF, block-scalar, nested, and unterminated cases. Focused tests: `crates/pi-coding-agent/tests/frontmatter.rs`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `frontmatter.ts:3-6` | Parsed value exposes `frontmatter` and `body` | `utils::frontmatter::ParsedFrontmatter`; focused parse cases |
| `frontmatter.ts:8-13` | Remove one leading BOM, then normalize CRLF and lone CR to LF | `parse_frontmatter`; focused CRLF and BOM regression cases |
| `frontmatter.ts:15-16,22,30` | Require whole `---` lines with only optional spaces/tabs. Use the first closer after an intervening line, or the immediate closer when there is no later one. Trim the body after the closer. | `extract_frontmatter`; `prefers_a_later_delimiter_to_an_immediate_closer` and focused whole-line delimiter cases |
| `frontmatter.ts:23,26-29` | No delimiter match or non-object YAML value returns `{}` and the full normalized input | Focused missing/unterminated/thematic-break and Markdown scalar cases |
| `frontmatter.ts:25` | Parse YAML; `null` becomes `{}` | `serde_yaml_ng` parse plus `yaml_to_js_value`; focused comment-only/empty cases |
| `frontmatter.ts:25` | Invalid YAML throws without retrying delimiter selection | Rust returns `FrontmatterError`; focused `rejects_invalid_yaml`, differential error cases |
| `frontmatter.ts:33` | `stripFrontmatter` returns the body | `strip_frontmatter`; focused strip cases |

## Discrepancies

- Fixed Rust discrepancy: the scanner previously accepted an immediate `---` before trying the regex's optional YAML group. The native parser regression reproduces the extra body lines before the fix and covers the first later closer, the immediate closer without a later match, and an immediate closer at EOF. Selection still uses `JsString` units.
- The source uses the JavaScript `yaml` package. The Rust port uses `serde_yaml_ng`; values match across the differential corpus. YAML tags are rejected explicitly instead of being resolved.
- Extraction removes the final line break before the closing `---`; the port restores it for the parser so literal/folded block-scalar chomping matches the source. Differential block-scalar cases cover `|`, `>`, `|-`, blank lines, and document end.
- Error message text differs; differential tests compare success values exactly and error occurrence only.

## Proof inventory

- Focused tests: 11.
- Differential request: `26007`, 28 cases.

## Re-pin delta: BOM and delimiter lines

The 258073c32 source strips a leading UTF-8 BOM, requires whole `---` delimiter lines, and rejects scalar/array YAML as metadata while preserving the full normalized text as the body. Behavioral regression cases cover BOM input, `----`, a malformed closer, and a Markdown scalar framed by rules. `suite_core_3 frontmatter::` passes 10 tests; the common-pin differential passes. Targeted clippy passes for `pi-coding-agent-base` and `pi-coding-agent`.

## Q18 common-pin migration
Native extraction normalizes/slices/trims JsString and returns a JsValue frontmatter authority plus native body. `lossless_resources::frontmatter_body_keeps_raw_units_after_native_extraction` compares raw body extraction to the frozen module; `resources-red.jsonl` remains library-blocked, not runtime PASS. The YAML parser is deliberately isolated in `parse_yaml_frontmatter`: serde_yaml_ng still rejects literal/escaped unmatched units explicitly. Main requested this interim restriction pending the user's gap/native-parser decision; this is **not** approved exact YAML parity. No replacement or silent parse drop occurs in this module.

## Approved YAML gap (2026-10-22)

User decision: **Record gap**. Keep `serde_yaml_ng`; frontmatter YAML containing
unpaired UTF-16 units (literal or escaped) fails explicitly in
`parse_yaml_frontmatter`. No replacement, silent omission, or partial YAML. This
is an approved parity gap, not pending interim behavior. Native body text outside
YAML remains lossless.
- Recorded gap (w31 review): serde_yaml_ng resolves plain leading-zero decimals (`0123`, `012.5`) as strings where `yaml@2.9.0` returns numbers, and rejects unknown local tags (`!custom x`) where `yaml` warns and returns the untagged value. Both need a YAML 1.2 core-schema resolver; not realistic frontmatter.

- gap (pathological input, w74-split-sweep 3): a U+FEFF at the start of the body after frontmatter is kept (TS trim removes it).
