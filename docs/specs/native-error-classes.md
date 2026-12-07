# Native Error constructor identity

Shared `NativeNodeError` must preserve constructor identity separately from mutable name/message and [AbortReason Error/DOMException branding](abort-signals.md).

## Requirements

- [x] Node SystemError retains constructor identity, code-aware `toString`, `info`/`errno`/`syscall` data; Rust Display stays message-only. Uncaught panic formatting recognizes native errors without losing UTF-16 names/messages.
- [x] HandlerError ↔ CallbackError preserves raw-value rejections, UTF-16 object keys/text and native constructor/code data without coercing the rejection into a generic Error.
- [x] Represent built-in Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError and AggregateError constructors explicitly.
- [x] Every built-in Error subclass is instanceof Error; subclass checks use constructor identity, never the name field.
- [x] Existing `new(name, message)` creates a generic Error; `new("TypeError", ...)` remains a renamed plain Error, not a TypeError.
- [x] Name/message/property mutation and native UTF-16 values never change constructor identity.
- [x] Error properties use one ordered thrown-value map. Cause preserves Error/DOMException branding independently of plain JSON lookalikes; JSON property assignment replaces the same slot. Serialization projects values without a parallel cause store.
- [x] Constructor metadata is not an enumerable JS field and must not appear in error-record output. Existing DOMException branding remains distinct.
- [x] Regular Node-internal coded errors display their captured constructor code in toString, independent of later code-property mutation. Ordinary Error objects with code properties do not gain this override; SystemError retains its distinct dynamic-code override.

## Proof and implementation

[Traceability](../porting/traceability/native-error-classes.md). Shared representation: `crates/pi-js-compat/src/node_error.rs`; `crates/pi-coding-agent/tests/native_error_uncaught.rs` checks constructor string behavior at the uncaught boundary.

Handler carrier proof: `core::extensions::types::tests::handler_error_round_trip_preserves_raw_callback_rejections`; [extension source chain](../porting/traceability/extensions-types.md#rejection-preserving-handler-carrier-2026-10-23).

## Tests asserting this spec

- `crates/pi-js-compat/tests/native_error_classes.rs::native_error_classes_are_distinct_from_names_and_not_serialized`: checks eight constructor classes, instanceof relations, renamed plain Error, and literal error records without constructor metadata.
- `crates/pi-js-compat/tests/native_error_classes.rs::native_error_classes_keep_utf16_names_messages_and_properties`: checks mutation preserves class and exact unpaired UTF-16 code units.
- `crates/pi-js-compat/tests/native_error_classes.rs::native_error_classes_preserve_branded_cause_and_replace_in_order`: checks distinct Error, DOMException and plain value causes, projected records and ordered replacement.
- `crates/pi-js-compat/tests/native_error_classes.rs::native_error_classes_apply_captured_or_dynamic_code_to_string`: checks captured-code, plain Error and dynamic SystemError string output.

## Remaining work

- [x] Migrate native built-in error producers and instanceof-sensitive consumers to explicit constructors. The OpenRouter catalog retry decision uses `is_instance_of` on the `TypeError` constructor that
  `pi-ai::http` creates for `fetch failed`/`terminated`.
  `differential_model_catalog_cache::catalog_gap_transport_retry_uses_constructor_not_mutable_name`
  verifies the constructor-sensitive `fetch failed` retry decision. The models.json `SyntaxError` split and the attach-session header `SyntaxError` skip branch on the JSON parse failure itself. `validation.ts`'s TypeBox `Compile` fallback has no native counterpart, and `debug-repl.ts` is an approved gap. Production producers of JSON `SyntaxError`, V8 `TypeError`, `toISOString` `RangeError` and harness `AggregateError` use `from_constructor`; `new("TypeError", …)` remains only in test fixtures.
- [x] Constructor-sensitive catalog retry on `terminated`
  (`differential_model_catalog_cache::catalog_terminated_body_retry_uses_constructor_not_mutable_name`).
