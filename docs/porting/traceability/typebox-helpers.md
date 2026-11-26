# utils/typebox-helpers traceability

Pinned source: `packages/ai/src/utils/typebox-helpers.ts` at [source lock](../source-lock.json).
Rust: `crates/pi-ai/src/utils/typebox_helpers.rs`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `StringEnum(values, options?)` | Builds a TypeBox `Type.Unsafe` schema `{ type: "string", enum: values }` with a truthy `description` and any defined `default` (including an empty string). The pinned `enum: [...values]` makes the schema independent of later input-array mutation. | `string_enum(&[&str], StringEnumOptions) -> TypeBoxSchema`. Test: `string_enum_builds_a_google_compatible_string_schema` (exact JSON, insertion order, empty-description omission, empty default preservation, and input mutation isolation) plus the `typebox-unsafe-string-enum` differential case. |
| `TUnsafe<T[number]>` return type | The schema is a TypeBox schema, so downstream `Value.Convert` treats it as TypeBox origin. | `TypeBoxSchema` newtype; `Tool::typebox` sets `Tool::typebox_kind`. See [validation traceability](validation.md) for the origin representation. |

## Representation decisions

- TypeBox origin is not representable on a plain `serde_json::Value`. `StringEnum` therefore returns
  `TypeBoxSchema`, and the only way to attach it to a `Tool` is `Tool::typebox`, which records the
  origin. Plain JSON schemas use `Tool::new`.
- The helper emits the same key order as the TypeScript object literal (`type`, `enum`,
  `description`, `default`).

## Gaps

- None. The module has no other exports or branches.

## Re-pin 258073c32 delta

Commit `360fe7ac4` replaces the `any` cast with `enum: [...values]`. Rust already constructs a fresh owned `Value::Array`, so no production change is needed. The behavioral test mutates the source array after construction and asserts that the schema keeps the original enum values.

## Discrepancies

- TypeBox 1.3.7's `Type.Unsafe` marks nodes with a hidden `~unsafe` property and no `~kind`, so
  `Value.Convert` skips `StringEnum` nodes in TypeScript. Rust records origin per tool, so a
  `StringEnum` node inside a TypeBox tool is converted by the TypeBox pass. For `type: "string"` the
  observable result is identical (the following plain-schema coercion produces the same values and
  messages); see [validation traceability](validation.md#gaps).

## Re-pin delta (e731bb033)

A defined empty-string `default` is now emitted instead of being dropped. The native
`string_enum_keeps_an_empty_string_default` test asserts the exact schema, including the empty value.
