//! The keybinding registry keeps definitions and user bindings in insertion order
//! because conflict order is observable through [`KeybindingsManager::get_conflicts`].

use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use crate::key_id::canonical_key_id;
use crate::keys::{is_known_key_id, matches_key};
use pi_js_compat::js_json::JsString;

/// Key identifier accepted by [`matches_key`].
pub type KeyId = JsString;

/// Keybinding name (`Keybinding = keyof Keybindings`).
pub type Keybinding = JsString;

/// Keybinding registry: definitions in declaration order, including those
/// returned by [`tui_keybindings`].
pub type Keybindings = Vec<(JsString, KeybindingDefinition)>;

/// `KeybindingDefinitions` (`Record<string, KeybindingDefinition>`).
pub type KeybindingDefinitions = Vec<(JsString, KeybindingDefinition)>;

/// One keybinding definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindingDefinition {
    pub default_keys: Vec<KeyId>,
    pub description: Option<JsString>,
}

/// User overrides as ordered id/keys pairs. Absent ids keep defaults.
///
/// Keep the pairs ordered so conflict reporting preserves claimant order.
pub type KeybindingsConfig = Vec<(JsString, Vec<KeyId>)>;

/// A key claimed by more than one user binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindingConflict {
    pub key: KeyId,
    pub keybindings: Vec<JsString>,
}

fn definition(default_keys: &[&str], description: &str) -> KeybindingDefinition {
    KeybindingDefinition {
        default_keys: default_keys.iter().map(|key| JsString::from(*key)).collect(),
        description: Some(description.into()),
    }
}

/// The built-in `TUI_KEYBINDINGS` table.
pub fn tui_keybindings() -> Vec<(JsString, KeybindingDefinition)> {
    let entries: Vec<(&str, KeybindingDefinition)> = vec![
        ("tui.editor.cursorUp", definition(&["up"], "Move cursor up")),
        ("tui.editor.cursorDown", definition(&["down"], "Move cursor down")),
        (
            "tui.editor.cursorLeft",
            definition(&["left", "ctrl+b"], "Move cursor left"),
        ),
        (
            "tui.editor.cursorRight",
            definition(&["right", "ctrl+f"], "Move cursor right"),
        ),
        (
            "tui.editor.cursorWordLeft",
            definition(&["alt+left", "ctrl+left", "alt+b"], "Move cursor word left"),
        ),
        (
            "tui.editor.cursorWordRight",
            definition(&["alt+right", "ctrl+right", "alt+f"], "Move cursor word right"),
        ),
        (
            "tui.editor.cursorLineStart",
            definition(&["home", "ctrl+a"], "Move to line start"),
        ),
        (
            "tui.editor.cursorLineEnd",
            definition(&["end", "ctrl+e"], "Move to line end"),
        ),
        (
            "tui.editor.jumpForward",
            definition(&["ctrl+]"], "Jump forward to character"),
        ),
        (
            "tui.editor.jumpBackward",
            definition(&["ctrl+alt+]"], "Jump backward to character"),
        ),
        ("tui.editor.pageUp", definition(&["pageUp"], "Page up")),
        ("tui.editor.pageDown", definition(&["pageDown"], "Page down")),
        (
            "tui.editor.deleteCharBackward",
            definition(&["backspace", "shift+backspace"], "Delete character backward"),
        ),
        (
            "tui.editor.deleteCharForward",
            definition(&["delete", "shift+delete", "ctrl+d"], "Delete character forward"),
        ),
        (
            "tui.editor.deleteWordBackward",
            definition(&["ctrl+w", "alt+backspace"], "Delete word backward"),
        ),
        (
            "tui.editor.deleteWordForward",
            definition(&["alt+d", "alt+delete"], "Delete word forward"),
        ),
        (
            "tui.editor.deleteToLineStart",
            definition(&["ctrl+u"], "Delete to line start"),
        ),
        (
            "tui.editor.deleteToLineEnd",
            definition(&["ctrl+k"], "Delete to line end"),
        ),
        ("tui.editor.yank", definition(&["ctrl+y"], "Yank")),
        ("tui.editor.yankPop", definition(&["alt+y"], "Yank pop")),
        ("tui.editor.undo", definition(&["ctrl+-"], "Undo")),
        (
            "tui.editor.historySearch",
            definition(&["ctrl+r"], "Reverse search prompt history"),
        ),
        (
            "tui.input.newLine",
            definition(&["shift+enter", "ctrl+j"], "Insert newline"),
        ),
        ("tui.input.submit", definition(&["enter"], "Submit input")),
        ("tui.input.tab", definition(&["tab"], "Tab / autocomplete")),
        ("tui.input.copy", definition(&["ctrl+c"], "Copy selection")),
        ("tui.select.up", definition(&["up"], "Move selection up")),
        ("tui.select.down", definition(&["down"], "Move selection down")),
        ("tui.select.pageUp", definition(&["pageUp"], "Selection page up")),
        ("tui.select.pageDown", definition(&["pageDown"], "Selection page down")),
        ("tui.select.confirm", definition(&["enter"], "Confirm selection")),
        (
            "tui.select.cancel",
            definition(&["escape", "ctrl+c"], "Cancel selection"),
        ),
    ];
    entries.into_iter().map(|(id, value)| (id.into(), value)).collect()
}

/// User keys without duplicates or names that no input can match.
fn usable_user_keys(keys: &Vec<KeyId>) -> Vec<KeyId> {
    normalize_keys(Some(keys))
        .into_iter()
        .filter(|key| is_known_key_id(key))
        .collect()
}

