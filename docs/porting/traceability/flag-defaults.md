# extensions/flag-defaults.ts traceability

Pinned source: `packages/coding-agent/src/core/extensions/flag-defaults.ts` at `258073c32`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `applyFlagDefaultsInOrder` | Use a fresh owned-name set for each call; the first extension in final order owns each flag | `apply_flag_defaults_in_order` iterates the supplied extensions and their flag maps in order. |
| First owner has a default | Overwrite the runtime value with that default | `ExtensionRuntime::set_flag_value`; resource-loader test asserts project `false` replaces pre-trust user `true`. |
| First owner has no default | Delete the runtime value | `ExtensionRuntime::remove_flag_value`; the same test asserts the project flag with no default removes the user value. |
| Repeated application | Recompute from the supplied list; leave undeclared names untouched | `flag_defaults_recompute_first_owner_and_delete_absent_defaults` calls the helper repeatedly and checks an unrelated value remains. |
| Registration-time ownership | Record a flag name even when its first definition has no default; later definitions do not replace its default | `ExtensionRuntime::register_flag_definition`; `first_flag_registration_owns_default_even_without_a_value`. |
| Factory rollback | Restore registered names with values, providers, and listeners | `FactoryRegistrationRollback`; `failed_factory_releases_flag_name_ownership`. |

## Re-pin finding (258073c32)

VERIFIED: native registration previously stored only defaults that existed, so a later extension could supply a default for a name first declared without one. The native pre-trust loader also rebuilt final extension order without reapplying defaults. Registration now tracks name ownership, and the final-order helper overwrites or removes values after the trust decision.

## Proof

- Registration/helper tests pass 3/3.
- The resource-loader boundary test passes 1/1.
- Full target and static checks are recorded in the lane ledger; the independent integration gate remains open.
