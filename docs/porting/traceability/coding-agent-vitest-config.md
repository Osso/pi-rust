# coding-agent Vitest configuration

| Frozen source | Status | Boundary |
| --- | --- | --- |
| `coding-agent/vitest.config.ts` at `258073c32` | gap | **VERIFIED (pinned source diff):** adds an alias from `@earendil-works/pi-coding-agent` to local `src/index.ts`. The alias changes Vitest module resolution only; Rust behavior tests use Cargo targets, so the existing test-toolchain gap remains. |

GAP (user decision 2026-10-25, revalidated at pin `258073c32`): Vitest setup, timeout, dependency externalization, and source aliases are JavaScript test-toolchain behavior. Rust has no Vitest configuration counterpart.
