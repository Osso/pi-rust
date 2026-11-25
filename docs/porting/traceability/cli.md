# cli traceability

Source: `packages/ai/src/cli.ts` at `258073c32`.

GAP (user decision 2026-10-18, revalidated against the current pin on 2026-11-25): the standalone `pi-ai` package binary (`list`, `login` writing `./auth.json`) is unused by Pi and is not ported. Provider OAuth login is available through the `pi` CLI login command.

## Re-pin 258073c32 delta

Commit `62f5abfc9` replaces indexed option/provider loops with `.entries()` and checks the selected provider through `PROVIDERS[index]` instead of separate bounds checks. The output text and valid selections are unchanged. Invalid selections now take the explicit `Invalid selection` path for every non-index value, including `NaN`. This is confined to the waived standalone binary; no Rust fallback or duplicate CLI was added.
