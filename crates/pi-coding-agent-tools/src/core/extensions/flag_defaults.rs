//! Final flag-default ordering (`core/extensions/flag-defaults.ts`).

use std::collections::HashSet;

use super::extension_runtime::ExtensionRuntime;
use super::types::Extension;

/// Reapply defaults from the final extension order. The first extension that declares a flag owns
/// its value; an absent default removes any value registered during pre-trust loading.
pub fn apply_flag_defaults_in_order(extensions: &[Extension], runtime: &ExtensionRuntime) {
    let mut owned = HashSet::new();
    for extension in extensions {
        for (name, flag) in &extension.read().flags {
            if !owned.insert(name.clone()) {
                continue;
            }
            match &flag.default {
                Some(default) => runtime.set_flag_value(name, default.clone()),
                None => runtime.remove_flag_value(name),
            }
        }
    }
}
