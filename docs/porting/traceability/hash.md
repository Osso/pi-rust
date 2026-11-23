# utils/hash traceability

Pinned source: `packages/ai/src/utils/hash.ts` at `258073c32`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `shortHash(str)` | Iterates `str.charCodeAt(i)` (UTF-16 code units), applies `Math.imul` mixing, then renders both unsigned halves in base 36, high half first. | `utils::hash::short_hash` iterates `encode_utf16()` and uses `i32::wrapping_mul`/logical shifts; `to_base36` renders unsigned halves. `hashes_concrete_strings_like_the_typescript_source`, `hashes_utf16_code_units_not_utf8_bytes`. |
| Provider tool-ID sanitation and `truncateWithHash(value, maxLength)` | Replace each UTF-16 unit outside `[A-Za-z0-9_-]` with `_`; return unchanged when the sanitized UTF-16 length fits, else retain the source prefix before `_${shortHash(fullValue)}`. | `utils::hash::sanitize_and_truncate_tool_call_id` centralizes sanitation; `truncate_with_hash` and `truncated_values_keep_a_hash_of_the_full_id` cover truncation. Frozen request differentials cover Anthropic, Bedrock, Google, OpenAI Completions and Responses. |
| Differential oracle | 46 concrete inputs: empty, ASCII, controls, Latin-1, BMP, astral, long repeated strings, and the Copilot tool-call ID. | `tests/differential_hash_sanitize.rs` compares bit-for-bit against the pinned module through `oracle/hash-sanitize-oracle.ts`. |

## Re-pin gap

- INFERRED: the TypeScript `slice` can cut between an astral pair and return an unmatched surrogate at the hash-adjusted prefix boundary. VERIFIED: Rust keeps the scalar whole because affected tool-call ID fields use `String`; provider IDs sanitized to ASCII before truncation remain byte-for-byte exact. This uses the existing unmatched-unit gap and adds no carrier.
