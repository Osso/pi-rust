# utils/json-parse traceability

Pinned source: `packages/ai/src/utils/json-parse.ts` at the current [source lock](../source-lock.json) (`258073c32`). The partial parser mirrors `partial-json@0.1.7` (`parse` with `Allow.ALL`), the version locked by `package-lock.json`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `repairJson(json)` | Tracks string state; escapes raw `0x00-0x1f`; preserves standard escapes and complete four-digit `\uXXXX`; doubles invalid escapes, but drops a trailing backslash or a truncated all-hex `\u` escape. | `utils::json_parse::repair_json`; native repair tests and exact frozen differential over the repair fixtures, including truncated escapes. |
| `parseJsonWithRepair(json)` | Strict `JSON.parse`; on failure parse the repaired text only when it changed, otherwise rethrow. | `parse_json_with_repair`; `parses_valid_json_and_repairs_malformed_strings`; differential compares success/failure and value for every repair fixture plus valid/malformed documents. |
| `parseStreamingJson(partialJson)` | Empty/missing/blank → `{}`; strict+repair first; then `partial-json` on repaired text only; all failures → `{}`; nullish partial results → `{}`. | `parse_streaming_json`; native streaming tests and exact frozen differential over every character prefix of nine documents plus invalid `\u`, truncated escape, control-character, and malformed probes. |
| `parseToolCallArguments(json)` | Empty input → `{ arguments: {} }`; valid JSON objects are retained; non-object or invalid/incomplete JSON → empty arguments and `argumentsError` with parser text plus the received input. | `parse_tool_call_arguments`; `compare_tool_call_arguments` compares complete, empty, malformed, truncated, array, scalar, and absent inputs against the pinned source; `types::tool_call_argument_error_round_trips` proves wire serialization. |
| `partial-json` internals | Literal prefix acceptance, object/array truncation, string repair, number exponent retry, `substring` clamping/swap semantics, trailing-content tolerance. | `PartialParser` methods `parse_any`, `parse_string`, `parse_object`, `parse_array`, `parse_number`, `parse_whole_input_number`, `js_substring`. Covered by the streaming differential corpus. |

## Exclusions and deviations

- JavaScript `JSON.parse` accepts `\uD800`-style lone surrogate escapes; Rust `String`/`serde_json` reject them. Typed core APIs exclude invalid Unicode runtime input.
- JavaScript numbers are IEEE-754 doubles. Rust keeps `serde_json` number representations; differential comparison normalizes both sides to `f64`. Integers beyond 2^53 therefore stay exact in Rust while TypeScript rounds them.
- Non-finite numbers (`Infinity`, `-Infinity`, `NaN`, overflowing literals) cannot be represented in `serde_json::Value`; they map to `Value::Null`, which is the observable `JSON.stringify` output. A top-level non-finite literal is not converted to `{}` by the nullish rule.
- `parseStreamingJson` result ordering follows TypeScript insertion order because `serde_json` is built with `preserve_order`.
- `is_non_finite_json_number` uses `parse::<f64>` only on text already restricted to JSON number characters, and only to detect overflow (`1e400`), matching the `Infinity` that JavaScript's `JSON.parse` produces for the same literal. It does not emulate a JS numeric conversion.
- Re-pin delta verified: invalid `\\u` sequences stay literal, incomplete escapes are dropped before partial parsing, and complete tool arguments return structured parse errors instead of a streamed prefix.

Q18 shared UTF-16 fields, argument parser and outbound-tree migration: [boundary/proof matrix](lossless-content.md). Checkpoint evidence does not establish unchanged consumer-fixture compatibility or full workspace parity.
