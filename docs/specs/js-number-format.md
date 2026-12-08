# Shared binary64 number formatting

`crates/pi-js-compat/src/number.rs` supplies JavaScript number text and generic serde numeric conversions. JSON/coercion consumers use the shared formatter. [Implementation and proof map](../porting/traceability/js-compat.md#number--parseint--parsefloat--numbertostring-srcnumberrs).

## What it must do

- [x] Format binary64 with ECMAScript shortest decimals, including even-digit ties, decimal/scientific thresholds, negative-zero `0`, and String `NaN`/`Infinity`/`-Infinity`.
- [x] Shared JSON compact/pretty writers and scalar coercion agree literally with same-bit Node String/JSON.stringify; JSON non-finite values emit `null`.
- [x] Generic serde attributed f64/Option<f64> fields accept finite values near ±1e20 without integer range errors and preserve binary64 meaning, modulo JSON negative-zero normalization.
- [x] Keep exact representable i64/u64 numeric storage or original f64, never substitute the shortest decimal integer for the stored binary value; non-finite serde values become null.
- [x] `parse_int(&[u16], radix)` is the sole parseInt API: scan JS whitespace, optional sign, radix0/16 `0x` handling and longest digit prefix directly over native units. Surrogates terminate the prefix; never replace them. Callers share it rather than local parsers.
- [x] `parse_float_utf16(&[u16])` consumes JS leading whitespace and the ASCII parseFloat prefix without Unicode replacement; lone surrogates terminate the prefix. Delegate to the existing `parse_float(&str)` grammar; preserve negative zero and all binary64 results against pinned Node.
- [x] `to_fixed` rounds the exact double for values of any magnitude, including below 2^-11 (`0.00028.toFixed(4)` is `0.0003`, not `0.0000`; QA r81, `/session` cost). Test: `number::to_fixed_tests::matches_ecmascript_rounding_of_exact_double_values`.
- [x] Retain other public helper APIs and parseNumber/parseInt/parseFloat/toFixed behavior; toFixed's existing non-finite/large-number formatter delegation uses the corrected primitive.
- [x] Plain `serde_json` text of attributed fields matches Node `JSON.stringify` for finite fractions.
- [x] Interactive session token display uses the shared default en-US grouping and rounding semantics. Date locale formatting is a different API and stays unchanged.

## Default locale number formatting

- [x] `number::to_locale_string(f64) -> JsString` is the single default en-US authority: comma grouping, zero to three fractional digits, decimal half-expand rounding, signed zero/rounded negative zero, NaN and ±∞. No arbitrary Intl options or host-locale selection are added.
- [x] Expand the shared shortest decimal before fractional rounding; do not substitute binary toFixed rounding or truncate fractions.
- [x] Test default en-US formatting at numeric edges, rounding boundaries, nonfinite values and representative binary64 values.

## How it works

- [Shared module trace and evidence](../porting/traceability/js-compat.md).
- [JSON writer trace](../porting/traceability/js-json.md).
- [Exact dependency purpose](../dependencies.md#pi-js-compat).

## Implementation inventory

- `crates/pi-js-compat/src/number.rs` — primitive formatting and numeric serde helpers; `number_locale.rs` holds the one default en-US formatter.
- `crates/pi-js-compat/src/js_json.rs` — existing shared writer and String-coercion consumers, unchanged.

## Tests asserting this spec

- `crates/pi-js-compat/tests/number_bits.rs::attributed_serde_fractions_write_literal_json_decimals` — asserts plain serde JSON text for fractional values and a large exponent.
- `crates/pi-js-compat/tests/number.rs::default_locale_formats_grouping_and_numeric_edges` — asserts signed zeros, grouping, finite extremes, NaN and infinities.
- `crates/pi-js-compat/tests/number.rs::default_locale_rounds_shortest_decimal_half_away_from_zero` — checks decimal midpoints and adjacent binary64 values in both signs.

- `crates/pi-js-compat/tests/number.rs` — parsing and formatting.
- `crates/pi-js-compat/tests/number_bits.rs` — finite numeric serde meaning and range handling.
- `crates/pi-coding-agent-interactive/src/modes/interactive/interactive_mode/ui_tests.rs::session_info_displays_grouped_fractional_tokens_with_js_rounding` — grouped fractions, midpoint rounding and negative zero in the session display.

## Known gaps (current cycle)



- Exhaustive coverage of all binary64 values is out of scope.
- [x] Attributed serde fields (`number::serialize`) write finite fractions and integers outside i64/u64 as a raw `JSON.stringify` fragment, so plain `serde_json` output matches Node (`0.000003`, not ryu's `3e-6`). i64/u64-range integers keep exact stored digits (recorded numeric-extreme difference above 2^53). Every serialized struct `f64` field carries the attribute (map values use `serialize_map`), e.g. the claude-bridge `state.json` writes `"updatedAt":1733000000000`, not `1733000000000.0`. `serde_json::Value` numbers keep ryu spelling; lossless values use `JsValue`.

## Out of scope

- Full HTTP/tool-body serialization migration, provider changes, or global serde arbitrary_precision.
- New numeric parsing/toFixed algorithms; untested parser and fixed-format cases remain unproven.
