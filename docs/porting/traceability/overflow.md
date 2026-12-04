# Overflow — common-pin re-port

Frozen `packages/ai/src/utils/overflow.ts`, `4f9e6f8a4` (191 lines), compared whole to `utils/overflow.rs`.

| Export / branches | Frozen lines | Proof |
|---|---|---|
| 25 ordered overflow regexes, 3 exclusion regexes | 38–86 | `differential_overflow`: every regex tested against 38 strings, plus end-to-end error checks; Unicode long-s, Arabic digits and vertical-tab probes |
| `isContextOverflow`: error + exclusion priority | 147–155 | 14 behavioral tests and differential message matrix |
| successful silent overflow includes cacheRead; truthy contextWindow (including negative) | 158–164 | `negative_context_window_is_truthy_like_javascript`; differential windows null/zero/negative/positive |
| length + zero output + 99% threshold | 169–174 | Xiaomi/below-window/output behavioral and differential fixtures |
| `getOverflowPatterns`: fresh copy, exact JS regex semantics | 189–191 | actual frozen pattern matrix; uses regress rather than Unicode Rust regex engine |

Deleted old-only `range of input length should be` pattern and `isRecoverableLength`, including its tests and oracle operation. Frozen whole-tree search found no renamed equivalent. Frozen coding-agent `agent-session.ts:4825` checks only `isContextOverflow`; removed its Rust recoverable-length OR branch. Consumer regression seeds persisted history then delivers short length-stop below threshold, asserting no compaction events. Empty-history probe was insufficient (preparation returned none); final test reproduced RED at the real history boundary.

RED: 3 overflow tests; exported Unicode regex differential; seeded coding-agent consumer test. GREEN: 14 behavioral + 1 differential + 1 seeded consumer. Revision `718805ff` + slice; `/tmp/pi-rust-repin-delta-ai/ledger.md`. Full agent_session target/checks recorded separately after commit.

Stop-reason gates: error-pattern matching runs only for `error` with nonempty error text. Generic non-overflow exclusions take precedence over both generic overflow patterns and the Cerebras-only bodyless pattern. Usage-based overflow checks apply only to `stop` and `length`. The `differential_overflow` message matrix covers high usage with an excluded error and high usage with `stop`/`length`.

No module-specific gaps or frozen source bugs identified. Typed Rust cannot contain invalid JavaScript message runtime shapes (approved exclusion).

## Re-pin delta (258073c32)

Overflow usage totals now include `cacheWrite` as well as `input` and `cacheRead` for silent and length-stop checks. The source also recognizes LiteLLM's `ContextWindowExceededError` phrase. Native tests reproduce both cases. The frozen overflow differential remains the wire-independent source proof.

## Re-pin delta (e731bb033)

The pattern set now recognizes z.ai prompt-length errors, DashScope range errors, and HTTP 413 request-size errors with the frozen anchored formats. Bodyless 400 responses indicate overflow only for Cerebras; the general HTTP 413 rule applies regardless of provider. The native tests cover positive and negative provider/status cases; `differential_overflow` compares both the decisions and the exposed ordered pattern list with the pinned source.

## Re-pin delta (61c709c72 at 7c6278248)

Whole-module comparison with `packages/ai/src/utils/overflow.ts` at `7c6278248f5a997c54d8743adc965a7bd2f542af`: the only change since `ca9ba92c4` is the fourth overflow pattern (line 42), `/\bdecoded body exceeds \d+ bytes\b/i`. The ordered list now contains 29 patterns. The phrase accepts ASCII digits and is case-insensitive, with word boundaries and no provider or status-code restriction. Error-stop and non-overflow exclusion precedence are unchanged; unrelated HTTP 400 messages and near matches remain non-overflow.

`overflow::detects_opencode_go_request_body_size_errors`, `overflow::rejects_unrelated_opencode_go_http_400_errors`, `overflow::request_body_size_phrase_requires_an_error_stop`, and `overflow::exposes_the_overflow_patterns_for_testing` assert these decisions and the exposed pattern count. The existing `differential_overflow` fixture also compares the new cases and complete ordered pattern results with the new pin.

RED: `suite_core_2 overflow::` reported 19 passed, 2 failed (the OpenCode Go 400 and the 28-element pattern list). GREEN after inheriting source-infrastructure commit `35b3c37a9`: 21 native tests and the `suite_core_1` overflow differential passed. A read-only `tsx` probe against the exact successor source verified all ten focused decisions and the new pattern's position and matches. No new gaps or dependencies.
