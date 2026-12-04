# Retired direct providers

User decision: Pi Rust does not support direct Mistral, Amazon Bedrock, Azure OpenAI, or GitHub Copilot integration. This decision supersedes the earlier port contracts and does not change the [TypeScript source pin](../porting/source-lock.json).

## What it must do

- [x] Exclude the direct `mistral`, `amazon-bedrock`, `azure-openai-responses`, and `github-copilot` integrations from native built-in discovery, configuration, login, and dispatch. Do not expose retired adapters, option types, legacy stream aliases, credential lookup, or provider-specific CLI help and setup. Azure OpenAI had no built-in catalog or factory at the pin, but its direct API adapter was still present.
- [x] Do not embed or regenerate catalogs for the retired integrations. Preserve each model under every retained provider that hosts it, including gateway catalogs. Filter by the direct integration, not model IDs, vendor names, or model families. Keep the [chat catalog contract](chat-catalogs.md) and shared APIs for retained providers.
- [x] Keep support for arbitrary custom provider IDs through supported APIs. A custom ID does not enable a retired adapter, credential flow, or provider-specific behavior.

## Port coverage and historical proof

The [coverage matrix](../porting/coverage.md) keeps all pinned source rows and line counts. Dedicated retired modules are `gap`; shared modules keep their status and identify the retired branches separately. Azure's old-only provider factory and catalog remain outside the active source totals.

The pre-removal traces for [Mistral](../porting/traceability/mistral-conversations.md), [Bedrock](../porting/traceability/bedrock-converse-stream.md), [Azure OpenAI](../porting/traceability/azure-openai-responses.md), and [GitHub Copilot](../porting/traceability/providers-github-copilot.md) are historical evidence. Their passing comparisons do not validate the post-removal Rust tree.
