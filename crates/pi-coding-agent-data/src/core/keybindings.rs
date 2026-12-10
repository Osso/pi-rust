//! Coding-agent keybindings (`core/keybindings.ts`), layered on the TUI registry.

use pi_js_compat::js_json::JsValueParts;
use pi_js_compat::js_json::{JsObject, JsString, JsValue};
use pi_js_compat::node_fs::node_read_error;
use pi_tui::keybindings::{
    KeyId, KeybindingDefinition, KeybindingsConfig, KeybindingsManager as TuiKeybindingsManager, tui_keybindings,
};
use std::sync::{Arc, Mutex};

use crate::config::get_agent_dir;
use pi_js_compat::js_json;

/// Keys that suspend Pi; Windows has no job control.
const SUSPEND_KEYS: &[&str] = if cfg!(target_os = "windows") { &[] } else { &["ctrl+z"] };
/// Windows terminals reserve `ctrl+v` for text paste.
const PASTE_IMAGE_KEYS: &[&str] = if cfg!(target_os = "windows") {
    &["alt+v"]
} else {
    &["ctrl+v"]
};

/// Coding-agent bindings as `(id, default keys, description)`, merged after [`tui_keybindings`].
const APP_KEYBINDINGS: &[(&str, &[&str], &str)] = &[
    ("app.interrupt", &["escape"], "Cancel or abort"),
    ("app.clear", &["ctrl+c"], "Clear editor"),
    ("app.exit", &["ctrl+d"], "Exit when editor is empty"),
    ("app.suspend", SUSPEND_KEYS, "Suspend to background"),
    ("app.thinking.cycle", &["shift+tab"], "Cycle thinking level"),
    ("app.model.cycleForward", &["ctrl+p"], "Cycle to next model"),
    ("app.model.cycleBackward", &["shift+ctrl+p"], "Cycle to previous model"),
    ("app.model.select", &["ctrl+l"], "Open model selector"),
    ("app.tools.expand", &["ctrl+o"], "Toggle tool output"),
    ("app.tool.background", &["ctrl+b"], "Detach running tool to background"),
    ("app.thinking.toggle", &["ctrl+t"], "Toggle thinking blocks"),
    (
        "app.session.toggleNamedFilter",
        &["ctrl+n"],
        "Toggle named session filter",
    ),
    ("app.editor.external", &["ctrl+g"], "Open external editor"),
    ("app.message.followUp", &["alt+enter"], "Queue follow-up message"),
    ("app.message.dequeue", &["alt+up"], "Restore queued messages"),
    (
        "app.clipboard.pasteImage",
        PASTE_IMAGE_KEYS,
        "Paste image from clipboard",
    ),
    ("app.session.new", &[], "Start a new session"),
    ("app.session.tree", &[], "Open session tree"),
    ("app.session.fork", &[], "Fork current session"),
    ("app.session.resume", &[], "Resume a session"),
    (
        "app.tree.foldOrUp",
        &["ctrl+left", "alt+left"],
        "Fold tree branch or move up",
    ),
    (
        "app.tree.unfoldOrDown",
        &["ctrl+right", "alt+right"],
        "Unfold tree branch or move down",
    ),
    ("app.tree.editLabel", &["shift+l"], "Edit tree label"),
    (
        "app.tree.toggleLabelTimestamp",
        &["shift+t"],
        "Toggle tree label timestamps",
    ),
    ("app.session.togglePath", &["ctrl+p"], "Toggle session path display"),
    ("app.session.toggleSort", &["ctrl+s"], "Toggle session sort mode"),
    ("app.session.rename", &["ctrl+r"], "Rename session"),
    ("app.session.delete", &["ctrl+d"], "Delete session"),
    (
        "app.session.deleteNoninvasive",
        &["ctrl+backspace"],
        "Delete session when query is empty",
    ),
    ("app.session.archive", &["ctrl+a"], "Archive session"),
    ("app.models.save", &["ctrl+s", "ctrl+enter"], "Save model selection"),
    ("app.models.enableAll", &["ctrl+a"], "Enable all models"),
    ("app.models.clearAll", &["ctrl+x"], "Clear all models"),
    (
        "app.models.toggleProvider",
        &["ctrl+p"],
        "Toggle all models for provider",
    ),
    ("app.models.reorderUp", &["alt+up"], "Move model up in order"),
    ("app.models.reorderDown", &["alt+down"], "Move model down in order"),
    ("app.agent.select", &["alt+0"], "Open agent switcher"),
    (
        "app.agent.toggleClosed",
        &["ctrl+h"],
        "Toggle closed agents in the agent switcher",
    ),
    ("app.agent.slot1", &["alt+1"], "Switch to main thread"),
    ("app.agent.slot2", &["alt+2"], "Switch to active agent slot 1"),
    ("app.agent.slot3", &["alt+3"], "Switch to active agent slot 2"),
    ("app.agent.slot4", &["alt+4"], "Switch to active agent slot 3"),
    ("app.agent.slot5", &["alt+5"], "Switch to active agent slot 4"),
    ("app.agent.slot6", &["alt+6"], "Switch to active agent slot 5"),
    ("app.agent.slot7", &["alt+7"], "Switch to active agent slot 6"),
    ("app.agent.slot8", &["alt+8"], "Switch to active agent slot 7"),
    ("app.agent.slot9", &["alt+9"], "Switch to active agent slot 8"),
    ("app.tree.filter.default", &["ctrl+d"], "Tree filter: default view"),
    ("app.tree.filter.noTools", &["ctrl+t"], "Tree filter: hide tool results"),
    (
        "app.tree.filter.userOnly",
        &["ctrl+u"],
        "Tree filter: user messages only",
    ),
    (
        "app.tree.filter.labeledOnly",
        &["ctrl+l"],
        "Tree filter: labeled entries only",
    ),
    ("app.tree.filter.all", &["ctrl+a"], "Tree filter: show all entries"),
    (
        "app.tree.filter.cycleForward",
        &["ctrl+o"],
        "Tree filter: cycle forward",
    ),
    (
        "app.tree.filter.cycleBackward",
        &["shift+ctrl+o"],
        "Tree filter: cycle backward",
    ),
    (
        "app.questions.next",
        &["right", "tab"],
        "Next question in ask_questions",
    ),
    (
        "app.questions.previous",
        &["left", "shift+tab"],
        "Previous question in ask_questions",
    ),
    (
        "app.questions.toggleAll",
        &["tab"],
        "pi questions: switch between unanswered and all questions",
    ),
    (
        "app.questions.refresh",
        &["ctrl+r"],
        "pi questions: refresh questions and session names",
    ),
    (
        "app.questions.new",
        &["ctrl+n"],
        "pi questions: ask a session a question",
    ),
    (
        "app.questions.listUp",
        &["k"],
        "pi questions: move the selection up (in addition to tui.select.up)",
    ),
    (
        "app.questions.listDown",
        &["j"],
        "pi questions: move the selection down (in addition to tui.select.down)",
    ),
];

