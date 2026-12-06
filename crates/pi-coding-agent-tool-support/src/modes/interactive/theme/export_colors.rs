//! Resolved theme colors for HTML export.

use super::*;

pub(super) fn ansi256_to_hex(index: f64) -> Result<String, ThemeError> {
    const BASIC_COLORS: [&str; 16] = [
        "#000000", "#800000", "#008000", "#808000", "#000080", "#800080", "#008080", "#c0c0c0", "#808080", "#ff0000",
        "#00ff00", "#ffff00", "#0000ff", "#ff00ff", "#00ffff", "#ffffff",
    ];
    if index < 16.0 {
        if index < 0.0 || index.fract() != 0.0 {
            return Err(ThemeError::InvalidAnsi256ColorIndex(index));
        }
        return BASIC_COLORS
            .get(index as usize)
            .map(|color| (*color).to_owned())
            .ok_or(ThemeError::InvalidAnsi256ColorIndex(index));
    }
    let index = index as i64;
    if index < 232 {
        let cube_index = index - 16;
        let to_hex = |value: i64| {
            if value == 0 {
                "00".to_owned()
            } else {
                format!("{:02x}", 55 + value * 40)
            }
        };
        let r = cube_index / 36;
        let g = (cube_index % 36) / 6;
        let b = cube_index % 6;
        return Ok(format!("#{}{}{}", to_hex(r), to_hex(g), to_hex(b)));
    }
    let gray = 8 + (index - 232) * 10;
    let gray_hex = format!("{gray:02x}");
    Ok(format!("#{gray_hex}{gray_hex}{gray_hex}"))
}

/// Resolved theme colors as CSS-compatible hex strings, in theme key order.
pub fn get_resolved_theme_colors(theme_name: Option<&JsString>) -> Result<Vec<(JsString, JsString)>, ThemeError> {
    let name = match theme_name {
        Some(name) => name.to_owned(),
        None => {
            with_state(|state| state.current_theme_name.clone()).unwrap_or_else(|| get_default_theme().as_str().into())
        }
    };
    let is_light = name == "light";
    let theme_json = load_theme_json(&name)?;
    let resolved = resolve_theme_colors(&theme_json.colors, &theme_json.vars)?;
    let default_text = if is_light { "#000000" } else { "#e5e5e7" };
    resolved
        .into_iter()
        .map(|(key, value)| {
            let css = match value {
                ColorValue::Index(index) => ansi256_to_hex(index)?.into(),
                ColorValue::Text(text) if text.is_empty() => default_text.into(),
                ColorValue::Text(text) => text,
            };
            Ok((key, css))
        })
        .collect()
}

/// Explicit HTML export colors from the theme JSON.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemeExportColors {
    pub page_bg: Option<JsString>,
    pub card_bg: Option<JsString>,
    pub info_bg: Option<JsString>,
}

pub fn get_theme_export_colors(theme_name: Option<&JsString>) -> ThemeExportColors {
    let name = match theme_name {
        Some(name) => name.to_owned(),
        None => {
            with_state(|state| state.current_theme_name.clone()).unwrap_or_else(|| get_default_theme().as_str().into())
        }
    };
    let Ok(theme_json) = load_theme_json(&name) else {
        return ThemeExportColors::default();
    };
    let Some(export_section) = theme_json.export else {
        return ThemeExportColors::default();
    };
    let resolve = |key: &str| -> Result<Option<JsString>, ThemeError> {
        let Some(value) = export_section.get(key) else {
            return Ok(None);
        };
        let resolved = resolve_var_refs(value, &theme_json.vars, &mut HashSet::new())?;
        match resolved {
            ColorValue::Index(index) => Ok(Some(ansi256_to_hex(index)?.into())),
            ColorValue::Text(text) if text.is_empty() => Ok(None),
            ColorValue::Text(text) => Ok(Some(text)),
        }
    };
    (|| -> Result<ThemeExportColors, ThemeError> {
        Ok(ThemeExportColors {
            page_bg: resolve("pageBg")?,
            card_bg: resolve("cardBg")?,
            info_bg: resolve("infoBg")?,
        })
    })()
    .unwrap_or_default()
}
