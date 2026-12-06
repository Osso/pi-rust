# Configured default HTTP dispatcher

Preserve frozen `core/http-dispatcher.ts` behavior through one [HTTP authority](../porting/traceability/http-dispatcher.md).

## What it must do

- [x] Installing a dispatcher changes subsequent default provider and bundled extension traffic, including requests from extensions loaded before reconfiguration.
- [x] A global settings proxy reaches real provider requests through the process-env overlay.
- [x] Reconfiguration replaces the installed idle timeout; zero disables it.
- [x] Explicit per-request Fetch overrides remain independent.
- [x] Match EnvHttpProxyAgent lowercase/uppercase precedence, HTTPS-to-HTTP proxy selection, dynamic NO_PROXY host/subdomain/port exclusions and HTTP/1-only selection.

## How it works

- [HTTP trace](../porting/traceability/http-dispatcher.md).

## Implementation inventory

- `crates/pi-ai/src/http.rs`: shared replaceable default Fetch and configured clients.
- `crates/pi-ai/src/http/environment_proxy.rs`: frozen environment-proxy selection.
- `crates/pi-coding-agent-settings/src/core/http_dispatcher.rs`: timeout validation and installation.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/http_dispatcher.rs`: isolated-process real provider/proxy and reconfigured-default idle timeout; existing timeout and helper tests.
- `crates/pi-coding-agent/tests/codex_usage_extension.rs`: the bundled `/usage` command uses the runtime idle timeout for a loopback proxy.
- `crates/pi-ai/src/http/environment_proxy.rs` unit tests: `lowercase_proxy_variables_win_even_when_empty`, `https_targets_fall_back_to_the_http_proxy`, and `matches_pinned_undici_no_proxy_semantics` cover proxy precedence, fallback, and NO_PROXY matching.
- `crates/pi-ai/tests/http.rs::http1_only_excludes_http2_from_tls_protocol_offer`: the configured HTTP/1-only client offers only HTTP/1.1 in a real loopback TLS ClientHello; the unrestricted client also offers HTTP/2.
- `crates/pi-ai/tests/image_catalog_http.rs::generator_reads_real_chunked_http_and_writes_lossless_native_file`: the HTTP/1-only client sends an HTTP/1.1 request and reads a chunked response.

## Known gaps (current cycle)

None.

## Out of scope

Adversarial input, numeric extremes and Node/Undici runtime faults follow repository approvals.
