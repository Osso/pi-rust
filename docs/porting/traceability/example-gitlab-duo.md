# index.ts — common-pin audit

Frozen: `packages/coding-agent/examples/extensions/custom-provider-gitlab-duo/index.ts`, `4f9e6f8a4`. Native: `crates/pi-coding-agent/examples/extensions/custom_provider_gitlab_duo.rs and models.json`.

## Export and branch coverage

MODELS and model map; direct-token cache TTL/hit/fetch/403/general error/invalidation; PKCE/login callback URL/code and refresh forms/expiry; stream key/model gates, backend URLs, replacement auth/headers, Anthropic adaptive thinking, event forwarding and Error.message/String catch; exact ProviderConfigInput registration. Native token/header values retain raw units; opaque header-name rejection and uncaught conversion boundaries retain existing classification.

## Proof and limits

`example_gitlab_duo` passes against the current frozen module: `/tmp/triage2-example_gitlab_duo-audit.log`. [Detailed behavioral fixture mapping](extension-examples-n.md). Audit revalidates the module logic and visible output, not live providers or OS-fault behavior. Native embedding/owned snapshot and en-US locale mappings remain within the standing approvals.

### Uncaught conversion: process deadline (2026-12-02)

- **VERIFIED:** `target/gate-b7678e082-nextest.log:2552–2558` records the 15.05 s timeout and SIGKILL, not a provider error or a startup trace. The frozen GitLab module and `core/extensions/loader.ts` are unchanged between `b7678e082` and `a2aa64529`.
- **VERIFIED:** On `a2aa64529`, the original test passed in 12.90 s in a fresh sandbox. Pinning that same test and one busy worker to one CPU reproduced the kill at 15.04 s. In a separate cold process, the first metadata response took 15.110 s; the conversion request sent to that same process then exited 1 in 0.142 s with empty stdout and the expected TypeError (Node v26.13.0).
- **INFERRED:** The fixed deadline included cold loader startup under contention. That explains the gate signature without a product change; the historical log alone does not establish a slowdown between releases.
- **VERIFIED:** The fatal request now calls the frozen `streamGitLabDuo` export with its first exported model. The test checks that the call returned before the TypeError, each stream push/end would be visible on stdout, stdout stays empty, and both real processes exit 1. Registration, OAuth and normal stream cases still use the real extension loader. The same one-CPU contention test passed in 5.64 s on pinned Node v26.11.1 with the original 15 s deadline.

Gap: exotic/wrong-typed input, OS faults, numeric extremes and runtime scheduling oddities follow the current parity bar; existing precise discrepancies remain in the linked mapping. No new dependency, API carrier, or semantic deviation.
