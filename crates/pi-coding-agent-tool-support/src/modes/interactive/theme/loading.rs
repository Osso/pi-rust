//! Theme discovery, JSON validation and loading from built-in and custom files.

use super::*;
use crate::core::package_manager::{DefaultPackageManager, ResourceType, SettingsManagerStore};
use crate::core::settings_manager::{SettingsManager, SettingsManagerCreateOptions};

fn read_theme_file(path: &JsString) -> Result<JsString, ThemeError> {
    let encoded_path = encode_node_utf8(path);
    fs::read(&encoded_path)
        .map(|bytes| JsString::from(String::from_utf8_lossy(&bytes).as_ref()))
        .map_err(|error| ThemeError::Io {
            message: node_read_error(&error, path),
        })
}

fn get_builtin_themes() -> Result<JsObject, ThemeError> {
    if let Some(builtin) = with_state(|state| state.builtin.clone()) {
        return Ok(builtin);
    }
    let themes_dir = get_themes_dir()?;
    let read_from_disk = package_dir_override()?.is_some();
    let mut builtin = JsObject::new();
    for name in ["dark", "light"] {
        let path = crate::utils::paths::node_join(&themes_dir, format!("{name}.json"));
        let content = match embedded_builtin_theme(name) {
            Some(embedded) if !read_from_disk => embedded.into(),
            _ => read_theme_file(&path)?,
        };
        let value: Value = parse_lossless(&content).map_err(|error| ThemeError::Syntax {
            message: error.message().clone(),
        })?;
        builtin.insert(name.into(), value);
    }
    with_state(|state| state.builtin = Some(builtin.clone()));
    Ok(builtin)
}

/// Names of all built-in, custom, and registered themes, sorted by name.
pub fn get_available_themes() -> Result<Vec<JsString>, ThemeError> {
    Ok(get_available_themes_with_paths()?
        .into_iter()
        .map(|info| info.name)
        .collect())
}

/// Theme name/path pairs; built-in themes first, then custom and registered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeInfo {
    pub name: JsString,
    pub path: Option<JsString>,
}

pub fn get_available_themes_with_paths() -> Result<Vec<ThemeInfo>, ThemeError> {
    let themes_dir = get_themes_dir()?;
    let mut result: Vec<ThemeInfo> = Vec::new();
    let mut seen: HashSet<JsString> = HashSet::new();
    let mut add_theme = |theme_info: ThemeInfo| {
        if seen.contains(&theme_info.name) {
            return;
        }
        seen.insert(theme_info.name.clone());
        result.push(theme_info);
    };

    for name in get_builtin_themes()?.keys() {
        add_theme(ThemeInfo {
            name: name.clone(),
            path: Some(themes_dir.clone() + "/" + name + ".json"),
        });
    }

    for theme_info in get_custom_theme_infos()? {
        add_theme(theme_info);
    }

    let registered: Vec<(JsString, Option<JsString>)> = with_state(|state| {
        state
            .registered
            .iter()
            .map(|(name, theme)| (name.clone(), theme.source_path.clone()))
            .collect()
    });
    for (name, path) in registered {
        add_theme(ThemeInfo { name, path });
    }

    result.sort_by(|left, right| locale_compare_utf16(left.name.units(), right.name.units()));
    Ok(result)
}

pub(super) fn custom_theme_discovery_dir() -> Result<Option<JsString>, ThemeError> {
    if theme_discovery_enabled() {
        return Ok(Some(get_custom_themes_dir()?));
    }
    Ok(None)
}

fn get_custom_theme_infos() -> Result<Vec<ThemeInfo>, ThemeError> {
    let Some(custom_themes_dir) = custom_theme_discovery_dir()? else {
        return Ok(Vec::new());
    };
    let mut result = Vec::new();
    if !exists_sync(&custom_themes_dir) {
        return Ok(result);
    }
    let filter = user_resource_filter()?;
    for file in sorted_file_names(&custom_themes_dir)? {
        let file = pi_js_compat::node_fs::decode_node_path(&file);
        if !file.ends_with(".json") {
            continue;
        }
        let theme_path = js_format!("{}/{}", custom_themes_dir, file);
        if is_custom_theme_enabled(&filter, &theme_path)?
            && let Some(theme_info) = custom_theme_info(theme_path)
        {
            result.push(theme_info);
        }
    }
    Ok(result)
}