/// Coding-agent bindings merged after [`tui_keybindings`].
pub fn app_keybindings() -> Vec<(JsString, KeybindingDefinition)> {
    APP_KEYBINDINGS
        .iter()
        .map(|(name, default_keys, description)| (JsString::from(*name), definition(default_keys, description)))
        .collect()
}

fn definition(default_keys: &[&str], description: &str) -> KeybindingDefinition {
    KeybindingDefinition {
        default_keys: default_keys.iter().map(|key| JsString::from(*key)).collect(),
        description: Some(description.into()),
    }
}

/// `KEYBINDINGS`: TUI definitions followed by coding-agent definitions.
pub fn keybindings() -> Vec<(JsString, KeybindingDefinition)> {
    let mut definitions = tui_keybindings();
    definitions.extend(app_keybindings());
    definitions
}

/// Legacy key names mapped to their namespaced ids.
const KEYBINDING_NAME_MIGRATIONS: &[(&str, &str)] = &[
    ("cursorUp", "tui.editor.cursorUp"),
    ("cursorDown", "tui.editor.cursorDown"),
    ("cursorLeft", "tui.editor.cursorLeft"),
    ("cursorRight", "tui.editor.cursorRight"),
    ("cursorWordLeft", "tui.editor.cursorWordLeft"),
    ("cursorWordRight", "tui.editor.cursorWordRight"),
    ("cursorLineStart", "tui.editor.cursorLineStart"),
    ("cursorLineEnd", "tui.editor.cursorLineEnd"),
    ("jumpForward", "tui.editor.jumpForward"),
    ("jumpBackward", "tui.editor.jumpBackward"),
    ("pageUp", "tui.editor.pageUp"),
    ("pageDown", "tui.editor.pageDown"),
    ("deleteCharBackward", "tui.editor.deleteCharBackward"),
    ("deleteCharForward", "tui.editor.deleteCharForward"),
    ("deleteWordBackward", "tui.editor.deleteWordBackward"),
    ("deleteWordForward", "tui.editor.deleteWordForward"),
    ("deleteToLineStart", "tui.editor.deleteToLineStart"),
    ("deleteToLineEnd", "tui.editor.deleteToLineEnd"),
    ("yank", "tui.editor.yank"),
    ("yankPop", "tui.editor.yankPop"),
    ("undo", "tui.editor.undo"),
    ("newLine", "tui.input.newLine"),
    ("submit", "tui.input.submit"),
    ("tab", "tui.input.tab"),
    ("copy", "tui.input.copy"),
    ("selectUp", "tui.select.up"),
    ("selectDown", "tui.select.down"),
    ("selectPageUp", "tui.select.pageUp"),
    ("selectPageDown", "tui.select.pageDown"),
    ("selectConfirm", "tui.select.confirm"),
    ("selectCancel", "tui.select.cancel"),
    ("interrupt", "app.interrupt"),
    ("clear", "app.clear"),
    ("exit", "app.exit"),
    ("suspend", "app.suspend"),
    ("cycleThinkingLevel", "app.thinking.cycle"),
    ("cycleModelForward", "app.model.cycleForward"),
    ("cycleModelBackward", "app.model.cycleBackward"),
    ("selectModel", "app.model.select"),
    ("expandTools", "app.tools.expand"),
    ("backgroundTool", "app.tool.background"),
    ("toggleThinking", "app.thinking.toggle"),
    ("toggleSessionNamedFilter", "app.session.toggleNamedFilter"),
    ("externalEditor", "app.editor.external"),
    ("followUp", "app.message.followUp"),
    ("dequeue", "app.message.dequeue"),
    ("pasteImage", "app.clipboard.pasteImage"),
    ("newSession", "app.session.new"),
    ("tree", "app.session.tree"),
    ("fork", "app.session.fork"),
    ("resume", "app.session.resume"),
    ("treeFoldOrUp", "app.tree.foldOrUp"),
    ("treeUnfoldOrDown", "app.tree.unfoldOrDown"),
    ("treeEditLabel", "app.tree.editLabel"),
    ("treeToggleLabelTimestamp", "app.tree.toggleLabelTimestamp"),
    ("toggleSessionPath", "app.session.togglePath"),
    ("toggleSessionSort", "app.session.toggleSort"),
    ("renameSession", "app.session.rename"),
    ("deleteSession", "app.session.delete"),
    ("deleteSessionNoninvasive", "app.session.deleteNoninvasive"),
    ("archiveSession", "app.session.archive"),
];

