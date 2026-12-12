# Shared JSON UTF-16 strings

`crates/pi-js-compat/src/js_json.rs` supplies additive JSON parsing/stringification retaining JavaScript UTF-16 string and property-key identity. Legacy parse callers retain their explicit replacement semantics; [Q18 message fields](lossless-content.md) use the lossless authority. Implementation/proof map: [js_json traceability](../porting/traceability/js-json.md).

## What it must do

- [x] Retain lone high/low surrogate units separately from U+FFFD in values and keys, including nested objects/arrays.
- [x] Treat raw Unicode and equivalent escaped surrogate pairs as equal strings/keys; overwrite actual duplicate keys without moving their first insertion slot.
- [x] Enumerate canonical indices `0..=4294967294` numerically before other keys in insertion order; reject leading-zero, signed, decimal, and `4294967295` keys as indices.
- [x] Stringify lone surrogates as lowercase `\uXXXX`, valid pairs as raw Unicode, and controls with JavaScript escapes; support compact and two-space pretty output.
- [x] (2026-12-12) Write compact JSON and drop 20,000 nested arrays without stack overflow (`deeply_nested_arrays_write_and_drop_without_recursion`). For `{"values":[7,…]}` with 262,144 numbers, Linux peak RSS must grow by less than 4 MiB during compact output and separately during destruction (`js_json_lossless::wide_nested_array_limits_peak_memory_when_written_and_dropped`).
- [x] (2026-12-12) Preserve exact compact and two-space pretty output for the flat object in `wide_object_limits_peak_memory_during_compact_and_pretty_output`. Insert `k0` through `k131071` (all `7`), then `"10": false`, then `"2": null`. Both outputs must put `"2": null` before `"10": false`, then emit the named properties in insertion order.
  The Linux test runs each format in a separate child process. From just after input construction to just after serialization returns, `VmHWM` (peak RSS) must increase by less than 8 MiB in each child. This limit applies only to this fixture. It includes the output and key ordering, but not input construction, parsing, expected-output construction, or destruction.
- [x] Supply UTF-16 construction/access, code-unit equality/hash/order, valid Rust-string construction, checked UTF-8 conversion, and explicitly lossy UTF-8 conversion. Numeric arguments do not implicitly convert to JsString; single units require explicit from_utf16 construction.
- [x] Retain JavaScript binary64 numbers, including negative zero and overflow infinities, until JSON serialization or explicitly lossy serde JSON-value projection maps non-finite values to null.
- [x] Checked to_serde rejects nonfinite numbers at every nesting depth instead of silently projecting them to null; scalar-string validation remains checked.
- [x] Decode typed records directly from JsValue: f64/Option<f64> preserve nonfinite numbers and signed zero; integer targets reject fractions, nonfinite values and range overflow explicitly.
- [x] Native typed decoding preserves raw UTF-16 keys/values and nested JsValue identity, existing scalar numeric/boolean map-key acceptance and enum/tuple behavior; reject unconsumed fixed-sequence elements.
- [x] Format numeric JSON/coercion using [shared shortest-decimal semantics](js-number-format.md), distinct from generic serde numeric storage.
- [x] Provide JSON-value Boolean and fallible String coercions without losing UTF-16 units; objects shadowing `toString` throw rather than silently stringify.
- [x] Provide ToNumber over JsValue: primitive numeric identity (including signed zero/nonfinite), null/boolean conversion, shared StringNumericLiteral parsing after lossless ordinary object/array conversion, and explicit conversion errors. No UTF16 replacement at string conversion.
- [x] Keep legacy serde parse behavior, including replacement before duplicate-key collision handling. Explicit later lossy conversion need not produce the same collisions as legacy parsing.
- [x] Preserve existing null/bool/number/array/object support and V8 diagnostic text/UTF-16 positions.

## JS-visible serde boundaries

