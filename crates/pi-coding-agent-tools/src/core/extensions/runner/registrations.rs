//! Shortcut and command registries of [`ExtensionRunner`]: built-in keybinding conflicts,
//! extension shortcuts with their diagnostics, and registered/prompt command resolution.

use std::sync::Arc;

use indexmap::IndexMap;
use pi_js_compat::js_json::JsString;
use pi_tui::canonical_key_id;
use pi_tui::keybindings::{KeyId, KeybindingsConfig};

use crate::core::diagnostics::{ResourceDiagnostic, ResourceDiagnosticType};
use crate::core::source_info::{SourceInfo, SourceOrigin, SourceScope};

use super::super::types::*;
use super::ExtensionRunner;

const RESERVED_KEYBINDINGS_FOR_EXTENSION_CONFLICTS: &[&str] = &[
    "app.interrupt",
    "app.clear",
    "app.exit",
    "app.suspend",
    "app.thinking.cycle",
    "app.model.cycleForward",
    "app.model.cycleBackward",
    "app.model.select",
    "app.tools.expand",
    "app.thinking.toggle",
    "app.editor.external",
    "app.message.followUp",
    "tui.input.submit",
    "tui.select.confirm",
    "tui.select.cancel",
    "tui.input.copy",
    "tui.editor.deleteToLineEnd",
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct BuiltInKeyBinding {
    keybinding: JsString,
    restrict_override: bool,
}

fn build_builtin_keybindings(resolved: &KeybindingsConfig) -> IndexMap<KeyId, BuiltInKeyBinding> {
    let mut builtin = IndexMap::new();
    for (keybinding, keys) in resolved {
        let restrict_override = RESERVED_KEYBINDINGS_FOR_EXTENSION_CONFLICTS
            .iter()
            .any(|reserved| keybinding == *reserved);
        for key in keys {
            let normalized = canonical_key_id(key);
            if builtin
                .get(&normalized)
                .is_some_and(|existing: &BuiltInKeyBinding| existing.restrict_override && !restrict_override)
            {
                continue;
            }
            builtin.insert(
                normalized,
                BuiltInKeyBinding {
                    keybinding: keybinding.clone(),
                    restrict_override,
                },
            );
        }
    }
    builtin
}

/// First `name:N` with `N > occurrence` that no earlier command has taken.
fn next_free_invocation_name(name: &JsString, occurrence: usize, taken: &[JsString]) -> JsString {
    let mut suffix = occurrence;
    loop {
        suffix += 1;
        let candidate = pi_js_compat::js_format!("{}:{}", name, suffix);
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
}

impl ExtensionRunner {
    pub fn get_shortcuts(&self, resolved_keybindings: &KeybindingsConfig) -> IndexMap<KeyId, ExtensionShortcut> {
        *self
            .shortcut_diagnostics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Vec::new();
        let builtin = build_builtin_keybindings(resolved_keybindings);
        let mut extension_shortcuts: IndexMap<KeyId, ExtensionShortcut> = IndexMap::new();

        for extension in &self.extensions {
            for (key, shortcut) in &extension.read().shortcuts {
                let normalized = canonical_key_id(key);
                if let Some(built_in) = builtin.get(&normalized)
                    && self.report_builtin_shortcut_conflict(key, shortcut, built_in)
                {
                    continue;
                }

                if let Some(existing) = extension_shortcuts.get(&normalized) {
                    self.add_shortcut_diagnostic(
                        JsString::from("Extension shortcut conflict: '")
                            + key
                            + "' registered by both "
                            + &existing.extension_path
                            + " and "
                            + &shortcut.extension_path
                            + ". Using "
                            + &shortcut.extension_path
                            + ".",
                        &shortcut.extension_path,
                    );
                }
                extension_shortcuts.insert(normalized, shortcut.clone());
            }
        }
        extension_shortcuts
    }

    /// Records a built-in shortcut conflict; returns true when the extension shortcut is skipped.
    fn report_builtin_shortcut_conflict(
        &self,
        key: &KeyId,
        shortcut: &ExtensionShortcut,
        built_in: &BuiltInKeyBinding,
    ) -> bool {
        if built_in.restrict_override {
            self.add_shortcut_diagnostic(
                JsString::from("Extension shortcut '")
                    + key
                    + "' from "
                    + &shortcut.extension_path
                    + " conflicts with built-in shortcut. Skipping.",
                &shortcut.extension_path,
            );
            return true;
        }
        self.add_shortcut_diagnostic(
            JsString::from("Extension shortcut conflict: '")
                + key
                + "' is built-in shortcut for "
                + &built_in.keybinding
                + " and "
                + &shortcut.extension_path
                + ". Using "
                + &shortcut.extension_path
                + ".",
            &shortcut.extension_path,
        );
        false
    }

    fn add_shortcut_diagnostic(&self, message: JsString, extension_path: &JsString) {
        self.shortcut_diagnostics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(ResourceDiagnostic {
                diagnostic_type: ResourceDiagnosticType::Warning,
                message: message.clone(),
                path: Some(extension_path.into()),
                collision: None,
            });
        if !self.has_ui() {
            // Node encodes the diagnostic only when writing it to stderr.
            eprintln!("{}", pi_js_compat::js_json::encode_node_utf8(&message));
        }
    }

    pub fn get_shortcut_diagnostics(&self) -> Vec<ResourceDiagnostic> {
        self.shortcut_diagnostics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn resolve_registered_commands(&self) -> Vec<ResolvedCommand> {
        let mut commands: Vec<RegisteredCommand> = Vec::new();
        let mut counts: IndexMap<JsString, usize> = IndexMap::new();
        for extension in &self.extensions {
            for command in extension.read().commands.values() {
                commands.push(command.clone());
                *counts.entry(command.name.clone()).or_insert(0) += 1;
            }
        }

        let mut seen: IndexMap<JsString, usize> = IndexMap::new();
        let mut taken_invocation_names: Vec<JsString> = Vec::new();

        commands
            .into_iter()
            .map(|command| {
                let occurrence = seen.get(&command.name).copied().unwrap_or(0) + 1;
                seen.insert(command.name.clone(), occurrence);

                let mut invocation_name = if counts.get(&command.name).copied().unwrap_or(0) > 1 {
                    pi_js_compat::js_format!("{}:{}", command.name, occurrence)
                } else {
                    command.name.clone()
                };

                if taken_invocation_names.contains(&invocation_name) {
                    invocation_name = next_free_invocation_name(&command.name, occurrence, &taken_invocation_names);
                }

                taken_invocation_names.push(invocation_name.clone());
                ResolvedCommand {
                    name: command.name,
                    source_info: command.source_info,
                    description: command.description,
                    get_argument_completions: command.get_argument_completions,
                    handler: command.handler,
                    invocation_name,
                }
            })
            .collect()
    }

    pub fn get_registered_commands(&self) -> Vec<ResolvedCommand> {
        *self
            .command_diagnostics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Vec::new();
        self.resolve_registered_commands()
    }

    pub fn get_command_diagnostics(&self) -> Vec<ResourceDiagnostic> {
        self.command_diagnostics
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn get_command(&self, name: impl Into<JsString>) -> Option<ResolvedCommand> {
        let name = name.into();
        self.resolve_registered_commands()
            .into_iter()
            .find(|command| name == command.invocation_name)
    }

    pub fn get_prompt_command(&self, name: impl Into<JsString>) -> Option<ResolvedCommand> {
        let name = name.into();
        if let Some(command) = self.get_command(&name) {
            return Some(command);
        }
        let (name, handler) = self.internal_commands.iter().find(|(key, _)| name == **key)?;
        Some(ResolvedCommand {
            name: name.into(),
            source_info: SourceInfo {
                path: "<internal>".into(),
                source: "internal".into(),
                scope: SourceScope::Temporary,
                origin: SourceOrigin::TopLevel,
                base_dir: None,
            },
            description: None,
            get_argument_completions: None,
            handler: Arc::clone(handler),
            invocation_name: name.into(),
        })
    }
}