/// Owned copy of [`KEYBINDING_NAME_MIGRATIONS`].
pub fn keybinding_name_migrations() -> Vec<(&'static str, &'static str)> {
    KEYBINDING_NAME_MIGRATIONS.to_vec()
}

fn legacy_keybinding_name(key: &JsString) -> Option<&'static str> {
    keybinding_name_migrations()
        .into_iter()
        .find(|(legacy, _)| key == *legacy)
        .map(|(_, current)| current)
}

/// Result of migrating a raw keybindings file object.
#[derive(Debug, Clone, PartialEq)]
pub struct KeybindingsMigration {
    pub config: JsObject,
    pub migrated: bool,
}

/// Renames legacy ids and applies the canonical keybinding order.
pub fn migrate_keybindings_config(raw_config: &JsObject) -> KeybindingsMigration {
    let mut config = JsObject::new();
    let mut migrated = false;

    for (key, value) in js_json::object_entries_lossless(raw_config) {
        let next_key = legacy_keybinding_name(key).map_or_else(|| key.clone(), JsString::from);
        let renamed = &next_key != key;
        migrated |= renamed;
        if renamed && raw_config.contains_key(&next_key) {
            continue;
        }
        config.insert(next_key, value.clone());
    }

    KeybindingsMigration {
        config: order_keybindings_config(&config),
        migrated,
    }
}

fn order_keybindings_config(config: &JsObject) -> JsObject {
    let mut ordered = JsObject::new();
    for (keybinding, _) in keybindings() {
        if let Some(value) = config.get(&keybinding) {
            ordered.insert(keybinding, value.clone());
        }
    }

    let mut extras: Vec<&JsString> = config.keys().filter(|key| !ordered.contains_key(*key)).collect();
    extras.sort_by(|left, right| compare_utf16(left, right));
    for key in extras {
        ordered.insert(key.clone(), config[key].clone());
    }
    with_javascript_key_order(&ordered)
}

/// JavaScript objects enumerate array-index keys first, in ascending numeric order.
fn with_javascript_key_order(config: &JsObject) -> JsObject {
    let mut ordered = JsObject::new();
    for (key, value) in js_json::object_entries_lossless(config) {
        ordered.insert(key.clone(), value.clone());
    }
    ordered
}

