# oauth / bun-oauth / extension-oauth-types traceability

> **Scope after the [direct-provider removal decision](../../specs/retired-direct-providers.md).** The old Bun and legacy Copilot references below are historical; the native port does not expose the retired Copilot flow.

Pinned sources at `532f7d12cd19235081bd4d6e425bde185652d86f`:

- `packages/ai/src/oauth.ts`
- `packages/ai/src/bun-oauth.ts`
- `packages/ai/src/compat/extension-oauth-types.ts`

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `oauth.ts` | Type-only barrel: `OAuthAuthInfo`, `OAuthCredentials`, `OAuthDeviceCodeInfo`, `OAuthLoginCallbacks`, `OAuthPrompt`, `OAuthSelectOption`, `OAuthSelectPrompt`. No runtime values. | `crate::oauth` re-exports the compat types; no runtime behavior to test. |
| `extension-oauth-types.ts` | Legacy callback interfaces, optional progress/manual-code/select/signal members, credential alias. | `compat::extension_oauth_types` structs and `OAuthLoginCallbacks` trait with default optional methods; `OAuthCredentials` aliases `auth::OAuthCredential`. |
| `bun-oauth.ts` | `registerBunOAuthFlows` registers all bundled flows. | `bun_oauth::register_bun_oauth_flows`; `loader_registry_defaults_overrides_and_bun_registration`. |

## Exclusions and discrepancies

- `oauth.ts` is type-only in TypeScript and therefore has no differential runtime surface.
- `registerBunOAuthFlows` registers a GitHub Copilot placeholder because that flow is not ported in this slice.
- The extension callback interface is typed; JavaScript callers may pass partial objects with optional members. Rust callers implement the trait, with optional members expressed as default methods.
- Bug-hunt fix (w38): pasted `?code=…` query input drops the leading `?` (URLSearchParams); token responses decode through the shared BOM-stripping `decode_utf8_body` (`Response#text`). Tests `pasted_query_string_with_leading_question_mark_yields_code_and_state`, `anthropic_token_response_with_utf8_bom_is_accepted`.

- gap (OS/runtime fault shape, w78-login-logout-ui 2): with `PI_OAUTH_CALLBACK_HOST` set to a hostname that resolves to several loopback addresses, Tokio binds the next free address where Node fails EADDRINUSE on the first.
