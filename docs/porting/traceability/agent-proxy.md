# Traceability: `packages/agent-core/src/proxy.ts`

Reference: immutable `4f9e6f8a4`. Rust: `crates/pi-agent-core/src/agent/proxy.rs`.
Proof/exclusions: [slice-1 ledger](agent-core-api-repin.md). Complete with approved immutable-snapshot and sparse/malformed-index gaps; common-pin whole event/boundary/EOF/warning matrix GREEN.

| Frozen export/function | Rust | Evidence |
|---|---|---|
| ProxyAssistantMessageEvent | tagged enum; toolcall_end has content_index only | reconstruction test accepts/ignores extra end metadata |
| ProxyStreamOptions | nested stream options + signal/auth/proxy URL + injectable Fetch | exact request model/context/auth/method/URL and whitelist assertions |
| ProxyMessageEventStream | AssistantMessageEventStream | done/error terminal result tests |
| buildProxyRequestOptions | build_proxy_request_options | excludes samplingParams; frozen keys forwarded explicitly |
| streamProxy | stream_proxy, run_proxy, proxy_events, read_proxy_chunk | request/auth, errors, local abort and pending body read cancellation regression |
| processProxyEvent start/text/thinking | process_proxy_event and typed per-block helpers | 16-case frozen direct-module event matrix compares every serialized push/result/request, including text/thinking signatures, all tool stages, invalid delta/end types, error/aborted terminals and four byte-chunk sizes |
| processProxyEvent toolcall start/delta/end | process_toolcall_* with native ToolCall.partial_json | parsed arguments in both terminal event and result; retain start identity, ignore extra end object |
| processProxyEvent done/error | process_done/process_error | toolUse/error/aborted fixtures; usage carried |
| non-2xx error body/status handling | proxy_error_message | error text and empty-error status default tests; `agent_verifier_regressions::proxy_body` covers failing body reads |
| SSE chunk/line processing | drain_lines, read_proxy_stream | frozen differentials cover one-byte split UTF-8, initial TextDecoder BOM handling, ECMAScript trimming, processing the final unterminated SSE line, `[DONE]` skipping, and frozen malformed-JSON diagnostics |

- **Approved snapshot deviation (AGENTS.md, 2026-10-22):** immutable per-event partial snapshots replace JS shared-reference mutation.
- **Approved sparse gap (2026-10-22):** frozen proxy.ts:246,280,313 assigns sparse array slots; native non-contiguous indices reject with `Proxy protocol error: non-contiguous contentIndex N (next index: L)`. Native stream test covers all nine text/thinking/tool start/delta/end tags beyond the next slot; no pi-ai content representation change. Approved malformed/out-of-order gap also covers negative, fractional, NaN/Infinity, and integer indices outside JS's array-index range; four named native decoder tests assert explicit protocol errors, rather than scalar-deserializer errors. RED/GREEN `proxy-index-domain-{red,green}.log`.
- Frozen proxy.ts:363 console.warn now emits exact `Unhandled proxy event type: TYPE` plus newline to stderr. Direct-module oracle verifies text; native child process verifies stderr bytes and no stdout warning. RED/GREEN: `proxy-warning-gap-{red,green}.log`; ten proxy tests GREEN.
- Shared ToolCall requires object arguments; arbitrary JSON tool argument runtime shapes remain an explicit typed-input exclusion.
- RED `proxy-full-matrix-red{,2,3}.log` found three independent errors: omitted partialJson on emitted tool starts/deltas, initial TextDecoder BOM not stripped, and serde-vs-Node JSON diagnostics. Fixed at native authority/decoder/parser boundaries. GREEN `proxy-full-matrix-green.log`: 16 differential cases. `proxy-complete-green.log`: 13 native tests, including 16 event scenarios, five Node Request auth/URL/header-boundary scenarios and two no-terminal stream cases. Auth tokens/URLs stay JsString until Node-equivalent ByteString/URL conversion; errors propagate unchanged. Request option header deletions omit keys rather than serialize null.
- **Common-pin discrepancy, superseded by 258073c32:** at 4f9e6f8a4, EOF without a done/error frame left `result()` pending; the current pin emits an error instead.
- **DISCREPANCY, preserved:** source proxy.ts:321 uses `partialJson += delta`; a delta after toolcall_end coerces the deleted property to `"undefined"` before concatenation. Native carrier preserves that coercion instead of inventing an empty-string fallback.

## Re-pin 258073c32

- VERIFIED: `d767ae5a9` flushes the decoder's final buffer and processes its last unterminated SSE line. Rust handles complete and final lines through one path, strips the initial BOM, skips empty data and `[DONE]`, wraps JSON failures as `Invalid proxy SSE JSON payload: ...`, and rejects non-object payloads or non-string `type` values with the frozen validation message.
- VERIFIED: `763fb3ed2` requires a `done` or `error` event before clean EOF; otherwise Rust emits `Connection closed by proxy server before the response completed`. The `17dab823f` missing-body guard maps successful HTTP 204/205 responses to `Proxy response body is missing`; the Rust HTTP carrier has a non-optional body stream, so it handles these Fetch null-body statuses by status.
- VERIFIED: `Model<any>` to `Model<Api>` and the `partialJson` type-assertion cleanup are type-only. Rust's concrete `Model.api` is `Api` (`String`); the partial JSON accumulator already uses its typed field. The public-index typecheck asserts `streamProxy` takes `Model<Api>`.
- VERIFIED: `proxy_eof_and_sse_framing_match_current_frozen` compares eight cases: empty EOF, partial EOF, malformed JSON, non-object and non-string-type payloads, `[DONE]` plus a final terminal line without LF, and bodyless 204/205 responses. The 16-event `proxy_event_matrix_matches_frozen_module` and all 14 `proxy` target tests pass.
- VERIFIED: when malformed SSE follows a `done` frame, the frozen `result()` reflects the later error because the done message and result share the same `partial` object. INFERRED: this malformed post-terminal sequence is an adversarial protocol input, so it remains an owned-value gap; Rust does not add a result-mutation API for it.
- Bug-hunt fix (w37): non-Error fetch rejections use JS `String(error)` (`[object Object]`); JSON error bodies drop a UTF-8 BOM before parsing like `Response.json()`. Tests `non_error_fetch_rejection_is_stringified_like_js`, `proxy_error_body_with_utf8_bom_reports_the_server_error`. Gap: the shared reqwest transport reports the canonical reason phrase, not a server's custom HTTP/1.1 status text.
- Gap (w37): a non-standard HTTP/1.1 reason phrase in an empty-body proxy error is reported with the canonical status text, not the server's custom `statusText`.