/// JavaScript's default `Array.prototype.sort` compares UTF-16 code units.
fn compare_utf16(left: &JsString, right: &JsString) -> std::cmp::Ordering {
    left.units().cmp(right.units())
}

fn load_raw_config(path: &JsString) -> Result<Option<JsObject>, JsString> {
    let encoded_path = js_json::encode_node_utf8(path);
    if !std::path::Path::new(&encoded_path).exists() {
        return Ok(None);
    }
    // readFileSync(path, "utf-8"): invalid bytes become U+FFFD.
    let bytes = std::fs::read(&encoded_path).map_err(|error| node_read_error(&error, path))?;
    let parsed = js_json::parse_lossless(String::from_utf8_lossy(&bytes).into_owned())
        .map_err(pi_js_compat::js_json::JsonParseError::into_message)?;
    match parsed.into_parts() {
        JsValueParts::Object(object) => Ok(Some(object)),
        _ => Err("expected a JSON object".into()),
    }
}

fn to_keybindings_config(value: &JsObject) -> KeybindingsConfig {
    value
        .iter()
        .filter_map(|(key, binding)| parse_binding_keys(binding).map(|keys| (key.clone(), keys)))
        .collect()
}

fn parse_binding_keys(binding: &JsValue) -> Option<Vec<KeyId>> {
    match binding {
        JsValue::String(text) => Some(vec![text.clone()]),
        JsValue::Array(entries) => entries.iter().map(|entry| entry.as_string().cloned()).collect(),
        _ => None,
    }
}

/// Coding-agent keybindings loaded from `<agentDir>/keybindings.json`.
#[derive(Debug, Clone)]
pub struct KeybindingsManager {
    config_path: Option<JsString>,
    inner: TuiKeybindingsManager,
    load_error: Arc<Mutex<Option<JsString>>>,
}

impl KeybindingsManager {
    pub fn new(user_bindings: KeybindingsConfig, config_path: Option<JsString>) -> Self {
        Self {
            config_path,
            inner: TuiKeybindingsManager::new(keybindings(), user_bindings),
            load_error: Arc::new(Mutex::new(None)),
        }
    }

    /// Loads `keybindings.json` from the agent directory.
    pub fn create(agent_dir: Option<&JsString>) -> Result<Self, crate::config::ConfigError> {
        let agent_dir = match agent_dir {
            Some(directory) => directory.clone(),
            None => get_agent_dir()?,
        };
        let config_path = crate::utils::paths::node_join(&agent_dir, "keybindings.json");
        let (user_bindings, load_error) = Self::load_from_file(&config_path);
        let manager = Self::new(user_bindings, Some(config_path));
        manager.replace_load_error(load_error);
        Ok(manager)
    }

    /// Install this manager as the process-wide TUI keybinding registry
    /// (`setKeybindings` in `interactive-mode.ts`).
    pub fn install(self) {
        pi_tui::keybindings::set_keybindings(self.inner);
    }

    pub fn reload(&mut self) {
        let Some(config_path) = &self.config_path else {
            return;
        };
        let (user_bindings, load_error) = Self::load_from_file(config_path);
        self.replace_load_error(load_error);
        self.inner.set_user_bindings(user_bindings);
    }

    pub fn get_error(&self) -> Option<JsString> {
        self.load_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn get_effective_config(&self) -> KeybindingsConfig {
        self.inner.get_resolved_bindings()
    }

    pub fn get_user_bindings(&self) -> KeybindingsConfig {
        self.inner.get_user_bindings()
    }

    pub fn get_keys(&self, keybinding: impl Into<JsString>) -> Vec<KeyId> {
        self.inner.get_keys(keybinding)
    }

    /// Whether `data` matches the keys bound to `keybinding`.
    pub fn matches(&self, data: impl Into<JsString>, keybinding: impl Into<JsString>) -> bool {
        self.inner.matches(data, keybinding)
    }

    pub fn get_conflicts(&self) -> Vec<pi_tui::keybindings::KeybindingConflict> {
        self.inner.get_conflicts()
    }

    fn replace_load_error(&self, error: Option<JsString>) {
        *self
            .load_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
    }

    fn load_from_file(path: &JsString) -> (KeybindingsConfig, Option<JsString>) {
        match load_raw_config(path) {
            Ok(Some(raw_config)) => (
                to_keybindings_config(&migrate_keybindings_config(&raw_config).config),
                None,
            ),
            Ok(None) => (KeybindingsConfig::new(), None),
            Err(error) => (KeybindingsConfig::new(), Some(error)),
        }
    }
}