Use the shared `stringify`/`stringify_pretty` writer whenever serde-backed arbitrary JSON is embedded in text, persisted, measured for a storage/context cap, or used as a deduplication key. Typed records first convert through `serde_json::to_value`, retaining their declared field order and serialization errors. Caller property insertion order for typed session messages is an [approved semantic-JSON exception](compatibility.md#out-of-scope), not a byte-order guarantee. Plain-object enumeration uses `object_entries`; JS Map registries retain insertion order.

### Decision: egress, not ingress (2026-10-20)

Ingress canonicalization is insufficient: `serde_json::Number` cannot represent the complete JS decimal spelling contract (`2.0`, `-0`, exponent thresholds, and binary64 rounding above 2^53). Even a recursively reordered ingress value would diverge after Rust construction/insertion or when serde writes a float. Replacing all ingress values with `JsValue` would instead change typed API/storage contracts and lone-surrogate collision behavior. Reuse the existing writer at the observable boundary, without altering stored values or parsing errors.

Evidence: the serialization audit's `{"2":2.0,"1":1.0,"x":3.0}` changes tool-details caps, approval/tree text, Pyrun text and argument strings, embedded HTML, and persisted session entries. `{"2":"second","1":"first"}` changes plain-object traversal. `js_json_lossless` tests UTF-16 identity. Neither parser nor codec representation is changed by this migration.

The audit has six uncertain groups (despite the brief's count of five): scanning's nested custom data, search-history context assistant arguments, detached bridge params/results, remote dedup numeric leaves, SDK arbitrary settings, and numeric provider IDs. All are reachable and confirmed. Exact cases, RED/GREEN evidence and remaining pattern classifications: [boundary proof](../porting/js-value-semantics-proof.md).

## How it works

- [Shared parser/writer and test mapping](../porting/traceability/js-json.md)

## Implementation inventory

- `crates/pi-js-compat/src/js_json.rs` and `js_json/{js_string,parser,writer,value_ownership}.rs` — shared parser/writer, UTF-16 values, explicit serde conversions, and legacy entrypoints.
- `crates/pi-js-compat/src/js_json/value_deserializer.rs` — direct native Serde visitor adapter; no object stringify/parse before typed decode.

## Tests asserting this spec

- `deeply_nested_objects_write_in_js_order_and_drop_without_recursion` checks 20,000 nested objects, each with a property after its nested value. `stringify_lossless_pretty_orders_nested_index_and_non_index_keys` checks indentation, empty and surrogate keys, and the array-index cutoff.
- `crates/pi-js-compat/tests/js_json_lossless.rs::lossless_json_reports_utf16_positions_and_offending_units` — asserts diagnostic UTF-16 identity including split pairs and multiline positions.
- `crates/pi-js-compat/tests/js_json_lossless.rs::legacy_parse_replaces_before_collisions_and_preserves_original_slot` — asserts nested arrays/objects and primitive values including null and booleans.

- `crates/pi-js-compat/tests/checked_scalar_projection.rs` — checked adapter rejects NaN/±Infinity at root/array/nested-object depth.
- `crates/pi-ai/tests/native_number_decode.rs` — actual message/content unions retain native numbers and UTF-16.
- `crates/pi-js-compat/tests/js_value_deserializer.rs` — direct float/optional/integer/native-key/value/enum/sequence/map-key decoding.
- `crates/pi-js-compat/tests/js_json_lossless.rs` — string identity/order/hash, conversion boundaries, legacy collision regression; includes the existing six focused serde tests.

- `crates/pi-js-compat/tests/image_generator_coercion.rs` — truthiness and String conversion.

## Known gaps (current cycle)

- [x] Model-data consumption (`f2ec514`, timestamp adapter `3e6cb09`) no longer needs verification: frozen `4f9e6f8a4` removed `model-data.ts`/`check-model-data.ts`, and the native module, validator and tests were deleted ([model-data tools — retired](model-data-tools.md)).

## Out of scope

- Migrating every serde caller globally. This slice covers the audited visible boundaries; legacy replacement behavior remains intentional compatibility at that API boundary, not a waiver for raw-file validator inputs.
- Arbitrary-precision numbers: `JsValue::Number(f64)` deliberately uses JavaScript binary64, not arbitrary-precision JSON arithmetic.
- Consumer migration beyond the shared parser: data paths must use `JsonParseError::into_message()` or `message()`, not the UTF-8 diagnostic `Display` projection.

## Shared serde (Q18, 2026-10-21)

`JsString` and `JsValue` implement lossless JSON serde using raw JSON fragments and the shared parser/writer. JSON text/byte deserializers preserve lone-surrogate escapes and object keys; non-JSON formats and serde buffered untagged enums are unsupported for arbitrary UTF-16. Existing scalar-only `serde_json::Value` inputs convert exactly, without replacement; lossless unions select from the raw AST before decoding their typed records. Optional arbitrary properties use `deserialize_present` with `default`, retaining missing versus explicit null. No conversion through `Value` occurs.

`pi_js_compat::js_json!` constructs the lossless AST directly; expression leaves serialize through shared lossless serde, never `serde_json::Value`. Object/array/literal syntax follows the serde_json macro.

`parse_lossless` accepts native `JsString` input as well as Rust strings. Raw unmatched units inside JSON string literals retain their identity, not just escaped surrogate sequences. Parser positions and grammar operate on UTF-16 units.

## Native typed decode (2026-10-22)

`from_value` visits the native AST directly, including its raw-fragment visitor bridge. JSON output is not an intermediate decoder: Infinity/NaN/-0 are not converted to null/zero before f64 fields or nested JsValue receive them. JSON text/bytes serde and explicit serde_json::Value egress remain separate boundaries. No per-model numeric workaround exists. Caller audit and RED/GREEN scope: [shared traceability](../porting/traceability/js-json.md#native-typed-decode-2026-10-22).

## Lossless parse errors (2026-10-21)

`JsonParseError` stores its V8 message as `JsString`. `message(&self) -> &JsString` and `into_message(self) -> JsString` retain every UTF-16 unit, including the single offending unit of a valid surrogate pair and excerpts cut through pairs at V8's 10-unit context boundary. ASCII templates, position/line/column calculations and error selection remain unchanged. `Display` alone calls `encode_node_utf8` for the final UTF-8 diagnostic boundary.
