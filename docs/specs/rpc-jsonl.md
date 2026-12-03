# RPC JSONL framing

RPC JSONL framing ports `packages/coding-agent/src/modes/rpc/jsonl.ts` from the pinned TypeScript source. It covers compact JSON record serialization and transport-neutral incremental decoding of LF-delimited UTF-8 chunks.

## What it must do

### Serialization

- [x] Serialize Rust `Serialize` values as compact JSON followed by exactly one LF.
- [x] Preserve U+2028 and U+2029 as payload characters rather than record separators.
- [x] Escape LF characters inside JSON strings so they do not create records.
- [x] Propagate `serde_json` serialization errors.
- [x] Serialize NaN and positive or negative infinity as `null`, matching `JSON.stringify`.
- [x] Use the approved semantic-JSON policy rather than claiming byte-identical `JSON.stringify` number spelling.

### Incremental decoding

- [x] Accept arbitrary byte chunks and buffer incomplete UTF-8 sequences across pushes.
- [x] Match Node `StringDecoder("utf8")` replacement behavior for malformed bytes and incomplete final sequences.
- [x] Preserve a UTF-8 BOM and treat empty chunks as no-ops.
- [x] Accept already-decoded string chunks without consuming pending byte-decoder state. Bytes held by Node's `StringDecoder` do not count toward `pending_bytes` and do not enter a record emitted by an intervening string chunk.
- [x] Split records only on LF and emit every complete record in arrival order.
- [x] Strip exactly one trailing CR from each emitted record while preserving bare or internal CR characters.
- [x] Emit consecutive empty records, but do not invent an additional record after a terminal LF.
- [x] Emit one non-empty final unterminated record on end and emit nothing for an empty final buffer.

### Listener lifetime

- [x] Detach disables callback delivery without destroying the underlying live pipe. Continue draining/discarding until EOF, matching a flowing Node stream after data/end listener removal. Already-entered data-listener delivery retains its current chunk semantics.

### Asynchronous errors

- [x] Unhandled read failures reach the shared uncaught authority with exact Node stream error name/message/code/errno/syscall fields.
- [x] Frozen-throwable line callbacks return `Result<(), CallbackError>`; a rejection from the asynchronous data/end listener is uncaught, not a silent task result. Frozen `jsonl.ts:25,38,49–50` has no enclosing catch/error listener.

## How it works

- [RPC JSONL traceability](../porting/traceability/rpc-jsonl.md)

## Implementation inventory

- `crates/pi-coding-agent/src/modes/rpc/jsonl.rs` — compact JSON serialization and RPC reader integration.
- `crates/pi-coding-agent-base/src/jsonl.rs` — LF framing and decoded pending-byte count.
- `crates/pi-js-compat/src/node_string_decoder.rs` — Node UTF-8 chunk decoding shared with shell pipe callbacks.
- `crates/pi-coding-agent/src/modes/rpc/mod.rs` — public RPC-mode exports.
- `crates/pi-coding-agent/tests/rpc_jsonl.rs` — focused serialization and decoder behavior.
- `oracle/rpc-jsonl-oracle.ts` — persistent adapter over the pinned TypeScript JSONL functions.
- `crates/pi-coding-agent/tests/differential_rpc_jsonl/` — shared-output comparison and approved-discrepancy proof.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/rpc_jsonl.rs`
- `crates/pi-coding-agent/tests/differential_rpc_jsonl.rs`
- `crates/pi-coding-agent/tests/differential_rpc_jsonl/decoder.rs`
- `crates/pi-coding-agent/tests/differential_rpc_jsonl/serialization.rs`
- `crates/pi-coding-agent/tests/rpc_jsonl_errors.rs`: actual-source stream-error/callback-throw boundaries compared with native authority payloads.

## Known gaps (current cycle)

The new-pin client slice proves byte-stream lifetime/errors only. Historical serializer-number and arbitrary decoded-string exclusions below remain pending revalidation; they are not new-pin parity evidence.

## Out of scope

- Broader parent-goal RPC integration remains future work: JSON parsing, command or response schemas, dispatch, and error responses.
- Process integration outside the proven reader detach/error boundary: unrelated Node Readable APIs and callback ordering with independent producers. The real child pipe lifetime and RPC signal/flush consumers are covered by the client-pair proof.
- JavaScript-only serialization inputs such as `undefined`, functions, symbols, `BigInt`, cyclic objects, and throwing `toJSON` methods.
- Byte-identical `JSON.stringify` output. Alessio approved stock `serde_json` semantic JSON on August 12, 2026; proven differences include integral floats, negative zero, exponent thresholds, and Rust integers without exact JavaScript Number equivalents. Object-key order follows the Rust serializer rather than a JavaScript object model.
- JavaScript string chunks containing lone UTF-16 surrogates, which Rust `str` cannot represent.
- Line-length limits or malformed-JSON validation.

Long JSONL records are scanned in time linear in their length. The pending byte count is the length of the decoded, unterminated line in UTF-8, excluding an incomplete UTF-8 sequence.
