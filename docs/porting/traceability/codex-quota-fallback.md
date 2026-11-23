# codex-quota-fallback.ts

Pin: [source-lock](../source-lock.json). Contract: [spec](../../specs/provider-restriction-recovery.md).

| Export / branch | Rust | Proof |
|---|---|---|
| CODEX_FALLBACK_PROVIDERS ordered map | `core/codex_quota_fallback.rs` ordered static pairs | `differential_codex_quota::quota_detection_and_provider_order_match_frozen` |
| isQuotaExhaustionError: error stop and nonempty message, shared AI quota classifier | re-export `pi_ai::compat::is_quota_exhaustion_error` | Actual frozen module, 107 messages: all five stop tags, legacy and new quota phrases, absent/empty/nonmatching messages, raw UTF-16 prefix |

No fallback execution is introduced. The quota predicate now reuses the shared AI classifier; Codex provider ordering remains unchanged.
