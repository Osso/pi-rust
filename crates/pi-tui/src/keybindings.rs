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

/// The built-in `TUI_KEYBINDINGS` table: id, default keys and description.
const TUI_KEYBINDINGS: &[(&str, &[&str], &str)] = &[
    ("tui.editor.cursorUp", &["up"], "Move cursor up"),
    ("tui.editor.cursorDown", &["down"], "Move cursor down"),
    ("tui.editor.cursorLeft", &["left", "ctrl+b"], "Move cursor left"),
    ("tui.editor.cursorRight", &["right", "ctrl+f"], "Move cursor right"),
    (
        "tui.editor.cursorWordLeft",
        &["alt+left", "ctrl+left", "alt+b"],
        "Move cursor word left",
    ),
    (
        "tui.editor.cursorWordRight",
        &["alt+right", "ctrl+right", "alt+f"],
        "Move cursor word right",
    ),
    ("tui.editor.cursorLineStart", &["home", "ctrl+a"], "Move to line start"),
    ("tui.editor.cursorLineEnd", &["end", "ctrl+e"], "Move to line end"),
    ("tui.editor.jumpForward", &["ctrl+]"], "Jump forward to character"),
    ("tui.editor.jumpBackward", &["ctrl+alt+]"], "Jump backward to character"),
    ("tui.editor.pageUp", &["pageUp"], "Page up"),
    ("tui.editor.pageDown", &["pageDown"], "Page down"),
    (
        "tui.editor.deleteCharBackward",
        &["backspace", "shift+backspace"],
        "Delete character backward",
    ),
    (
        "tui.editor.deleteCharForward",
        &["delete", "shift+delete", "ctrl+d"],
        "Delete character forward",
    ),
    (
        "tui.editor.deleteWordBackward",
        &["ctrl+w", "alt+backspace"],
        "Delete word backward",
    ),
    (
        "tui.editor.deleteWordForward",
        &["alt+d", "alt+delete"],
        "Delete word forward",
    ),
    ("tui.editor.deleteToLineStart", &["ctrl+u"], "Delete to line start"),
    ("tui.editor.deleteToLineEnd", &["ctrl+k"], "Delete to line end"),
    ("tui.editor.yank", &["ctrl+y"], "Yank"),
    ("tui.editor.yankPop", &["alt+y"], "Yank pop"),
    ("tui.editor.undo", &["ctrl+-"], "Undo"),
    ("tui.editor.historySearch", &["ctrl+r"], "Reverse search prompt history"),
    ("tui.input.newLine", &["shift+enter", "ctrl+j"], "Insert newline"),
    ("tui.input.submit", &["enter"], "Submit input"),
    ("tui.input.tab", &["tab"], "Tab / autocomplete"),
    ("tui.input.copy", &["ctrl+c"], "Copy selection"),
    ("tui.select.up", &["up"], "Move selection up"),
    ("tui.select.down", &["down"], "Move selection down"),
    ("tui.select.pageUp", &["pageUp"], "Selection page up"),
    ("tui.select.pageDown", &["pageDown"], "Selection page down"),
    ("tui.select.confirm", &["enter"], "Confirm selection"),
    ("tui.select.cancel", &["escape", "ctrl+c"], "Cancel selection"),
];

/// The built-in `TUI_KEYBINDINGS` table.
pub fn tui_keybindings() -> Vec<(JsString, KeybindingDefinition)> {
    TUI_KEYBINDINGS
        .iter()
        .map(|(id, default_keys, description)| {
            let definition = KeybindingDefinition {
                default_keys: default_keys.iter().map(|key| JsString::from(*key)).collect(),
                description: Some((*description).into()),
            };
            (JsString::from(*id), definition)
        })
        .collect()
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
