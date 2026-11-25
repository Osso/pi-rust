# node-http-proxy traceability

Source: `packages/ai/src/utils/node-http-proxy.ts` at `258073c32`.
Rust: `crates/pi-ai/src/utils/node_http_proxy.rs`.
Tests: `crates/pi-ai/tests/node_http_proxy.rs` (16 behavioral, including three real local-socket `Fetch` tests), one Rust unit test, and `crates/pi-ai/tests/differential_node_http_proxy.rs` (2 tests; expanded target/env matrix vs pinned TS on Node v26.11.1).

## Representation
- `resolveHttpProxyUrlForTarget(targetUrl, env?)` → `resolve_http_proxy_url_for_target(&str, Option<&ProviderEnv>) -> Result<Option<Url>, ProxyError>`. The TypeScript `URL` input overload is not part of the typed Rust API; callers pass the string form.
- Testable form `resolve_http_proxy_url_for_target_with(target, env, process_env)` injects the process environment (Rust tests cannot mutate process-global env under `unsafe_code = "forbid"`).
- `URL.toString()` is reproduced with `url::Url::to_string`.
- `UNSUPPORTED_PROXY_PROTOCOL_MESSAGE` is a pinned `&str`.
- Errors: `ProxyError::InvalidProxyUrl { proxy, message }` renders `Invalid proxy URL "<proxy>": <message>`; `UnsupportedProxyProtocol { protocol }` renders the pinned message plus `Got <scheme>:`.
- `proxy_fetch(env)` is the `Fetch` wrapper required by the slice: it selects a proxy per request URL and sends through a reqwest client configured with `reqwest::Proxy::all`. Requests without a proxy use the shared default client.

## Symbols / branches → proof
| TS | Rust | Test |
|---|---|---|
| `DEFAULT_PROXY_PORTS` | `default_proxy_port` | `no_proxy_port_matching_uses_protocol_defaults`, differential (ws/wss/ftp/gopher) |
| `getProxyEnv` order: scoped lower → scoped upper → process lower → process upper, `\|\|` truthiness | `get_proxy_env` | `scoped_proxy_aliases_win_over_process_aliases`, `lowercase_scoped_proxy_wins_over_uppercase_scoped_proxy`, `scoped_empty_values_fall_through_to_process_values`, differential |
| invalid target URL / no protocol or host → `undefined` | `Url::parse().ok()?` + `host()?` | `non_http_targets_are_not_proxied`, differential (`not a url`, `mailto:`) |
| `stripBrackets(hostname \|\| host.replace(...))` | `target_host_and_port` + `strip_brackets` | `ipv6_hosts_are_normalized_for_no_proxy_matching`, differential (ports, IPv6) |
| `parseInt(port) \|\| DEFAULT_PROXY_PORTS[protocol] \|\| 0` | `parsed.port().or_else(default)` | `no_proxy_port_matching_uses_protocol_defaults`, differential |
| `NO_PROXY` empty → proxy | `should_proxy_hostname` first branch | `resolves_https_proxy_from_process_environment`, differential |
| `NO_PROXY === "*"` → no proxy | second branch | `no_proxy_supports_wildcards_domains_ports_and_separators`, differential |
| `parseNoProxyEntry`: trim/lowercase, bracket host, bare IPv6, one-colon `parseInt`, invalid-port fallback | `parse_no_proxy_entry`, `parse_int` | expanded native table and differential matrix |
| split `/[,\s]/`, empty entries ignored | UTF-16 split on comma or `is_js_whitespace_unit` | `no_proxy_supports_wildcards_domains_ports_and_separators`, differential |
| parsed port mismatch keeps proxying | `no_proxy_entry_matches` port branch | same tests |
| exact hostname **or `.${domain}` suffix** match for every entry | `no_proxy_entry_matches` equality/suffix branch | plain root/subdomain cases in the native table and differential matrix |
| `*.` strip two; leading `.` or `*` strip one; empty domain ignored | `no_proxy_entry_matches` prefix branches | wildcard/empty-domain cases in the native table and differential |
| `${protocol}_proxy` then `all_proxy` | `get_proxy_for_url` | `all_proxy_is_the_fallback`, differential |
| scheme-less proxy gets `${protocol}://` | `get_proxy_for_url` | `proxy_without_scheme_gets_the_target_protocol`, differential |
| invalid proxy URL throws | `Url::parse` error mapping | `invalid_proxy_urls_are_reported_with_the_quoted_value` |
| non-http(s) proxy protocol throws | scheme check | `socks_and_pac_proxies_are_rejected`, differential (SOCKS5) |
| `Fetch` proxy application | `ProxyFetch` | `proxy_fetch_routes_through_the_selected_proxy`, `proxy_fetch_honors_no_proxy_exclusions`, `proxy_fetch_reports_invalid_proxy_configuration` |

## Gaps
- The invalid-proxy-URL error detail comes from the `url` crate, not Node's WHATWG `URL` parser, so the suffix after `Invalid proxy URL "<value>":` is not byte-identical. The prefix, quoted value, and throw behavior are tested; invalid proxy URLs are excluded from the differential.
- `new URL(targetUrl)` accepts a `URL` instance; the Rust API is string-only (typed-API exclusion).

## Discrepancies
- None in the re-pin delta. `NO_PROXY` matching now retains exact UTF-16 units through lowercase, trim, split, host and port parsing; no lossy string conversion is used.

## Re-pin 258073c32 delta
Commit `1f443d5be` changes plain domains from exact-only matches to root-and-subdomain matches, and adds bracket-aware IPv6 plus `Number.parseInt` port parsing. The native table covers root/subdomain boundaries, wildcard forms, default/explicit/mismatched ports, bracketed and bare IPv6, invalid and prefixed port text, case folding and empty entries. The pinned-source differential exercises each scoped rule against HTTP, HTTPS, subdomain and IPv6 targets. The prior assertion that `example.com,,,` does not exclude `api.example.com` was updated to the new frozen result; it was not weakened.
