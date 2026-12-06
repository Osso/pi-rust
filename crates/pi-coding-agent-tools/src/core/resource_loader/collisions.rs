//! Duplicate prompt, theme and extension detection for `DefaultResourceLoader`.

use super::*;

pub(super) fn dedupe_prompts(prompts: Vec<PromptTemplate>) -> LoadedPrompts {
    let mut seen: IndexMap<JsString, PromptTemplate> = IndexMap::new();
    let mut diagnostics = Vec::new();
    for prompt in prompts {
        if let Some(existing) = seen.get(&prompt.name) {
            diagnostics.push(ResourceDiagnostic {
                diagnostic_type: ResourceDiagnosticType::Collision,
                message: js_format!("name \"/{}\" collision", prompt.name),
                path: Some(prompt.file_path.clone()),
                collision: Some(ResourceCollision {
                    resource_type: ResourceType::Prompt,
                    name: prompt.name.clone(),
                    winner_path: existing.file_path.clone(),
                    loser_path: prompt.file_path.clone(),
                    winner_source: None,
                    loser_source: None,
                }),
            });
        } else {
            seen.insert(prompt.name.clone(), prompt);
        }
    }
    LoadedPrompts {
        prompts: seen.into_values().collect(),
        diagnostics,
    }
}

pub(super) fn dedupe_themes(themes: Vec<Theme>) -> LoadedThemes {
    let mut seen: IndexMap<JsString, Theme> = IndexMap::new();
    let mut diagnostics = Vec::new();
    for theme in themes {
        let name = theme.name.clone().unwrap_or_else(|| "unnamed".into());
        if let Some(existing) = seen.get(&name) {
            let winner_path = existing
                .source_path
                .as_ref()
                .cloned()
                .unwrap_or_else(|| "<builtin>".into());
            let loser_path = theme
                .source_path
                .as_ref()
                .cloned()
                .unwrap_or_else(|| "<builtin>".into());
            diagnostics.push(ResourceDiagnostic {
                diagnostic_type: ResourceDiagnosticType::Collision,
                message: js_format!("name \"{}\" collision", name),
                path: theme.source_path,
                collision: Some(ResourceCollision {
                    resource_type: ResourceType::Theme,
                    name,
                    winner_path,
                    loser_path,
                    winner_source: None,
                    loser_source: None,
                }),
            });
        } else {
            seen.insert(name, theme);
        }
    }
    LoadedThemes {
        themes: seen.into_values().collect(),
        diagnostics,
    }
}

pub(super) struct ExtensionConflict {
    pub(super) path: JsString,
    pub(super) message: JsString,
}

pub(super) fn detect_extension_conflicts(
    extensions: &[crate::core::extensions::types::Extension],
) -> Vec<ExtensionConflict> {
    let mut conflicts = Vec::new();
    let mut tool_owners: IndexMap<String, JsString> = IndexMap::new();
    let mut flag_owners: IndexMap<String, JsString> = IndexMap::new();

    for extension in extensions {
        let extension = extension.read();
        for tool_name in extension.tools.keys() {
            match tool_owners.get(tool_name) {
                Some(existing_owner) if *existing_owner != extension.path => {
                    conflicts.push(ExtensionConflict {
                        path: extension.path.clone(),
                        message: js_format!("Tool \"{}\" conflicts with {}", tool_name, existing_owner),
                    });
                }
                Some(_) => {}
                None => {
                    tool_owners.insert(tool_name.clone(), extension.path.clone());
                }
            }
        }

        for flag_name in extension.flags.keys() {
            match flag_owners.get(flag_name) {
                Some(existing_owner) if *existing_owner != extension.path => {
                    conflicts.push(ExtensionConflict {
                        path: extension.path.clone(),
                        message: js_format!("Flag \"--{}\" conflicts with {}", flag_name, existing_owner),
                    });
                }
                Some(_) => {}
                None => {
                    flag_owners.insert(flag_name.clone(), extension.path.clone());
                }
            }
        }
    }

    conflicts
}