fn sorted_file_names(directory: &JsString) -> Result<Vec<std::ffi::OsString>, ThemeError> {
    let scan_error = |error| ThemeError::Io {
        message: node_fs_error(&error, "scandir", directory),
    };
    let mut files = fs::read_dir(encode_node_utf8(directory))
        .map_err(scan_error)?
        .map(|entry| entry.map(|entry| entry.file_name()).map_err(scan_error))
        .collect::<Result<Vec<_>, _>>()?;
    // libuv scandir sorts raw names before Node decodes them as UTF-8.
    files.sort();
    Ok(files)
}

fn custom_theme_info(theme_path: JsString) -> Option<ThemeInfo> {
    let name = load_theme_from_path(&theme_path, None).ok()?.name?;
    (!name.is_empty()).then_some(ThemeInfo {
        name,
        path: Some(theme_path),
    })
}

/// Package manager over the global settings, which hold the `pi config` theme toggles.
fn user_resource_filter() -> Result<DefaultPackageManager, ThemeError> {
    let agent_dir = crate::config::get_agent_dir()?;
    // Only global settings filter agent-directory resources, so no project settings are read.
    let options = SettingsManagerCreateOptions {
        project_trusted: Some(false),
    };
    let settings = SettingsManager::create(&agent_dir, Some(&agent_dir), options)
        .map_err(|error| ThemeError::Settings(error.message().clone()))?;
    DefaultPackageManager::new(&agent_dir, &agent_dir, Arc::new(SettingsManagerStore::new(settings)))
        .map_err(|error| ThemeError::Settings(error.message().clone()))
}

fn is_custom_theme_enabled(filter: &DefaultPackageManager, theme_path: &JsString) -> Result<bool, ThemeError> {
    filter
        .is_user_auto_resource_enabled(ResourceType::Themes, theme_path)
        .map_err(|error| ThemeError::Settings(error.message().clone()))
}

pub(super) fn assert_theme_name_is_valid(name: &JsString) -> Result<(), ThemeError> {
    if name.contains('/') {
        return Err(ThemeError::NameWithSlash(name.into()));
    }
    Ok(())
}

fn json_type_errors(path: &JsString, value: &Value) -> Vec<JsString> {
    match value {
        Value::String(_) => Vec::new(),
        Value::Number(number) if number.fract() == 0.0 => {
            let index = *number;
            if index < 0.0 {
                vec![
                    js_format!("  - {}: must be string", path),
                    js_format!("  - {}: must be >= 0", path),
                    js_format!("  - {}: must match a schema in anyOf", path),
                ]
            } else if index > 255.0 {
                vec![
                    js_format!("  - {}: must be string", path),
                    js_format!("  - {}: must be <= 255", path),
                    js_format!("  - {}: must match a schema in anyOf", path),
                ]
            } else {
                Vec::new()
            }
        }
        _ => vec![
            js_format!("  - {}: must be string", path),
            js_format!("  - {}: must be integer", path),
            js_format!("  - {}: must match a schema in anyOf", path),
        ],
    }
}

/// TypeBox yields at most eight errors before its iterator stops.
const MAX_VALIDATION_ERRORS: usize = 8;

enum ThemeValidationError {
    MissingColors(Vec<String>),
    Other(JsString),
}

