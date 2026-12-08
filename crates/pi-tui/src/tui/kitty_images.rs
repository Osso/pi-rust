use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
struct KittyImageHeader {
    ids: Vec<u32>,
    rows: usize,
}

fn parse_kitty_image_header(line: &JsString) -> Option<KittyImageHeader> {
    // Called for every line of every frame; most lines have no Kitty sequence.
    if !units_contain_escape_sequence(line.units(), KITTY_SEQUENCE_PREFIX) {
        return None;
    }
    let sequence_start = line.find(KITTY_SEQUENCE_PREFIX)?;
    let params_start = sequence_start + KITTY_SEQUENCE_PREFIX.len();
    let params_end = line.find_from(";", params_start)?;
    let mut ids = Vec::new();
    let mut rows = 1;
    for parameter in line.slice(params_start, params_end).split(',') {
        let Some(equal) = parameter.find("=") else {
            continue;
        };
        let key = parameter.slice(0, equal);
        let value = parameter.slice(equal + 1, parameter.len());
        let number = value
            .to_utf8()
            .map_or(f64::NAN, |value| pi_js_compat::number::parse_number(&value));
        if number.fract() != 0.0 || number <= 0.0 || number > f64::from(u32::MAX) {
            continue;
        }
        let number = number as u32;
        if key == "i" {
            ids.push(number);
        }
        if key == "r" {
            rows = number as usize;
        }
    }
    Some(KittyImageHeader { ids, rows })
}

fn extract_kitty_image_ids(line: &JsString) -> Vec<u32> {
    parse_kitty_image_header(line)
        .map(|header| header.ids)
        .unwrap_or_default()
}

fn extract_kitty_image_rows(line: &JsString) -> usize {
    parse_kitty_image_header(line).map_or(1, |header| header.rows)
}

pub(super) fn collect_kitty_image_ids(lines: &[JsString]) -> Vec<u32> {
    let mut ids = Vec::new();
    for line in lines {
        for id in extract_kitty_image_ids(line) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

pub(super) fn delete_kitty_images(ids: &[u32]) -> JsString {
    JsString::join(ids.iter().map(|id| delete_kitty_image(*id)), "")
}

pub(super) fn get_kitty_image_reserved_rows(lines: &[JsString], index: usize, max_index: usize) -> usize {
    let rows = lines.get(index).map_or(1, extract_kitty_image_rows);
    if rows <= 1 {
        return 1;
    }
    let max_rows = rows
        .min(max_index.saturating_sub(index) + 1)
        .min(lines.len().saturating_sub(index));
    let mut reserved_rows = 1;
    while reserved_rows < max_rows {
        let Some(line) = lines.get(index + reserved_rows) else {
            break;
        };
        if has_image_sequence(line.units()) || visible_width(line) > 0 {
            break;
        }
        reserved_rows += 1;
    }
    reserved_rows
}

pub(super) fn expand_changed_range_for_kitty_images(
    first_changed: usize,
    last_changed: usize,
    previous_lines: &[JsString],
    new_lines: &[JsString],
) -> (usize, usize) {
    let mut expanded_first = first_changed;
    let mut expanded_last = last_changed;
    for lines in [previous_lines, new_lines] {
        for (index, line) in lines.iter().enumerate() {
            if extract_kitty_image_ids(line).is_empty() {
                continue;
            }
            let block_end = index + get_kitty_image_reserved_rows(lines, index, lines.len() - 1) - 1;
            if index >= first_changed || (index <= last_changed && block_end >= first_changed) {
                expanded_first = expanded_first.min(index);
                expanded_last = expanded_last.max(block_end);
            }
        }
    }
    (expanded_first, expanded_last)
}

pub(super) fn delete_changed_kitty_images(
    first_changed: usize,
    last_changed: usize,
    previous_lines: &[JsString],
) -> JsString {
    if last_changed < first_changed || first_changed >= previous_lines.len() {
        return JsString::default();
    }
    let mut ids = Vec::new();
    let max_line = last_changed.min(previous_lines.len() - 1);
    for line in &previous_lines[first_changed..=max_line] {
        for id in extract_kitty_image_ids(line) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    delete_kitty_images(&ids)
}

pub(super) fn patch_fixed_cell_line(
    line: &JsString,
    col: i64,
    value: &JsString,
    has_line_reset: bool,
) -> Option<JsString> {
    if has_image_sequence(line.units()) {
        return None;
    }
    let raw_line = if has_line_reset && line.ends_with(SEGMENT_RESET) {
        line.slice(0, line.len() - SEGMENT_RESET.len())
    } else {
        line.clone()
    };
    let line_width = visible_width(&raw_line) as i64;
    if col < 0 || col >= line_width {
        return None;
    }
    let cell = slice_with_width(value, 0, 1, true);
    if cell.width != 1 {
        return None;
    }
    let after_length = (line_width - col - 1) as usize;
    let base = extract_segments(&raw_line, col as usize, col as usize + 1, after_length, true);
    if base.before_width as i64 != col || base.after_width != after_length {
        return None;
    }
    let patched = base.before + SEGMENT_RESET + cell.text + SEGMENT_RESET + base.after;
    Some(if has_line_reset {
        patched + SEGMENT_RESET
    } else {
        patched
    })
}

#[cfg(test)]
mod kitty_header_tests {
    use super::*;

    #[test]
    fn kitty_header_parameters_use_javascript_number_parsing() {
        let header = parse_kitty_image_header(&"\x1b_Gi=0x10,r=1e1;payload".into()).expect("header");
        assert_eq!(header.ids, vec![16]);
        assert_eq!(header.rows, 10);

        let header = parse_kitty_image_header(&"\x1b_Gi=5.0,r= 5 ;payload".into()).expect("header");
        assert_eq!(header.ids, vec![5]);
        assert_eq!(header.rows, 5);

        // Non-integers, zero, and values above u32 are ignored.
        let header = parse_kitty_image_header(&"\x1b_Gi=1.5,r=0,j=4294967296;payload".into()).expect("header");
        assert!(header.ids.is_empty());
        assert_eq!(header.rows, 1);
    }
}
