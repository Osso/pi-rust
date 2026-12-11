use super::*;

/// `resolveEnabledModelsPersistTarget`.
pub(super) fn resolve_enabled_models_persist_target(
    project_enabled_models: Option<&JsValue>,
    patterns: Option<Vec<JsString>>,
) -> (Option<Vec<JsString>>, crate::core::settings_manager::SettingsScope) {
    use crate::core::settings_manager::SettingsScope;
    if project_enabled_models.is_none() {
        return (patterns, SettingsScope::Global);
    }
    (Some(patterns.unwrap_or_default()), SettingsScope::Project)
}

/// `sortNamedSessionsFirst`: order named sessions first, then by modification time.
pub(super) fn sort_named_sessions_first(
    sessions: Vec<crate::core::session_manager::SessionInfo>,
) -> Vec<crate::core::session_manager::SessionInfo> {
    let mut sessions = sessions;
    pi_js_compat::array_sort::js_array_sort(&mut sessions, |a, b| {
        let a_named = crate::modes::interactive::components::session_selector_search::has_session_name(a);
        let b_named = crate::modes::interactive::components::session_selector_search::has_session_name(b);
        if a_named != b_named {
            return if a_named { -1.0 } else { 1.0 };
        }
        b.modified - a.modified
    });
    sessions
}

pub(super) fn tree_filter_mode(mode: TreeFilterMode) -> FilterMode {
    match mode {
        TreeFilterMode::Default => FilterMode::Default,
        TreeFilterMode::NoTools => FilterMode::NoTools,
        TreeFilterMode::UserOnly => FilterMode::UserOnly,
        TreeFilterMode::LabeledOnly => FilterMode::LabeledOnly,
        TreeFilterMode::All => FilterMode::All,
    }
}
pub(super) fn get_builtin_command_conflict_diagnostics(
    commands: Vec<crate::core::extensions::ResolvedCommand>,
) -> Vec<ResourceDiagnostic> {
    let names: std::collections::HashSet<JsString> = crate::core::slash_commands::builtin_slash_commands()
        .iter()
        .map(|command| command.name.into())
        .collect();
    commands
        .into_iter()
        .filter(|command| names.contains(&command.name))
        .map(|command| {
            let message = if command.invocation_name == command.name {
                js_format!(
                    "Extension command '/{}' conflicts with built-in interactive command. Skipping in autocomplete.",
                    command.name
                )
            } else {
                js_format!(
                    "Extension command '/{}' conflicts with built-in interactive command. Available as '/{}'.",
                    command.name,
                    command.invocation_name
                )
            };
            ResourceDiagnostic {
                diagnostic_type: ResourceDiagnosticType::Warning,
                message,
                path: Some(command.source_info.path),
                collision: None,
            }
        })
        .collect()
}

fn read_hotkey_section(title: &str, rows: &[(&[&str], &str)]) -> JsString {
    let mut text = js_format!("**{}**\n{}", title, HOTKEY_TABLE_HEADER);
    for (actions, description) in rows {
        let keys = bound_key_texts(actions, KeyTextFormatOptions { capitalize: true });
        text.push_str(hotkey_table_row(&keys, &JsString::from(*description)));
    }
    text
}

pub(super) const HOTKEY_TABLE_HEADER: &str = "| Key | Action |\n|-----|--------|\n";

/// One `/hotkeys` table row; `|` in a key or description is escaped so it stays in its cell.
/// A row without keys shows `(unbound)`.
pub(super) fn hotkey_table_row(keys: &[JsString], description: &JsString) -> JsString {
    let keys = if keys.is_empty() {
        JsString::from("(unbound)")
    } else {
        JsString::join(
            keys.iter().map(|key| js_format!("`{}`", key.replace("|", "\\|"))),
            " / ",
        )
    };
    js_format!("| {} | {} |\n", keys, description.replace("|", "\\|"))
}

pub(super) fn read_navigation_hotkeys() -> JsString {
    read_hotkey_section(
        "Navigation",
        &[
            (
                &[
                    "tui.editor.cursorUp",
                    "tui.editor.cursorDown",
                    "tui.editor.cursorLeft",
                    "tui.editor.cursorRight",
                ],
                "Move cursor / browse history",
            ),
            (
                &["tui.editor.cursorWordLeft", "tui.editor.cursorWordRight"],
                "Move by word",
            ),
            (&["tui.editor.cursorLineStart"], "Start of line"),
            (&["tui.editor.cursorLineEnd"], "End of line"),
            (&["tui.editor.jumpForward"], "Jump forward to character"),
            (&["tui.editor.jumpBackward"], "Jump backward to character"),
            (&["tui.editor.pageUp", "tui.editor.pageDown"], "Scroll by page"),
        ],
    )
}

pub(super) fn read_editing_hotkeys() -> JsString {
    let newline = if cfg!(target_os = "windows") {
        "New line (Ctrl+Enter on Windows Terminal)"
    } else {
        "New line"
    };
    read_hotkey_section(
        "Editing",
        &[
            (&["tui.input.submit"], "Send message"),
            (&["tui.input.newLine"], newline),
            (&["tui.editor.deleteWordBackward"], "Delete word backwards"),
            (&["tui.editor.deleteWordForward"], "Delete word forwards"),
            (&["tui.editor.deleteToLineStart"], "Delete to start of line"),
            (&["tui.editor.deleteToLineEnd"], "Delete to end of line"),
            (&["tui.editor.yank"], "Paste the most-recently-deleted text"),
            (&["tui.editor.yankPop"], "Cycle through the deleted text after pasting"),
            (&["tui.editor.undo"], "Undo"),
        ],
    )
}

pub(super) fn read_other_hotkeys() -> JsString {
    let mut text = read_hotkey_section(
        "Other",
        &[
            (&["tui.input.tab"], "Path completion / accept autocomplete"),
            (&["app.interrupt"], "Cancel autocomplete / abort streaming"),
            (&["app.clear"], "Clear editor (first) / exit (second)"),
            (&["app.exit"], "Exit (when editor is empty)"),
            (&["app.suspend"], "Suspend to background"),
            (&["app.thinking.cycle"], "Cycle thinking level"),
            (&["app.model.cycleForward", "app.model.cycleBackward"], "Cycle models"),
            (&["app.model.select"], "Open model selector"),
            (&["app.tools.expand"], "Toggle tool output expansion"),
            (&["app.tool.background"], "Detach running tool to background"),
            (&["app.thinking.toggle"], "Toggle thinking block visibility"),
            (&["app.editor.external"], "Edit message in external editor"),
            (&["app.message.followUp"], "Queue follow-up message"),
            (&["app.message.dequeue"], "Restore queued messages"),
            (&["app.clipboard.pasteImage"], "Paste image from clipboard"),
            (&["app.agent.select"], "Open agent switcher"),
        ],
    );
    text.push_str(
        "| `/` | Slash commands |\n| `!` | Run bash command |\n| `!!` | Run bash command (excluded from context) |\n",
    );
    text
}
