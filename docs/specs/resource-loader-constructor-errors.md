# Resource-loader constructor errors

- Constructor path resolution must throw its original error, never silently retain the unresolved input.
- Settings/default-package-manager construction errors retain the original callback/native value. Do not replace them with message strings or fresh generic Errors.
- SDK, session-services, supervisor and project-trust caller adapters preserve that carrier until an explicit source catch/display boundary.
- In particular, HOME-unset NSS errors retain SystemError branding, message, code, errno, syscall and info fields. The shared [homedir authority's approved failure gap](../porting/traceability/node-os.md) is unchanged.

## Native test

On Linux, `resource_loader_constructor_errors::home_lookup_failure_survives_loader_construction` unsets `HOME` in the child and uses the existing child-only `EIO` fixture. It compares the error from the constructor, SDK, session services and project-trust loader with the original `SystemError`, including its branding, message, code, errno, syscall and info fields.

## Out of scope

The constructor slice does not revalidate other resource-loader helpers or reload diagnostics.
