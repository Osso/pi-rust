//! Theme color conversion: hex to RGB and 256-color indices, foreground/background ANSI
//! codes per color mode, and `vars` reference resolution.

use super::*;

pub(super) fn hex_to_rgb(hex: &JsString) -> Result<(f64, f64, f64), ThemeError> {
    let mut cleaned = hex.clone();
    if let Some(index) = cleaned.find('#') {
        cleaned.replace_range(index..index + 1, "");
    }
    let is_six_hex_digits = cleaned.len() == 6
        && cleaned
            .units()
            .iter()
            .all(|unit| matches!(*unit, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66));
    if !is_six_hex_digits {
        return Err(ThemeError::InvalidHexColor(hex.into()));
    }
    let channel = |start: usize| parse_int(&cleaned.units()[start..start + 2], 16);
    Ok((channel(0), channel(2), channel(4)))
}

const CUBE_VALUES: [f64; 6] = [0.0, 95.0, 135.0, 175.0, 215.0, 255.0];

fn gray_values() -> [f64; 24] {
    std::array::from_fn(|index| 8.0 + index as f64 * 10.0)
}

fn find_closest_cube_index(value: f64) -> usize {
    let mut min_dist = f64::INFINITY;
    let mut min_idx = 0;
    for (index, cube) in CUBE_VALUES.iter().enumerate() {
        let dist = (value - cube).abs();
        if dist < min_dist {
            min_dist = dist;
            min_idx = index;
        }
    }
    min_idx
}

fn find_closest_gray_index(gray: f64) -> usize {
    let values = gray_values();
    let mut min_dist = f64::INFINITY;
    let mut min_idx = 0;
    for (index, value) in values.iter().enumerate() {
        let dist = (gray - value).abs();
        if dist < min_dist {
            min_dist = dist;
            min_idx = index;
        }
    }
    min_idx
}

fn color_distance(left: (f64, f64, f64), right: (f64, f64, f64)) -> f64 {
    let dr = left.0 - right.0;
    let dg = left.1 - right.1;
    let db = left.2 - right.2;
    dr * dr * 0.299 + dg * dg * 0.587 + db * db * 0.114
}

fn rgb_to_256(r: f64, g: f64, b: f64) -> i64 {
    let r_idx = find_closest_cube_index(r);
    let g_idx = find_closest_cube_index(g);
    let b_idx = find_closest_cube_index(b);
    let cube = (CUBE_VALUES[r_idx], CUBE_VALUES[g_idx], CUBE_VALUES[b_idx]);
    let cube_index = 16 + 36 * r_idx as i64 + 6 * g_idx as i64 + b_idx as i64;
    let cube_dist = color_distance((r, g, b), cube);

    let gray = pi_js_compat::number::math_round(0.299 * r + 0.587 * g + 0.114 * b);
    let gray_idx = find_closest_gray_index(gray);
    let gray_value = gray_values()[gray_idx];
    let gray_index = 232 + gray_idx as i64;
    let gray_dist = color_distance((r, g, b), (gray_value, gray_value, gray_value));

    let spread = r.max(g).max(b) - r.min(g).min(b);
    if spread < 10.0 && gray_dist < cube_dist {
        return gray_index;
    }
    cube_index
}

fn hex_to_256(hex: &JsString) -> Result<i64, ThemeError> {
    let (r, g, b) = hex_to_rgb(hex)?;
    Ok(rgb_to_256(r, g, b))
}

pub(super) fn fg_ansi(color: &ColorValue, mode: ColorMode) -> Result<String, ThemeError> {
    match color {
        ColorValue::Text(text) if text.is_empty() => Ok("\x1b[39m".to_owned()),
        ColorValue::Index(index) => Ok(format!(
            "\x1b[38;5;{}m",
            pi_js_compat::number::js_number_to_string(*index)
        )),
        ColorValue::Text(text) if text.starts_with('#') => match mode {
            ColorMode::Truecolor => {
                let (r, g, b) = hex_to_rgb(text)?;
                Ok(format!("\x1b[38;2;{r};{g};{b}m"))
            }
            ColorMode::Color256 => Ok(format!("\x1b[38;5;{}m", hex_to_256(text)?)),
        },
        ColorValue::Text(text) => Err(ThemeError::InvalidColorValue(text.into())),
    }
}

pub(super) fn bg_ansi(color: &ColorValue, mode: ColorMode) -> Result<String, ThemeError> {
    match color {
        ColorValue::Text(text) if text.is_empty() => Ok("\x1b[49m".to_owned()),
        ColorValue::Index(index) => Ok(format!(
            "\x1b[48;5;{}m",
            pi_js_compat::number::js_number_to_string(*index)
        )),
        ColorValue::Text(text) if text.starts_with('#') => match mode {
            ColorMode::Truecolor => {
                let (r, g, b) = hex_to_rgb(text)?;
                Ok(format!("\x1b[48;2;{r};{g};{b}m"))
            }
            ColorMode::Color256 => Ok(format!("\x1b[48;5;{}m", hex_to_256(text)?)),
        },
        ColorValue::Text(text) => Err(ThemeError::InvalidColorValue(text.into())),
    }
}

fn color_value_from_json(value: &Value) -> ColorValue {
    match value {
        Value::Number(number) => ColorValue::Index(*number),
        Value::String(text) => ColorValue::Text(text.clone()),
        _ => ColorValue::Text(JsString::default()),
    }
}

pub(super) fn resolve_var_refs(
    value: &Value,
    vars: &JsObject,
    visited: &mut HashSet<JsString>,
) -> Result<ColorValue, ThemeError> {
    let resolved = color_value_from_json(value);
    let reference = match &resolved {
        ColorValue::Text(text) if !text.is_empty() && !text.starts_with('#') => text.clone(),
        _ => return Ok(resolved),
    };
    if visited.contains(&reference) {
        return Err(ThemeError::CircularVariableReference(reference));
    }
    let Some(target) = vars.get(&reference) else {
        return Err(ThemeError::VariableReferenceNotFound(reference));
    };
    visited.insert(reference);
    resolve_var_refs(target, vars, visited)
}

pub(super) fn resolve_theme_colors(
    colors: &JsObject,
    vars: &JsObject,
) -> Result<Vec<(JsString, ColorValue)>, ThemeError> {
    pi_js_compat::js_json::object_entries_lossless(colors)
        .into_iter()
        .map(|(key, value)| {
            let resolved = resolve_var_refs(value, vars, &mut HashSet::new())?;
            Ok((key.clone(), resolved))
        })
        .collect()
}