pub(super) fn validate_theme_json(label: &JsString, json: &Value) -> Result<(), ThemeError> {
    let Value::Object(root) = json else {
        return Err(invalid_theme(label, "/", "must be object"));
    };

    let mut errors = collect_theme_validation_errors(root);
    errors.truncate(MAX_VALIDATION_ERRORS);
    let mut missing_colors: Vec<String> = Vec::new();
    let mut other_errors: Vec<JsString> = Vec::new();
    for error in errors {
        match error {
            ThemeValidationError::MissingColors(missing) => missing_colors.extend(missing),
            ThemeValidationError::Other(message) => other_errors.push(message),
        }
    }

    if missing_colors.is_empty() && other_errors.is_empty() {
        return Ok(());
    }

    let mut message = js_format!("Invalid theme \"{}\":\n", label);
    if !missing_colors.is_empty() {
        missing_colors.sort();
        message.push_str("\nMissing required color tokens:\n");
        message.push_str(
            missing_colors
                .iter()
                .map(|color| format!("  - {color}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        message.push_str("\n\nPlease add these colors to your theme's \"colors\" object.");
        message.push_str("\nSee the built-in themes (dark.json, light.json) for reference values.");
    }
    if !other_errors.is_empty() {
        message.push_str("\n\nOther errors:\n");
        message.push_str(JsString::join(&other_errors, "\n"));
    }
    Err(ThemeError::Invalid {
        label: label.into(),
        message,
    })
}

fn collect_theme_validation_errors(root: &JsObject) -> Vec<ThemeValidationError> {
    let mut errors: Vec<ThemeValidationError> = Vec::new();

    let required: Vec<_> = ["name", "colors"]
        .into_iter()
        .filter(|key| !root.contains_key(*key))
        .collect();
    if !required.is_empty() {
        errors.push(ThemeValidationError::Other(js_format!(
            "  - /: must have required properties {}",
            required.join(", ")
        )));
    }

    for key in ["$schema", "name"] {
        if let Some(value) = root.get(key)
            && !value.is_string()
        {
            errors.push(ThemeValidationError::Other(js_format!("  - /{}: must be string", key)));
        }
    }

    if let Some(vars) = root.get("vars") {
        append_theme_vars_errors(vars, &mut errors);
    }

    if let Some(colors) = root.get("colors") {
        append_theme_color_errors(colors, &mut errors);
    }

    if let Some(export) = root.get("export") {
        match export {
            Value::Object(export) => append_theme_field_errors(export, "export", EXPORT_KEYS, &mut errors),
            _ => errors.push(ThemeValidationError::Other("  - /export: must be object".into())),
        }
    }

    errors
}

fn append_theme_vars_errors(vars: &Value, errors: &mut Vec<ThemeValidationError>) {
    let Value::Object(vars) = vars else {
        errors.push(ThemeValidationError::Other("  - /vars: must be object".into()));
        return;
    };
    for (key, value) in vars {
        errors.extend(
            json_type_errors(&js_format!("/vars/{}", key), value)
                .into_iter()
                .map(ThemeValidationError::Other),
        );
    }
}

fn append_theme_color_errors(colors: &Value, errors: &mut Vec<ThemeValidationError>) {
    let Value::Object(colors) = colors else {
        errors.push(ThemeValidationError::Other("  - /colors: must be object".into()));
        return;
    };
    let missing: Vec<String> = REQUIRED_COLORS
        .iter()
        .filter(|key| !colors.contains_key(**key))
        .map(|key| (*key).to_owned())
        .collect();
    if !missing.is_empty() {
        errors.push(ThemeValidationError::MissingColors(missing));
    }
    append_theme_field_errors(colors, "colors", COLOR_KEYS, errors);
}

fn append_theme_field_errors(object: &JsObject, section: &str, keys: &[&str], errors: &mut Vec<ThemeValidationError>) {
    for key in keys {
        if let Some(value) = object.get(*key) {
            errors.extend(
                json_type_errors(&js_format!("/{}/{}", section, key), value)
                    .into_iter()
                    .map(ThemeValidationError::Other),
            );
        }
    }
}

fn invalid_theme(label: &JsString, path: &str, message: &str) -> ThemeError {
    ThemeError::Invalid {
        label: label.into(),
        message: js_format!(
            "Invalid theme \"{}\":\n\n\nOther errors:\n  - {}: {}",
            label,
            path,
            message
        ),
    }
}

fn theme_json_from_value(value: &Value) -> ThemeJson {
    let object = value.as_object().cloned().unwrap_or_default();
    ThemeJson {
        name: object
            .get("name")
            .and_then(Value::as_string)
            .cloned()
            .unwrap_or_default(),
        vars: object
            .get("vars")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        colors: object
            .get("colors")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        export: object.get("export").and_then(Value::as_object).cloned(),
    }
}

fn parse_theme_json(label: &JsString, json: &Value) -> Result<ThemeJson, ThemeError> {
    validate_theme_json(label, json)?;
    let theme_json = theme_json_from_value(json);
    assert_theme_name_is_valid(&theme_json.name)?;
    Ok(theme_json)
}

fn parse_theme_json_content(label: &JsString, content: &JsString) -> Result<ThemeJson, ThemeError> {
    let json: Value = parse_lossless(content).map_err(|error| ThemeError::Parse {
        label: label.into(),
        message: js_format!("SyntaxError: {}", error.message()),
    })?;
    parse_theme_json(label, &json)
}

pub(super) fn load_theme_json(name: &JsString) -> Result<ThemeJson, ThemeError> {
    let builtin_themes = get_builtin_themes()?;
    if let Some(builtin) = builtin_themes.get(name) {
        return Ok(theme_json_from_value(builtin));
    }
    let registered = with_state(|state| state.registered.get(name).cloned());
    if let Some(registered) = registered {
        let Some(source_path) = registered.source_path.clone().filter(|path| !path.is_empty()) else {
            return Err(ThemeError::NoSourcePath(name.into()));
        };
        let content = read_theme_file(&source_path)?;
        return parse_theme_json_content(&source_path, &content);
    }
    let Some(custom_themes_dir) = custom_theme_discovery_dir()? else {
        return Err(ThemeError::NotFound(name.into()));
    };
    let theme_path = custom_themes_dir + "/" + name + ".json";
    if !exists_sync(&theme_path) || !is_custom_theme_enabled(&user_resource_filter()?, &theme_path)? {
        return Err(ThemeError::NotFound(name.into()));
    }
    let content = read_theme_file(&theme_path)?;
    parse_theme_json_content(name, &content)
}

fn create_theme(
    theme_json: &ThemeJson,
    mode: Option<ColorMode>,
    source_path: Option<JsString>,
) -> Result<Theme, ThemeError> {
    let color_mode = mode.unwrap_or(if get_capabilities().true_color {
        ColorMode::Truecolor
    } else {
        ColorMode::Color256
    });
    let resolved = resolve_theme_colors(&theme_json.colors, &theme_json.vars)?;
    let mut fg_colors = Vec::new();
    let mut bg_colors = Vec::new();
    for (key, value) in resolved {
        if ThemeBg::from_key(&key).is_some() {
            bg_colors.push((key, value));
        } else {
            fg_colors.push((key, value));
        }
    }
    Theme::new(
        &fg_colors,
        &bg_colors,
        color_mode,
        Some(theme_json.name.clone()),
        source_path,
    )
}

/// Load and validate a theme from an explicit file path.
pub fn load_theme_from_path(theme_path: &JsString, mode: Option<ColorMode>) -> Result<Theme, ThemeError> {
    let content = read_theme_file(theme_path)?;
    let theme_json = parse_theme_json_content(theme_path, &content)?;
    create_theme(&theme_json, mode, Some(theme_path.clone()))
}

pub(super) fn load_theme(name: &JsString, mode: Option<ColorMode>) -> Result<Arc<Theme>, ThemeError> {
    if let Some(registered) = with_state(|state| state.registered.get(name).cloned()) {
        return Ok(registered);
    }
    let theme_json = load_theme_json(name)?;
    Ok(Arc::new(create_theme(&theme_json, mode, None)?))
}

/// Load a theme by name, returning `None` when loading fails.
pub fn get_theme_by_name(name: &JsString) -> Option<Arc<Theme>> {
    load_theme(name, None).ok()
}