fn normalize_keys(keys: Option<&Vec<KeyId>>) -> Vec<KeyId> {
    let mut seen = std::collections::HashSet::new();
    keys.into_iter()
        .flatten()
        .filter(|key| seen.insert((*key).clone()))
        .cloned()
        .collect()
}

/// Shared manager identity; cloning preserves mutations like a JS object reference.
#[derive(Debug, Clone)]
pub struct KeybindingsManager {
    definitions: Arc<KeybindingDefinitions>,
    state: Arc<Mutex<KeybindingState>>,
}

#[derive(Debug)]
struct KeybindingState {
    user_bindings: KeybindingsConfig,
    keys_by_id: Vec<(JsString, Vec<KeyId>)>,
    conflicts: Vec<KeybindingConflict>,
}

impl KeybindingsManager {
    pub fn new(definitions: Vec<(JsString, KeybindingDefinition)>, user_bindings: KeybindingsConfig) -> Self {
        let manager = Self {
            definitions: Arc::new(definitions),
            state: Arc::new(Mutex::new(KeybindingState {
                user_bindings,
                keys_by_id: Vec::new(),
                conflicts: Vec::new(),
            })),
        };
        manager.rebuild();
        manager
    }

    fn lock_state(&self) -> MutexGuard<'_, KeybindingState> {
        self.state.lock().expect("keybinding state lock poisoned")
    }

    fn rebuild(&self) {
        let mut guard = self.lock_state();
        let state = &mut *guard;
        state.keys_by_id.clear();
        state.conflicts.clear();

        state.conflicts = self.collect_conflicts(&state.user_bindings);

        for (id, definition) in self.definitions.iter() {
            let keys = match state
                .user_bindings
                .iter()
                .find(|(binding, _)| binding == id)
                .map(|(_, keys)| keys)
            {
                Some(user_keys) => usable_user_keys(user_keys),
                None => normalize_keys(Some(&definition.default_keys)),
            };
            state.keys_by_id.push((id.clone(), keys));
        }
    }

    fn collect_conflicts(&self, bindings: &KeybindingsConfig) -> Vec<KeybindingConflict> {
        let mut user_claims: Vec<(KeyId, Vec<JsString>)> = Vec::new();
        let mut positions = std::collections::HashMap::new();
        let mut seen = std::collections::HashSet::new();
        for (keybinding, keys) in bindings {
            if !self.definitions.iter().any(|(id, _)| id == keybinding) {
                continue;
            }
            for key in usable_user_keys(keys).into_iter().map(canonical_key_id) {
                if !seen.insert((key.clone(), keybinding.clone())) {
                    continue;
                }
                let pos = *positions.entry(key.clone()).or_insert_with(|| {
                    user_claims.push((key, Vec::new()));
                    user_claims.len() - 1
                });
                user_claims[pos].1.push(keybinding.clone());
            }
        }
        user_claims
            .into_iter()
            .filter(|(_, claims)| claims.len() > 1)
            .map(|(key, keybindings)| KeybindingConflict { key, keybindings })
            .collect()
    }

    pub fn matches(&self, data: impl Into<JsString>, keybinding: impl Into<JsString>) -> bool {
        let data = data.into();
        self.get_keys(keybinding).iter().any(|key| matches_key(&data, key))
    }

    pub fn get_keys(&self, keybinding: impl Into<JsString>) -> Vec<KeyId> {
        let keybinding = keybinding.into();
        self.lock_state()
            .keys_by_id
            .iter()
            .find(|(id, _)| id == &keybinding)
            .map(|(_, keys)| keys.clone())
            .unwrap_or_default()
    }

    pub fn get_definition(&self, keybinding: impl Into<JsString>) -> Option<&KeybindingDefinition> {
        let keybinding = keybinding.into();
        self.definitions
            .iter()
            .find(|(id, _)| id == &keybinding)
            .map(|(_, definition)| definition)
    }

    pub fn get_conflicts(&self) -> Vec<KeybindingConflict> {
        self.lock_state().conflicts.clone()
    }

    pub fn set_user_bindings(&mut self, user_bindings: KeybindingsConfig) {
        self.lock_state().user_bindings = user_bindings;
        self.rebuild();
    }

    pub fn get_user_bindings(&self) -> KeybindingsConfig {
        self.lock_state().user_bindings.clone()
    }

    /// Resolved keys for every definition, in definition order.
    pub fn get_resolved_bindings(&self) -> Vec<(JsString, Vec<KeyId>)> {
        self.lock_state().keys_by_id.clone()
    }
}

fn global_keybindings() -> &'static Mutex<Option<KeybindingsManager>> {
    static GLOBAL: OnceLock<Mutex<Option<KeybindingsManager>>> = OnceLock::new();
    GLOBAL.get_or_init(|| Mutex::new(None))
}

/// Install the process-wide keybinding manager.
pub fn set_keybindings(keybindings: KeybindingsManager) {
    *global_keybindings().lock().expect("keybinding registry lock poisoned") = Some(keybindings);
}

/// Return the process-wide manager, creating the default one on first use.
pub fn get_keybindings() -> KeybindingsManager {
    let mut guard = global_keybindings().lock().expect("keybinding registry lock poisoned");
    guard
        .get_or_insert_with(|| KeybindingsManager::new(tui_keybindings(), KeybindingsConfig::new()))
        .clone()
}
