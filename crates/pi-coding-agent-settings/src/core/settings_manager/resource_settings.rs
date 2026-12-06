use super::*;

impl SettingsManager {
    pub fn get_packages(&self) -> Result<Vec<PackageSource>, SettingsFailure> {
        parse_packages(self.settings.get("packages"))
    }

    pub fn set_packages(&mut self, packages: Vec<PackageSource>) {
        set_value(&mut self.global_settings, "packages", packages_to_value(&packages));
        self.mark_modified("packages", None);
        self.save();
    }

    pub fn set_project_packages(&mut self, packages: Vec<PackageSource>) -> Result<(), SettingsFailure> {
        let value = packages_to_value(&packages);
        self.update_project_settings("packages", &mut |settings| {
            settings.insert("packages".into(), value.clone());
        })
    }

    pub fn get_extension_paths(&self) -> Vec<JsString> {
        string_array(self.settings.get("extensions")).unwrap_or_default()
    }

    pub fn get_disabled_extensions(&self) -> Vec<JsString> {
        string_array(self.settings.get("disabledExtensions")).unwrap_or_default()
    }

    pub fn set_extension_paths(&mut self, paths: &[JsString]) {
        set_string_array(&mut self.global_settings, "extensions", paths);
        self.mark_modified("extensions", None);
        self.save();
    }

    pub fn set_project_extension_paths(&mut self, paths: &[JsString]) -> Result<(), SettingsFailure> {
        self.update_project_settings("extensions", &mut |settings| {
            set_string_array(settings, "extensions", paths);
        })
    }

    pub fn get_skill_paths(&self) -> Vec<JsString> {
        string_array(self.settings.get("skills")).unwrap_or_default()
    }

    pub fn set_skill_paths(&mut self, paths: &[JsString]) {
        set_string_array(&mut self.global_settings, "skills", paths);
        self.mark_modified("skills", None);
        self.save();
    }

    pub fn set_project_skill_paths(&mut self, paths: &[JsString]) -> Result<(), SettingsFailure> {
        self.update_project_settings("skills", &mut |settings| {
            set_string_array(settings, "skills", paths);
        })
    }

    pub fn get_prompt_template_paths(&self) -> Vec<JsString> {
        string_array(self.settings.get("prompts")).unwrap_or_default()
    }

    pub fn set_prompt_template_paths(&mut self, paths: &[JsString]) {
        set_string_array(&mut self.global_settings, "prompts", paths);
        self.mark_modified("prompts", None);
        self.save();
    }

    pub fn set_project_prompt_template_paths(&mut self, paths: &[JsString]) -> Result<(), SettingsFailure> {
        self.update_project_settings("prompts", &mut |settings| {
            set_string_array(settings, "prompts", paths);
        })
    }

    pub fn get_theme_paths(&self) -> Vec<JsString> {
        string_array(self.settings.get("themes")).unwrap_or_default()
    }

    pub fn set_theme_paths(&mut self, paths: &[JsString]) {
        set_string_array(&mut self.global_settings, "themes", paths);
        self.mark_modified("themes", None);
        self.save();
    }

    pub fn set_project_theme_paths(&mut self, paths: &[JsString]) -> Result<(), SettingsFailure> {
        self.update_project_settings("themes", &mut |settings| {
            set_string_array(settings, "themes", paths);
        })
    }

