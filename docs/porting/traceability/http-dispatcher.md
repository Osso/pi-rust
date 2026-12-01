# coding-agent http-dispatcher traceability

Whole-module audit: `packages/coding-agent/src/core/http-dispatcher.ts` at `4f9e6f8a4c0065d81b10e7177b28d5082f0bc30d`.

| Frozen symbol / branch | Native mapping and proof |
| --- | --- |
| `DEFAULT_HTTP_IDLE_TIMEOUT_MS`, five `HTTP_IDLE_TIMEOUT_CHOICES` | Same constants; `http_dispatcher::exposes_the_source_constants`. |
| `parseHttpIdleTimeoutMs`: trimmed case-insensitive disabled, empty, JS Number, finite/nonnegative/floor | `parse_http_idle_timeout_ms`; string/numeric/JS-number tests plus frozen `differential_core_leaves::http_dispatcher_parsing_and_formatting_match_typescript`. |
| `formatHttpIdleTimeoutMs`: choice or divided seconds | `format_http_idle_timeout_ms`; choice/derived/frozen numeric-format tests. |
| `applyHttpProxySettings`: blank ignored, nullish assignment preserves empty environment variables | Pure `resolve_http_proxy_settings`; caller applies values. Unset/preserved/partial/blank native tests. |
| `configureHttpDispatcher`: normalize and reject invalid values | Configured `Fetch`; invalid-number tests preserve Node number text. |
| `allowH2:false`, body/header timeout, environment proxies | Shared HTTP/1-only `FetchClientOptions`, read idle timeout; real TCP stalled-body and disabled-timeout tests. |
| `withUndiciErrorListener`, `createUndiciClient`, `createUndiciOriginDispatcher` | Native stream errors return through Fetch, without EventEmitter special-case process failure; stalled-body test. No separate JS Client/Pool objects exist. |
| `originalGlobalFetch`, `installedGlobalFetch`, conditional `undici.install` | One replaceable pi-ai default Fetch authority; explicit request Fetch injections stay separate. Installing configured clients changes default provider traffic. |

Current-pin proof at 567abb2c7: all ten native HTTP tests GREEN in `suite_core_3` (`/tmp/runtime-services-green-http.log`); frozen parse/format differential GREEN in `suite_core_2` at ccb73a6d2 (`/tmp/runtime-services-green-leaves.log`). No parser/formatter behavior changed afterward. Removed the unused old-only autoSelectFamilyAttemptTimeout accessor/constant: neither exists in the common pin; no callers.

Parent decision 2026-10-25 supersedes the earlier injection-only deviation: configure installs the default dispatcher, while retaining its returned handle. Gap: pathological input types, numeric extremes and Node/Undici scheduling/fault details. Native `u64` timeout representation excludes oversized values; normal timeout inputs remain exact. No live-provider proof or full HTTP implementation acceptance claimed by this module audit.

## Main-lane HTTP authority correction (2026-10-25)

`configure_http_dispatcher` previously constructed a client without installing it; a loopback provider request ignored global httpProxy and reached the origin directly. Native RED `/tmp/settings-models-http-authority-red.log` records that concrete response. GREEN `/tmp/settings-models-http-authority-green.log` observes the actual OpenAI-completions request at a loopback proxy, returns and parses its SSE response, then reconfigures and proves the default client enforces a new 40ms body idle timeout. No live endpoint or external DNS is used.

`pi_ai::http` now has one replaceable default Fetch slot, not separate DEFAULT/CLIENT OnceLocks. The configure API installs the new client before returning. Existing callers compile unchanged; request-level overrides remain explicit. Configured clients capture lowercase/uppercase HTTP/HTTPS proxy URLs from process_env with nullish precedence, HTTPS uses HTTP proxy when absent/empty, and NO_PROXY is read dynamically. Host/subdomain/port and bracketed IPv6 selection were audited against frozen undici EnvHttpProxyAgent; no proxy-from-env ALL_PROXY behavior was substituted. Native HTTP/1-only and read timeout options remain on that same client. [Contract](../../specs/http-dispatcher.md).

Bug hunt 2026-11-30: `pi-ai/src/http/environment_proxy.rs` (EnvHttpProxyAgent NO_PROXY) follows the pinned undici `#parseNoProxy`/`#shouldProxy`: a bare `*` entry anywhere in the list bypasses all hosts (port-scoped `*:80` only that port), `*.example.com` excludes the apex, and trailing root-label dots on the target and entries are dropped. Proof: `environment_proxy::tests::matches_pinned_undici_no_proxy_semantics`.
- w26 re-check: NO_PROXY `*` anywhere in the list, `*.host` subdomain-only and trailing-dot hosts already follow pinned Undici `#shouldProxy`/`#parseNoProxy` (`pi-ai/src/http/environment_proxy.rs`).

## Bundled extension requests

At `0da55c1d3`, `main.ts` replaces the bootstrap dispatcher after loading runtime
settings. Codex usage and Supervisor due-task requests call global `fetch`; the
Claude bridge usage runtime also obtains global `fetch`. The pinned Undici fetch
uses the installed dispatcher even when the function was saved earlier.

Rust's Codex usage, Supervisor due-task delivery, and Claude bridge usage now
share `pi_ai::http::global_fetch()`. The handle selects the installed client for
each request. Explicit overrides and the configured client handles returned to
other callers are unchanged.

`bundled_usage_uses_the_runtime_http_idle_timeout` runs `/usage` through the real
CLI with a 500 ms setting and a loopback HTTP proxy that withholds CONNECT
response headers. It checks the command error before releasing the socket.
