# Resource-loader constructor errors

Match frozen `resource-loader.ts:302–311` at the [common pin](../porting/source-lock.json).

- Constructor path resolution must throw its original error, never silently retain the unresolved input.
- Settings/default-package-manager construction errors retain the original callback/native value. Do not replace them with message strings or fresh generic Errors.
- SDK, session-services, supervisor and project-trust caller adapters preserve that carrier until an explicit source catch/display boundary.
- In particular, HOME-unset NSS errors retain SystemError branding, message, code, errno, syscall and info fields. The shared [homedir authority's approved failure gap](../porting/traceability/node-os.md) is unchanged.

## Known gaps

- [ ] Restore native coverage for the HOME-unset NSS failure at the constructor, SDK, session services and project-trust loader boundaries. `resource_loader_constructor_errors` contains only the ignored `resource_loader_constructor_nss_child`. No current test starts that child. The [historical comparison](../porting/traceability/resource-loader.md#constructor-error-carrier) is not an active test.

## Out of scope

The constructor slice does not revalidate other resource-loader helpers or reload diagnostics.
