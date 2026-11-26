# Git package dependency repair

Git package updates must recover when a checkout has moved to a commit whose dependencies are not installed. The frozen source is `packages/coding-agent/src/core/git-package-dependencies.ts`; see the [package-manager notes](../wiki/systems/package-manager.md) and [source traceability](../porting/traceability/package-manager.md).

## What it must do

- [x] On an unchanged checkout, run the configured package-manager install when a valid `dependencies` object names a package that is missing from the checkout's `node_modules`.
- [x] If an update advances the checkout but dependency installation fails, a later update retries the install while a declared dependency remains missing.
- [x] Ignore dependency names whose resolved paths are outside the checkout's `node_modules`.
- [x] On an unchanged checkout, do not trigger dependency repair when `package.json` is absent, unreadable, or invalid, or when `dependencies` is absent, null, scalar, or an array.

## How it works

- [Package-manager source mapping and proof](../porting/traceability/package-manager.md).

## Implementation inventory

- `packages/coding-agent/src/core/git-package-dependencies.ts` — detects missing direct dependencies in a Git checkout.
- `packages/coding-agent/src/core/package-manager.ts` — retries installation after an update or when the checkout is already current.
- `crates/pi-coding-agent-packages/src/core/package_manager.rs` — native dependency detection and repair.
- `crates/pi-coding-agent/tests/package_manager_git.rs` — real-Git and fake-package-manager behavior tests.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/package_manager_git.rs::missing_git_dependencies_run_npm_install`
- `crates/pi-coding-agent/tests/package_manager_git.rs::git_dependency_install_retries_after_failed_update`
- `crates/pi-coding-agent/tests/package_manager_git.rs::absolute_git_dependency_name_does_not_trigger_repair`
- `crates/pi-coding-agent/tests/package_manager_git.rs::unusable_git_dependency_manifests_do_not_trigger_npm_install`

## Known gaps (current cycle)

None for this feature slice.

## Out of scope

- Detecting dependencies listed only in `devDependencies`, `optionalDependencies`, or `peerDependencies`; repair checks the direct `dependencies` object only.
