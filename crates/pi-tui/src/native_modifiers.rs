//! Native modifier-key queries. No platform-native helper is loaded; all queries
//! return `false`.

/// Modifier keys queried by the native helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModifierKey {
    Shift,
    Command,
    Control,
    Option,
}

/// Whether the platform-native helper reports the modifier as pressed.
/// Returns `false` because no platform-native helper is loaded.
pub fn is_native_modifier_pressed(_key: ModifierKey) -> bool {
    false
}