    pub fn get_enable_skill_commands(&self) -> bool {
        self.settings
            .get("enableSkillCommands")
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    pub fn set_enable_skill_commands(&mut self, enabled: bool) {
        set_bool(&mut self.global_settings, "enableSkillCommands", enabled);
        self.mark_modified("enableSkillCommands", None);
        self.save();
    }

    pub fn get_thinking_budgets(&self) -> Option<ThinkingBudgetsSettings> {
        self.settings
            .get("thinkingBudgets")
            .and_then(|value| js_json::from_value(value).ok())
    }

    pub fn get_show_images(&self) -> bool {
        nested_bool(&self.settings, "terminal", "showImages").unwrap_or(true)
    }

    pub fn set_show_images(&mut self, show: bool) {
        set_nested(&mut self.global_settings, "terminal", "showImages", Value::Bool(show));
        self.mark_modified("terminal", Some("showImages"));
        self.save();
    }

    pub fn get_image_width_cells(&self) -> f64 {
        nested_number(&self.settings, "terminal", "imageWidthCells")
            .filter(|width| width.is_finite())
            .map_or(60.0, |width| width.floor().max(1.0))
    }

    pub fn set_image_width_cells(&mut self, width: f64) {
        set_number_nested(
            &mut self.global_settings,
            "terminal",
            "imageWidthCells",
            js_floor_max(width, 1.0),
        );
        self.mark_modified("terminal", Some("imageWidthCells"));
        self.save();
    }

    pub fn get_clear_on_shrink(&self) -> bool {
        if let Some(clear) = nested_bool(&self.settings, "terminal", "clearOnShrink") {
            return clear;
        }
        pi_js_compat::process_env::get("PI_CLEAR_ON_SHRINK").is_some_and(|value| value == "1")
    }

    pub fn set_clear_on_shrink(&mut self, enabled: bool) {
        set_nested(
            &mut self.global_settings,
            "terminal",
            "clearOnShrink",
            Value::Bool(enabled),
        );
        self.mark_modified("terminal", Some("clearOnShrink"));
        self.save();
    }

    pub fn get_show_terminal_progress(&self) -> bool {
        nested_bool(&self.settings, "terminal", "showTerminalProgress").unwrap_or(false)
    }

    pub fn set_show_terminal_progress(&mut self, enabled: bool) {
        set_nested(
            &mut self.global_settings,
            "terminal",
            "showTerminalProgress",
            Value::Bool(enabled),
        );
        self.mark_modified("terminal", Some("showTerminalProgress"));
        self.save();
    }

    pub fn get_image_auto_resize(&self) -> bool {
        nested_bool(&self.settings, "images", "autoResize").unwrap_or(true)
    }

    pub fn set_image_auto_resize(&mut self, enabled: bool) {
        set_nested(&mut self.global_settings, "images", "autoResize", Value::Bool(enabled));
        self.mark_modified("images", Some("autoResize"));
        self.save();
    }

    pub fn get_block_images(&self) -> bool {
        nested_bool(&self.settings, "images", "blockImages").unwrap_or(false)
    }

    pub fn set_block_images(&mut self, blocked: bool) {
        set_nested(&mut self.global_settings, "images", "blockImages", Value::Bool(blocked));
        self.mark_modified("images", Some("blockImages"));
        self.save();
    }

    pub fn get_enabled_models(&self) -> Option<Vec<JsString>> {
        string_array(self.settings.get("enabledModels"))
    }

    pub fn set_enabled_models(
        &mut self,
        patterns: Option<&[JsString]>,
        scope: SettingsScope,
    ) -> Result<(), SettingsFailure> {
        if scope == SettingsScope::Project {
            let value = patterns.map(strings_to_value).unwrap_or(Value::Null);
            return self.update_project_settings("enabledModels", &mut |settings| {
                if value.is_null() {
                    settings.shift_remove("enabledModels");
                } else {
                    settings.insert("enabledModels".into(), value.clone());
                }
            });
        }
        match patterns {
            Some(patterns) => set_string_array(&mut self.global_settings, "enabledModels", patterns),
            None => {
                self.global_settings.shift_remove("enabledModels");
            }
        }
        self.mark_modified("enabledModels", None);
        self.save();
        Ok(())
    }

    pub fn get_double_escape_action(&self) -> DoubleEscapeAction {
        match enum_literal(self.settings.get("doubleEscapeAction")).as_deref() {
            Some("fork") => DoubleEscapeAction::Fork,
            Some("none") => DoubleEscapeAction::None,
            _ => DoubleEscapeAction::Tree,
        }
    }

    pub fn set_double_escape_action(&mut self, action: DoubleEscapeAction) {
        let value = match action {
            DoubleEscapeAction::Fork => "fork",
            DoubleEscapeAction::Tree => "tree",
            DoubleEscapeAction::None => "none",
        };
        set_string(&mut self.global_settings, "doubleEscapeAction", value);
        self.mark_modified("doubleEscapeAction", None);
        self.save();
    }

    pub fn get_tree_filter_mode(&self) -> TreeFilterMode {
        match enum_literal(self.settings.get("treeFilterMode")).as_deref() {
            Some("no-tools") => TreeFilterMode::NoTools,
            Some("user-only") => TreeFilterMode::UserOnly,
            Some("labeled-only") => TreeFilterMode::LabeledOnly,
            Some("all") => TreeFilterMode::All,
            _ => TreeFilterMode::Default,
        }
    }

    pub fn set_tree_filter_mode(&mut self, mode: TreeFilterMode) {
        let value = match mode {
            TreeFilterMode::Default => "default",
            TreeFilterMode::NoTools => "no-tools",
            TreeFilterMode::UserOnly => "user-only",
            TreeFilterMode::LabeledOnly => "labeled-only",
            TreeFilterMode::All => "all",
        };
        set_string(&mut self.global_settings, "treeFilterMode", value);
        self.mark_modified("treeFilterMode", None);
        self.save();
    }

    pub fn get_show_hardware_cursor(&self) -> bool {
        if let Some(value) = self.settings.get("showHardwareCursor").and_then(Value::as_bool) {
            return value;
        }
        pi_js_compat::process_env::get("PI_HARDWARE_CURSOR").is_some_and(|value| value == "1")
    }

    pub fn set_show_hardware_cursor(&mut self, enabled: bool) {
        set_bool(&mut self.global_settings, "showHardwareCursor", enabled);
        self.mark_modified("showHardwareCursor", None);
        self.save();
    }

    pub fn get_editor_padding_x(&self) -> f64 {
        self.settings
            .get("editorPaddingX")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    }

    pub fn set_editor_padding_x(&mut self, padding: f64) {
        set_number(
            &mut self.global_settings,
            "editorPaddingX",
            js_floor_clamp(padding, 0.0, 3.0),
        );
        self.mark_modified("editorPaddingX", None);
        self.save();
    }

    pub fn get_output_pad(&self) -> u8 {
        if self.settings.get("outputPad").and_then(Value::as_f64) == Some(0.0) {
            0
        } else {
            1
        }
    }

    pub fn set_output_pad(&mut self, padding: u8) {
        set_number(&mut self.global_settings, "outputPad", f64::from(padding.min(1)));
        self.mark_modified("outputPad", None);
        self.save();
    }

    pub fn get_autocomplete_max_visible(&self) -> f64 {
        self.settings
            .get("autocompleteMaxVisible")
            .and_then(Value::as_f64)
            .unwrap_or(5.0)
    }

    pub fn set_autocomplete_max_visible(&mut self, max_visible: f64) {
        set_number(
            &mut self.global_settings,
            "autocompleteMaxVisible",
            js_floor_clamp(max_visible, 3.0, 20.0),
        );
        self.mark_modified("autocompleteMaxVisible", None);
        self.save();
    }

    pub fn get_code_block_indent(&self) -> JsString {
        nested_string(&self.settings, "markdown", "codeBlockIndent")
            .cloned()
            .unwrap_or_else(|| "  ".into())
    }

    pub fn get_mermaid_rendering_mode(&self) -> MermaidRenderingMode {
        match nested_string(&self.settings, "markdown", "mermaid") {
            Some(value) if value == "off" => MermaidRenderingMode::Off,
            Some(value) if value == "final" => MermaidRenderingMode::Final,
            _ => MermaidRenderingMode::Streaming,
        }
    }

    pub fn set_mermaid_rendering_mode(&mut self, mode: MermaidRenderingMode) {
        set_nested(
            &mut self.global_settings,
            "markdown",
            "mermaid",
            Value::String(mode.as_str().into()),
        );
        self.mark_modified("markdown", Some("mermaid"));
        self.save();
    }

    pub fn get_warnings(&self) -> Settings {
        self.settings
            .get("warnings")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    pub fn set_warnings(&mut self, warnings: &Settings) {
        let existing = self
            .global_settings
            .get("warnings")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut merged = existing;
        for (key, value) in warnings {
            merged.insert(key.clone(), value.clone());
            match key.to_utf8() {
                Ok(key) => self.mark_modified("warnings", Some(&key)),
                Err(_) => self.mark_modified("warnings", None),
            }
        }
        set_value(&mut self.global_settings, "warnings", Value::Object(merged));
        self.save();
    }
}
