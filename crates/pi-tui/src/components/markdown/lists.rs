//! List rendering for `Markdown`: nested items, ordered and unordered markers.

use super::*;

impl Markdown {
    pub(super) fn render_list(
        &self,
        token: &Token,
        depth: usize,
        width: usize,
        style_context: Option<&InlineStyleContext>,
    ) -> Vec<JsString> {
        let Token::List {
            ordered,
            start,
            items,
            loose,
            ..
        } = token
        else {
            return Vec::new();
        };
        let mut lines: Vec<JsString> = Vec::new();
        let indent = "    ".repeat(depth);
        let start_number = match start {
            ListStart::Number(value) => *value as usize,
            ListStart::Empty(_) => 1,
        };

        for (index, item) in items.iter().enumerate() {
            let is_last_item = index + 1 == items.len();
            let marker = self.list_item_marker(item, *ordered, start_number, index);
            lines.extend(self.render_list_item(item, &marker, &indent, depth, width, style_context));
            if *loose && !is_last_item {
                lines.push(JsString::default());
            }
        }

        lines
    }

    fn render_list_item(
        &self,
        item: &ListItem,
        marker: &JsString,
        indent: &str,
        depth: usize,
        width: usize,
        style_context: Option<&InlineStyleContext>,
    ) -> Vec<JsString> {
        let mut first_prefix = JsString::from(indent) + self.theme.list_bullet(marker);
        if let Some(context) = style_context {
            first_prefix.push_str(&context.style_prefix);
        }
        let continuation_prefix = JsString::from(indent) + JsString::from(" ".repeat(visible_width(marker)));
        let item_width = width.saturating_sub(visible_width(&first_prefix)).max(1);
        let mut lines = Vec::new();
        for token in &item.tokens {
            if matches!(token, Token::List { .. }) {
                if lines.is_empty() {
                    lines.push(first_prefix.clone());
                }
                lines.extend(self.render_list(token, depth + 1, width, style_context));
                continue;
            }
            let item_lines = self.render_token(token, item_width, None, style_context);
            for wrapped in item_lines.iter().flat_map(|line| wrap_text_with_ansi(line, item_width)) {
                let prefix = if lines.is_empty() {
                    &first_prefix
                } else {
                    &continuation_prefix
                };
                lines.push(JsString::from(prefix) + wrapped);
            }
        }
        if lines.is_empty() {
            lines.push(first_prefix);
        }
        lines
    }

    fn list_item_marker(&self, item: &ListItem, ordered: bool, start_number: usize, index: usize) -> JsString {
        let numbered_marker = || JsString::from((start_number + index).to_string()) + JsString::from(". ");
        let bullet = match (ordered, self.options.preserve_ordered_list_markers) {
            (true, true) => Self::ordered_list_marker(item).unwrap_or_else(numbered_marker),
            (true, false) => numbered_marker(),
            (false, true) => Self::unordered_list_marker(item).unwrap_or_else(|| JsString::from("- ")),
            (false, false) => JsString::from("- "),
        };
        let task_marker = if item.task {
            JsString::from(if item.checked == Some(true) { "[x] " } else { "[ ] " })
        } else {
            JsString::default()
        };
        bullet + task_marker
    }

    fn ordered_list_marker(item: &ListItem) -> Option<JsString> {
        let bytes = item.raw.units();
        let mut index = 0;
        while index < MAX_LIST_MARKER_INDENT && bytes.get(index) == Some(&(b' ' as u16)) {
            index += 1;
        }
        let digits_start = index;
        while bytes
            .get(index)
            .is_some_and(|unit| (b'0' as u16..=b'9' as u16).contains(unit))
        {
            index += 1;
        }
        let digits = index - digits_start;
        if digits == 0 || digits > MAX_ORDERED_LIST_MARKER_DIGITS {
            return None;
        }
        let marker = bytes.get(index)?;
        if *marker != b'.' as u16 && *marker != b')' as u16 {
            return None;
        }
        index += 1;
        let has_separator = match bytes.get(index) {
            Some(unit) if *unit == b' ' as u16 || *unit == b'\t' as u16 || *unit == b'\n' as u16 => true,
            None => true,
            Some(unit) if *unit == b'\r' as u16 => bytes.get(index + 1) == Some(&(b'\n' as u16)),
            _ => false,
        };
        has_separator.then(|| item.raw.slice(digits_start, index) + JsString::from(" "))
    }

    fn unordered_list_marker(item: &ListItem) -> Option<JsString> {
        let bytes = item.raw.units();
        let mut index = 0;
        while index < MAX_LIST_MARKER_INDENT && bytes.get(index) == Some(&(b' ' as u16)) {
            index += 1;
        }
        let marker = *bytes.get(index)?;
        if ![b'-' as u16, b'+' as u16, b'*' as u16].contains(&marker) {
            return None;
        }
        index += 1;
        let rest = item.raw.slice(index, item.raw.len());
        let followed = match rest.units().first().copied() {
            Some(unit) if unit == b' ' as u16 || unit == b'\t' as u16 => true,
            None => true,
            Some(unit) if unit == b'\r' as u16 => rest.starts_with("\r\n") || rest == "\r",
            Some(unit) if unit == b'\n' as u16 => true,
            _ => false,
        };
        followed.then(|| {
            JsString::from(char::from_u32(u32::from(marker)).expect("ASCII list marker")) + JsString::from(" ")
        })
    }
}
